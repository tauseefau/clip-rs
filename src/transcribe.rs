use crate::{
    ai,
    state::{AppError, AppResult, AppState},
    util::{ffprobe_has_audio, run},
};
use axum::{
    extract::{Path, State},
    http::StatusCode,
    Json,
};
use serde_json::{json, Value};
use std::path::PathBuf;

pub(crate) fn cached(st: &AppState, id: &str) -> AppResult<Option<Value>> {
    st.get_recording(id)?;
    let raw: Option<String> = st.db.lock().unwrap().query_row(
        "SELECT transcript FROM recordings WHERE id=?",
        [id],
        |r| r.get(0),
    )?;
    raw.map(|s| serde_json::from_str(&s).map_err(|_| AppError::bad("Invalid stored transcript")))
        .transpose()
}

pub async fn get(State(st): State<AppState>, Path(id): Path<String>) -> AppResult<Json<Value>> {
    let segments = cached(&st, &id)?.ok_or_else(|| AppError::not_found("No transcript"))?;
    Ok(Json(json!({"segments":segments})))
}

pub async fn status(State(st): State<AppState>, Path(job): Path<String>) -> AppResult<Json<Value>> {
    st.transcripts
        .lock()
        .unwrap()
        .get(&job)
        .cloned()
        .map(Json)
        .ok_or_else(|| {
            AppError::not_found(
                "Transcription job not found (jobs are forgotten when the server restarts)",
            )
        })
}

pub async fn start(
    State(st): State<AppState>,
    Path(id): Path<String>,
    Json(body): Json<Value>,
) -> AppResult<(StatusCode, Json<Value>)> {
    let force = body
        .get("force")
        .unwrap_or(&Value::Bool(false))
        .as_bool()
        .ok_or_else(|| AppError::bad("Force must be true or false"))?;
    if let Some(segments) = cached(&st, &id)?.filter(|_| !force) {
        return Ok((
            StatusCode::OK,
            Json(json!({"segments":segments,"cached":true})),
        ));
    }
    let source = st.media.join(format!("{id}.webm"));
    if !source.is_file() {
        return Err(AppError::not_found("Not found"));
    }
    let (cfg, key) = ai::speech_provider(&st);
    let api_key = key.filter(|_| cfg.preset != "ollama");
    if api_key.is_none()
        && !(matches!(cfg.speech_preset.as_str(), "same" | "whisper")
            && std::path::Path::new(&cfg.whisper_cli).is_file()
            && std::path::Path::new(&cfg.whisper_model).is_file())
    {
        return Err(AppError::new(
            StatusCode::SERVICE_UNAVAILABLE,
            "Set up speech-to-text in AI settings",
        ));
    }
    let job = uuid::Uuid::new_v4().to_string();
    let reply = json!({"job":job,"jobId":job});
    st.transcripts
        .lock()
        .unwrap()
        .insert(job.clone(), json!({"state":"queued","step":"upload"}));
    tokio::spawn(async move {
        let update = |value| {
            st.transcripts.lock().unwrap().insert(job.clone(), value);
        };
        update(json!({"state":"running","step":"upload"}));
        let result = process(&st, &id, source, cfg, api_key, || {
            update(json!({"state":"running","step":"transcribe"}))
        })
        .await;
        update(match result {
            Ok(segments) => json!({"state":"done","step":"transcribe","segments":segments}),
            Err(err) => json!({"state":"error","error":err.message}),
        });
    });
    Ok((StatusCode::ACCEPTED, Json(reply)))
}

