use crate::{tests::test_state, *};
use axum::body::{to_bytes, Body};
use tower::ServiceExt;

const SECRET: &str = "mock-secret-123";
async fn api(st: &AppState, path: &str, body: Option<Value>, expected: u16) -> Value {
    let req = Request::builder()
        .uri(format!("/api/ai/{path}"))
        .method(if body.is_some() { "POST" } else { "GET" })
        .header("host", "localhost:4321")
        .header("content-type", "application/json")
        .body(Body::from(body.unwrap_or_default().to_string()))
        .unwrap();
    let res = build_router(st.clone()).oneshot(req).await.unwrap();
    assert_eq!(res.status(), expected);
    let bytes = to_bytes(res.into_body(), 100000).await.unwrap();
    assert!(!String::from_utf8_lossy(&bytes).contains(SECRET));
    serde_json::from_slice(&bytes).unwrap()
}
async fn save(st: &AppState, preset: &str, url: &str) {
    api(
        st,
        "settings",
        Some(json!({"preset":preset,"base_url":url,"chat_model":"demo","key":SECRET})),
        200,
    )
    .await;
}
#[tokio::test]
async fn settings_never_return_the_key() {
    let (dir, st) = test_state(None);
    save(&st, "ollama", "http://localhost").await;
    let mut data = api(&st, "settings", None, 200).await;
    assert_eq!(data["has_key"], true);
    assert!(!std::fs::read_to_string(dir.path().join("ai.json"))
        .unwrap()
        .contains(SECRET));
    data["key"] = json!("");
    api(&st, "settings", Some(data), 200).await;
    assert!(!dir.path().join("ai-key").exists());
}
#[cfg(unix)]
#[tokio::test]
async fn key_file_is_user_only() {
    use std::os::unix::fs::PermissionsExt;
    let (dir, st) = test_state(None);
    save(&st, "custom", "http://localhost").await;
    assert_eq!(
        dir.path()
            .join("ai-key")
            .metadata()
            .unwrap()
            .permissions()
            .mode()
            & 0o777,
        0o600
    );
}
async fn mock(router: Router) -> String {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move { axum::serve(listener, router).await.unwrap() });
    format!("http://{addr}/v1")
}
#[tokio::test]
async fn ollama_preset_sends_no_authorization() {
    let (_dir, st) = test_state(None);
    let url = mock(
        Router::new()
            .route(
                "/v1/models",
                get(|headers: axum::http::HeaderMap| async move {
                    assert!(!headers.contains_key("authorization"));
                    Json(json!({"data":[{"id":"demo"},{"id":SECRET}]}))
                }),
            )
            .route(
                "/v1/chat/completions",
                post(|headers: axum::http::HeaderMap| async move {
                    assert!(!headers.contains_key("authorization"));
                    Json(json!({"choices":[{"message":{"content":SECRET}}]}))
                }),
            ),
    )
    .await;
    save(&st, "custom", &url).await;
    api(
        &st,
        "settings",
        Some(json!({"preset":"ollama","base_url":url,"chat_model":"demo"})),
        200,
    )
    .await;
    assert_eq!(api(&st, "models", None, 200).await, json!(["demo"]));
    assert_eq!(api(&st, "test", Some(json!({})), 200).await["ok"], true);
}
async fn failure(url: &str, detail: &str) {
    let (_dir, st) = test_state(None);
    save(&st, "custom", url).await;
    let res = api(&st, "test", Some(json!({})), 502).await;
    assert_eq!(res["ok"], false);
    assert!(res["detail"].as_str().unwrap().contains(detail));
}
#[tokio::test]
async fn unreachable_provider_is_a_clear_error() {
    let addr = TcpListener::bind("127.0.0.1:0")
        .await
        .unwrap()
        .local_addr()
        .unwrap();
    failure(&format!("http://{addr}"), "Could not reach").await;
}
#[tokio::test]
async fn provider_401_says_check_key() {
    let url = mock(Router::new().route(
        "/v1/chat/completions",
        post(|headers: axum::http::HeaderMap| async move {
            assert!(headers.contains_key("authorization"));
            (StatusCode::UNAUTHORIZED, SECRET)
        }),
    ))
    .await;
    failure(&url, "Check your API key").await;
}
#[tokio::test]
async fn slow_provider_times_out() {
    let url = mock(
        Router::new().fallback(|| async { tokio::time::sleep(Duration::from_secs(30)).await }),
    )
    .await;
    tokio::time::timeout(Duration::from_secs(15), failure(&url, "timed out"))
        .await
        .unwrap();
}