async fn process(
    st: &AppState,
    id: &str,
    source: PathBuf,
    cfg: ai::AiSettings,
    key: Option<String>,
    ready: impl FnOnce(),
) -> AppResult<Vec<Value>> {
    if !ffprobe_has_audio(st, &source).await {
        return Err(AppError::bad("This recording has no audio"));
    }
    let dir = tempfile::tempdir_in(&st.tmp)?;
    let audio = dir.path().join(if key.is_some() {
        "clip.ogg"
    } else {
        "clip.wav"
    });
    let mut args = vec![
        "-v",
        "error",
        "-protocol_whitelist",
        "file",
        "-i",
        source
            .to_str()
            .ok_or_else(|| AppError::bad("Invalid path"))?,
        "-vn",
        "-ac",
        "1",
        "-ar",
        "16000",
    ];
    if key.is_some() {
        args.extend(["-c:a", "libopus", "-b:a", "16k"])
    }
    let mut args: Vec<String> = args.into_iter().map(String::from).collect();
    args.push(audio.to_string_lossy().into_owned());
    run(&st.ffmpeg, &args, None)
        .await
        .ok_or_else(|| AppError::bad("Could not extract audio"))?;
    ready();
    let segments = if let Some(secret) = key {
        use reqwest::multipart::{Form, Part};
        let file = Part::bytes(tokio::fs::read(audio).await?).file_name("clip.ogg");
        let eleven = cfg.preset == "elevenlabs";
        let form = if eleven {
            Form::new()
                .part("file", file)
                .text("model_id", cfg.stt_model.clone())
        } else {
            Form::new()
            .part("file", file)
            .text("model", cfg.stt_model.clone())
            .text("response_format", "verbose_json")
        };
        let response = ai::send(cfg, Some(&secret), 900, |client, cfg| {
            let path = if eleven { "speech-to-text" } else { "audio/transcriptions" };
            Ok(client
                .post(format!("{}/{path}", cfg.base_url))
                .multipart(form))
        })
        .await?;
        crate::clean::save_words(&st, &id, &if eleven { crate::clean::eleven_words(&response["words"]) } else { Vec::new() });
        let segments = if eleven {
            normalize(&word_lines(&response["words"]), false)
        } else {
            normalize(&response["segments"], false)
        };
        if segments
            .iter()
            .any(|s| s["text"].as_str().unwrap().contains(&secret))
        {
            return Err(AppError::bad("Invalid response from AI provider"));
        }
        segments
    } else {
        let out = dir.path().join("result");
        let args = [
            "-m".into(),
            cfg.whisper_model,
            "-f".into(),
            audio.to_string_lossy().into_owned(),
            "-ojf".into(), // full JSON: segments plus token timings for word-level cleaning
            "-of".into(),
            out.to_string_lossy().into_owned(),
        ];
        run(std::path::Path::new(&cfg.whisper_cli), &args, None)
            .await
            .ok_or_else(|| AppError::bad("whisper.cpp failed. Check AI settings."))?;
        let raw = tokio::fs::read_to_string(out.with_extension("json")).await?;
        crate::clean::save_words(&st, &id, &crate::clean::whisper_words(&serde_json::from_str(&raw).unwrap_or_default()));
        whisper_json(&raw)
    };
    if segments.is_empty() {
        return Err(AppError::bad("No speech detected in this recording"));
    }
    st.db.lock().unwrap().execute(
        "UPDATE recordings SET transcript=? WHERE id=?",
        rusqlite::params![json!(segments).to_string(), id],
    )?;
    Ok(segments)
}

fn whisper_json(raw: &str) -> Vec<Value> {
    let doc: Value = serde_json::from_str(raw).unwrap_or_default();
    normalize(&doc["transcription"], true)
}
/// Groups ElevenLabs word timings into caption lines: at most 8 words,
/// broken at sentence ends and at pauses over 0.7 s.
fn word_lines(words: &Value) -> Value {
    let mut lines = Vec::new();
    let mut text: Vec<&str> = Vec::new();
    let (mut start, mut end) = (0., 0.);
    for w in words.as_array().into_iter().flatten() {
        let (Some("word"), Some(t), Some(s), Some(e)) = (
            w["type"].as_str(),
            w["text"].as_str(),
            w["start"].as_f64(),
            w["end"].as_f64(),
        ) else {
            continue;
        };
        if !text.is_empty() && s - end > 0.7 {
            lines.push(json!({"start":start,"end":end,"text":text.join(" ")}));
            text.clear();
        }
        if text.is_empty() {
            start = s;
        }
        text.push(t.trim());
        end = e;
        if text.len() >= 8 || t.trim_end().ends_with(['.', '?', '!']) {
            lines.push(json!({"start":start,"end":end,"text":text.join(" ")}));
            text.clear();
        }
    }
    if !text.is_empty() {
        lines.push(json!({"start":start,"end":end,"text":text.join(" ")}));
    }
    Value::Array(lines)
}

fn normalize(rows: &Value, local: bool) -> Vec<Value> {
    rows.as_array()
        .into_iter()
        .flatten()
        .filter_map(|row| {
            let (start, end) = if local {
                (
                    row["offsets"]["from"].as_f64()?,
                    row["offsets"]["to"].as_f64()?,
                )
            } else {
                (row["start"].as_f64()? * 1000., row["end"].as_f64()? * 1000.)
            };
            let start = start.round() / 1000.;
            let end = end.round() / 1000.;
            let text = row["text"].as_str()?.trim();
            (start >= 0. && end.is_finite() && end > start && !text.is_empty())
                .then(|| json!({"start":start,"end":end,"text":text}))
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use crate::{tests::test_state, *};
    use axum::body::{to_bytes, Body};
    use tower::ServiceExt;

    const SECRET: &str = "mock-secret-123";
    async fn api(st: &AppState, path: &str, body: Option<Value>, expected: u16) -> Value {
        let req = Request::builder()
            .uri(format!("/api/{path}"))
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
    async fn mock(router: Router) -> String {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        tokio::spawn(async move { axum::serve(listener, router).await.unwrap() });
        format!("http://{addr}/v1")
    }
    const START: &str = "recordings/r/transcribe";
    const GET: &str = "recordings/r/transcript";
    fn fixture(audio: bool) -> (tempfile::TempDir, AppState) {
        let (dir, st) = test_state(None);
        let input = if audio {
            "sine=duration=0.3"
        } else {
            "color=size=64x64:duration=0.3"
        };
        assert!(std::process::Command::new("ffmpeg")
            .args(["-loglevel", "error", "-f", "lavfi", "-i", input])
            .arg(dir.path().join("r.webm"))
            .status()
            .unwrap()
            .success());
        st.insert_recording("r", "test", 0, 300, 1, "video/webm", None, None, None)
            .unwrap();
        (dir, st)
    }
    async fn transcribe(st: &AppState) -> Value {
        let url = mock(Router::new().route(
            "/v1/audio/transcriptions",
            post(
                |headers: axum::http::HeaderMap, bytes: axum::body::Bytes| async move {
                    assert!(headers["authorization"] == format!("Bearer {SECRET}"));
                    let body = String::from_utf8_lossy(&bytes);
                    for part in [
                        "name=\"file\"",
                        "OggS",
                        "OpusHead",
                        "name=\"model\"",
                        "whisper-1",
                        "name=\"response_format\"",
                        "verbose_json",
                    ] {
                        assert!(body.contains(part));
                    }
                    Json(json!({"segments":[{"start":0.0,"end":0.2,"text":" Hello","id":1}]}))
                },
            ),
        ))
        .await;
        api(
            st,
            "ai/settings",
            Some(json!({"preset":"custom","base_url":url,"stt_model":"whisper-1","key":SECRET})),
            200,
        )
        .await;
        run_job(st).await
    }
    async fn run_job(st: &AppState) -> Value {
        let job = api(st, START, Some(json!({})), 202).await;
        let path = format!("transcribe/{}", job["job"].as_str().unwrap());
        for _ in 0..200 {
            let result = api(st, &path, None, 200).await;
            if matches!(result["state"].as_str(), Some("done" | "error")) {
                return result;
            }
            tokio::time::sleep(std::time::Duration::from_millis(30)).await;
        }
        panic!("timeout")
    }
    #[tokio::test]
    async fn no_audio_track_says_so() {
        let (_dir, st) = fixture(false);
        assert_eq!(
            transcribe(&st).await["error"],
            "This recording has no audio"
        );
    }
    #[tokio::test]
    async fn stored_transcript_is_returned_without_a_job() {
        let (_dir, st) = fixture(true);
        st.db
            .lock()
            .unwrap()
            .execute("UPDATE recordings SET transcript='[]'", [])
            .unwrap();
        assert_eq!(
            api(&st, START, Some(json!({})), 200).await,
            json!({"cached":true,"segments":[]})
        );
        api(&st, START, Some(json!({"force":true})), 503).await;
    }
    #[tokio::test]
    async fn api_backend_parses_verbose_json() {
        let (_dir, st) = fixture(true);
        api(&st, GET, None, 404).await;
        let result = transcribe(&st).await;
        assert_eq!(result["state"], "done");
        let expected = json!([{"start":0.0,"end":0.2,"text":"Hello"}]);
        assert_eq!(result["segments"], expected);
        assert_eq!(api(&st, GET, None, 200).await["segments"], expected);
    }
    #[test]
    fn whisper_json_parses_offsets() {
        assert_eq!(
            json!(super::whisper_json(
                r#"{"transcription":[{"offsets":{"from":120,"to":1234},"text":" hi"}]}"#
            )),
            json!([{"start":0.12,"end":1.234,"text":"hi"}])
        );
    }
    #[tokio::test]
    async fn no_backend_is_503_with_help() {
        let (_dir, st) = fixture(true);
        assert_eq!(
            api(&st, START, Some(json!({})), 503).await["error"],
            "Set up speech-to-text in AI settings"
        );
    }
    #[tokio::test]
    async fn s1_legacy_and_private_key() {
        let (_dir, st) = test_state(None);
        std::fs::write(st.data.join("ai.json"), r#"{"chat_model":"legacy"}"#).unwrap();
        let old = api(&st, "ai/settings", None, 200).await;
        assert_eq!(old["chat_model"], "legacy");
        assert_eq!(old["speech_preset"], "same");
        api(&st, "ai/settings", Some(json!({"speech_key":SECRET})), 200).await;
        let saved = api(&st, "ai/settings", None, 200).await;
        assert_eq!(saved["has_speech_key"], true);
        assert_eq!(saved["speech_base_url"], "http://127.0.0.1:3000/v1");
        assert!(!std::fs::read_to_string(st.data.join("ai.json"))
            .unwrap()
            .contains(SECRET));
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            assert_eq!(
                std::fs::metadata(st.data.join("ai-speech-key"))
                    .unwrap()
                    .permissions()
                    .mode()
                    & 0o777,
                0o600
            );
        }
        api(
            &st,
            "ai/settings",
            Some(json!({"speech_base_url":format!("http://localhost/{SECRET}")})),
            400,
        )
        .await;
        api(&st, "ai/settings", Some(json!({"speech_key":""})), 200).await;
        assert_eq!(
            api(&st, "ai/settings", None, 200).await["has_speech_key"],
            false
        );
    }

    #[tokio::test]
    async fn s1_whisper_blocks_voiceover() {
        let (_dir, st) = test_state(None);
        api(
            &st,
            "ai/settings",
            Some(json!({"speech_preset":"whisper"})),
            200,
        )
        .await;
        let result = api(&st, "ai/speech", Some(json!({"text":"Hello"})), 503).await;
        assert!(result["error"].as_str().unwrap().contains("speech API"));
    }

    #[tokio::test]
    async fn s1_ollama_and_voicestudio() {
        let (_dir, st) = fixture(true);
        let chat = mock(Router::new().route(
            "/v1/chat/completions",
            post(|h: axum::http::HeaderMap| async move {
                assert!(!h.contains_key("authorization"));
                Json(json!({"choices":[{"message":{"content":"OK"}}]}))
            }),
        ))
        .await;
        let speech = mock(
            Router::new()
                .route(
                    "/v1/models",
                    get(|h: axum::http::HeaderMap| async move {
                        assert!(h["authorization"] == format!("Bearer {SECRET}"));
                        Json(json!({"data":[{"id":SECRET}]}))
                    }),
                )
                .route(
                    "/v1/audio/speech",
                    post(
                        |h: axum::http::HeaderMap, Json(v): Json<Value>| async move {
                            assert!(h["authorization"] == format!("Bearer {SECRET}"));
                            assert_eq!(v["voice"], "alloy");
                            assert_eq!(v["model"], "tts-1");
                            "audio"
                        },
                    ),
                )
                .route(
                    "/v1/audio/transcriptions",
                    post(
                        |h: axum::http::HeaderMap, b: axum::body::Bytes| async move {
                            assert!(h["authorization"] == format!("Bearer {SECRET}"));
                            assert!(String::from_utf8_lossy(&b).contains("whisper-1"));
                            Json(json!({"segments":[{"start":0,"end":0.2,"text":"Hi"}]}))
                        },
                    ),
                ),
        )
        .await;
        api(
            &st,
            "ai/settings",
            Some(
                json!({"preset":"ollama","base_url":chat,"key":"chat-only","chat_model":"local",
            "speech_preset":"voicestudio","speech_base_url":speech,"speech_key":SECRET}),
            ),
            200,
        )
        .await;
        assert_eq!(api(&st, "ai/test", Some(json!({})), 200).await["ok"], true);
        assert_eq!(
            api(&st, "ai/speech-test", Some(json!({})), 200).await["ok"],
            true
        );
        api(&st, "ai/speech", Some(json!({"text":"Hello"})), 200).await;
        assert_eq!(run_job(&st).await["segments"][0]["text"], "Hi");
    }

    #[test]
    fn word_lines_break_at_sentences_and_pauses() {
        let w = |t: &str, s: f64, e: f64| json!({"type":"word","text":t,"start":s,"end":e});
        let words = json!([w("Hi.", 0.0, 0.2), {"type":"spacing","text":" ","start":0.2,"end":0.3},
            w("one", 0.3, 0.5), w("two", 0.5, 0.7), w("later", 2.0, 2.4)]);
        let lines = super::word_lines(&words);
        let texts: Vec<_> = lines.as_array().unwrap().iter().map(|l| l["text"].as_str().unwrap()).collect();
        assert_eq!(texts, ["Hi.", "one two", "later"]);
        assert_eq!(lines[2]["start"], 2.0);
    }

    #[tokio::test]
    async fn elevenlabs_speech_and_captions() {
        let (_dir, st) = fixture(true);
        let key = |h: &axum::http::HeaderMap| {
            assert!(h["xi-api-key"] == SECRET && !h.contains_key("authorization"))
        };
        let speech = mock(
            Router::new()
                .route(
                    "/v1/models",
                    get(move |h: axum::http::HeaderMap| async move {
                        key(&h);
                        Json(json!([{"model_id":"eleven_turbo_v2_5"}]))
                    }),
                )
                .route(
                    "/v1/text-to-speech/Voice123",
                    post(move |h: axum::http::HeaderMap, Json(v): Json<Value>| async move {
                        key(&h);
                        assert_eq!(v["model_id"], "eleven_turbo_v2_5");
                        assert_eq!(v["text"], "Hello");
                        "audio"
                    }),
                )
                .route(
                    "/v1/speech-to-text",
                    post(move |h: axum::http::HeaderMap, b: axum::body::Bytes| async move {
                        key(&h);
                        let body = String::from_utf8_lossy(&b);
                        assert!(body.contains("name=\"model_id\"") && body.contains("scribe_v1"));
                        Json(json!({"text":"Hi.","words":[{"type":"word","text":"Hi.","start":0.0,"end":0.2}]}))
                    }),
                ),
        )
        .await;
        api(
            &st,
            "ai/settings",
            Some(json!({"preset":"ollama","base_url":"http://127.0.0.1:9/v1",
                "speech_preset":"elevenlabs","speech_base_url":speech,"speech_key":SECRET,
                "speech_stt_model":"scribe_v1","speech_tts_model":"eleven_turbo_v2_5","speech_voice":"Voice123"})),
            200,
        )
        .await;
        assert_eq!(api(&st, "ai/speech-test", Some(json!({})), 200).await["ok"], true);
        api(&st, "ai/speech", Some(json!({"text":"Hello"})), 200).await;
        api(&st, "ai/speech", Some(json!({"text":"Hello","voice":"../x"})), 400).await;
        assert_eq!(run_job(&st).await["segments"][0]["text"], "Hi.");
    }
}