#[tokio::test]
async fn ollama_has_no_voiceover() {
    let (_dir, st) = test_state(None);
    let res = api(&st, "speech", Some(json!({"text":"hello"})), 503).await;
    assert_eq!(res["error"], "Voiceover needs an API provider");
}
#[tokio::test]
async fn text_too_long_400() {
    let (_dir, st) = test_state(None);
    api(&st, "speech", Some(json!({"text":"x".repeat(4001)})), 400).await;
}
#[tokio::test]
async fn speech_saved_to_music_library() {
    let (_dir, st) = test_state(None);
    let url = mock(Router::new().route(
        "/v1/audio/speech",
        post(|Json(body): Json<Value>| async move {
            assert_eq!(body["voice"], "nova");
            assert_eq!(body["model"], "tts");
            assert_eq!(body["input"], "hello");
            "ID3demo"
        }),
    ))
    .await;
    api(
        &st,
        "settings",
        Some(json!({"preset":"custom","base_url":url,"tts_model":"tts","key":SECRET})),
        200,
    )
    .await;
    let row = api(
        &st,
        "speech",
        Some(json!({"text":"hello","voice":"nova"})),
        200,
    )
    .await;
    let saved = st.music_list().unwrap().pop().unwrap();
    assert_eq!(row, json!({"id":saved.id,"name":saved.name,"size":7}));
    assert_eq!(
        std::fs::read(st.music.join(format!("{}.mp3", saved.id))).unwrap(),
        b"ID3demo"
    );
}
#[tokio::test]
async fn rejected_model_error_names_model_and_reason() {
    let (_dir, st) = test_state(None);
    let url = mock(Router::new().route(
        "/v1/chat/completions",
        post(|| async {
            (
                StatusCode::BAD_REQUEST,
                Json(json!({"error":{"message":"dee is not a valid model ID"}})),
            )
        }),
    ))
    .await;
    api(
        &st,
        "settings",
        Some(json!({"preset":"custom","base_url":url,"chat_model":"dee","key":SECRET})),
        200,
    )
    .await;
    let detail = api(&st, "test", Some(json!({})), 502).await["detail"]
        .as_str()
        .unwrap()
        .to_owned();
    assert!(detail.contains("\"dee\""), "{detail}");
    assert!(detail.contains("not a valid model ID"), "{detail}");
}
#[tokio::test]
async fn cli_preset_saves_without_url_or_key() {
    let (_dir, st) = test_state(None);
    api(
        &st,
        "settings",
        Some(json!({"preset":"claude-code","base_url":"","chat_model":"sonnet"})),
        200,
    )
    .await;
    let data = api(&st, "settings", None, 200).await;
    assert_eq!(data["preset"], "claude-code");
    assert_eq!(data["base_url"], "");
}
#[tokio::test]
async fn speech_same_as_cli_is_503() {
    let (_dir, st) = test_state(None);
    api(
        &st,
        "settings",
        Some(json!({"preset":"codex","base_url":"","chat_model":"","speech_preset":"same","tts_model":"tts"})),
        200,
    )
    .await;
    let err = api(&st, "speech", Some(json!({"text":"hello"})), 503).await;
    assert!(err["error"].as_str().unwrap().contains("speech provider"), "{err}");
}
#[tokio::test]
async fn speech_error_does_not_name_chat_model() {
    let (_dir, st) = test_state(None);
    let url = mock(Router::new().route(
        "/v1/audio/speech",
        post(|| async { (StatusCode::BAD_REQUEST, Json(json!({"error":{"message":"unknown voice"}}))) }),
    ))
    .await;
    api(
        &st,
        "settings",
        Some(json!({"preset":"custom","base_url":url,"chat_model":"chatmodel","tts_model":"tts","key":SECRET})),
        200,
    )
    .await;
    let err = api(&st, "speech", Some(json!({"text":"hello","voice":"nova"})), 502).await;
    let msg = err["error"].as_str().unwrap();
    assert!(msg.contains("unknown voice") && !msg.contains("chatmodel"), "{msg}");
}
