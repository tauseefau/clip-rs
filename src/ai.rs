use crate::state::{AppError, AppResult, AppState};
use axum::{
    extract::{rejection::JsonRejection, State},
    http::StatusCode,
    Json,
};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::{fs, io::Write, time::Duration};

#[derive(Serialize, Deserialize)]
#[serde(default)]
pub struct AiSettings {
    pub preset: String,
    pub base_url: String,
    pub chat_model: String,
    pub stt_model: String,
    pub tts_model: String,
    pub voice: String,
    pub whisper_cli: String,
    pub whisper_model: String,
}

impl Default for AiSettings {
    fn default() -> Self {
        Self {
            preset: "ollama".into(),
            base_url: "http://127.0.0.1:11434/v1".into(),
            chat_model: String::new(),
            stt_model: String::new(),
            tts_model: String::new(),
            voice: String::new(),
            whisper_cli: "whisper-cli".into(),
            whisper_model: String::new(),
        }
    }
}

pub fn load(st: &AppState) -> AiSettings {
    fs::read(st.data.join("ai.json"))
        .ok()
        .and_then(|bytes| serde_json::from_slice(&bytes).ok())
        .unwrap_or_default()
}

fn nonempty(s: String) -> Option<String> {
    let s = s.trim();
    (!s.is_empty()).then(|| s.to_owned())
}
fn file_key(st: &AppState) -> Option<String> {
    fs::read_to_string(st.data.join("ai-key"))
        .ok()
        .and_then(nonempty)
}

pub fn key(st: &AppState) -> Option<String> {
    std::env::var("CLIP_AI_KEY")
        .ok()
        .and_then(nonempty)
        .or_else(|| file_key(st))
}

pub async fn settings(State(st): State<AppState>) -> Json<Value> {
    let _guard = st.ai_lock.lock().unwrap();
    let mut data = json!(load(&st));
    data["has_key"] = json!(key(&st).is_some());
    Json(data)
}

#[derive(Deserialize)]
pub struct Update {
    #[serde(flatten)]
    settings: AiSettings,
    key: Option<String>,
}

fn write_file(st: &AppState, name: &str, bytes: &[u8]) -> AppResult<()> {
    let mut file = tempfile::NamedTempFile::new_in(&st.data)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        file.as_file()
            .set_permissions(fs::Permissions::from_mode(0o600))?;
    }
    file.write_all(bytes)?;
    file.persist(st.data.join(name)).map_err(|e| e.error)?;
    Ok(())
}

pub async fn save(
    State(st): State<AppState>,
    input: Result<Json<Update>, JsonRejection>,
) -> AppResult<Json<Value>> {
    let Json(Update {
        mut settings,
        key: new_key,
    }) = input.map_err(|_| AppError::bad("Invalid AI settings"))?;
    let _guard = st.ai_lock.lock().unwrap();
    if !matches!(
        settings.preset.as_str(),
        "ollama" | "openai" | "openrouter" | "custom"
    ) {
        return Err(AppError::bad("Choose a provider"));
    }
    settings.base_url = settings.base_url.trim().trim_end_matches('/').into();
    let url =
        reqwest::Url::parse(&settings.base_url).map_err(|_| AppError::bad("Invalid base URL"))?;
    if !matches!(url.scheme(), "http" | "https")
        || !url.username().is_empty()
        || url.password().is_some()
        || url.query().is_some()
        || url.fragment().is_some()
    {
        return Err(AppError::bad(
            "Use an HTTP or HTTPS base URL without credentials, query or fragment",
        ));
    }
    let data = json!(settings);
    let stored = file_key(&st);
    for secret in [key(&st), stored, new_key.clone().and_then(nonempty)]
        .into_iter()
        .flatten()
    {
        if data
            .as_object()
            .unwrap()
            .values()
            .any(|v| v.as_str().unwrap().contains(&secret))
        {
            return Err(AppError::bad("Keep credentials in the API key field only"));
        }
    }
    if let Some(value) = new_key {
        if let Some(secret) = nonempty(value) {
            write_file(&st, "ai-key", secret.as_bytes())?;
        } else if let Err(err) = fs::remove_file(st.data.join("ai-key")) {
            if err.kind() != std::io::ErrorKind::NotFound {
                return Err(err.into());
            }
        }
    }
    write_file(&st, "ai.json", data.to_string().as_bytes())?;
    Ok(Json(json!({"ok":true,"has_key":key(&st).is_some()})))
}

fn provider_error(detail: &str) -> AppError {
    AppError::new(StatusCode::BAD_GATEWAY, detail)
}
fn transport(err: reqwest::Error) -> AppError {
    provider_error(if err.is_timeout() {
        "AI provider timed out. Try again."
    } else if err.is_decode() {
        "Invalid response from AI provider"
    } else {
        "Could not reach AI provider. Check the base URL and server."
    })
}

pub(crate) fn provider(st: &AppState) -> (AiSettings, Option<String>) {
    let _guard = st.ai_lock.lock().unwrap();
    (load(st), key(st))
}

async fn request(
    cfg: AiSettings,
    secret: Option<&str>,
    messages: Option<Vec<Value>>,
    seconds: u64,
) -> AppResult<Value> {
    send(cfg, secret, seconds, |client, cfg| {
        let request = if let Some(messages) = messages {
            if cfg.chat_model.trim().is_empty() {
                return Err(AppError::bad("Choose a chat model and save settings first"));
            }
            client
                .post(format!("{}/chat/completions", cfg.base_url))
                .json(&json!({"model":cfg.chat_model,"messages":messages}))
        } else {
            client.get(format!("{}/models", cfg.base_url))
        };
        Ok(request)
    })
    .await
}

pub(crate) async fn send(
    cfg: AiSettings,
    secret: Option<&str>,
    seconds: u64,
    build: impl FnOnce(&reqwest::Client, &AiSettings) -> AppResult<reqwest::RequestBuilder>,
) -> AppResult<Value> {
    let client = reqwest::Client::builder()
        .redirect(reqwest::redirect::Policy::none())
        .timeout(Duration::from_secs(seconds))
        .build()
        .map_err(transport)?;
    let mut request = build(&client, &cfg)?;
    if cfg.preset != "ollama" {
        if let Some(secret) = secret {
            request = request.bearer_auth(secret)
        }
    }
    let response = request.send().await.map_err(transport)?;
    match response.status() {
        StatusCode::UNAUTHORIZED | StatusCode::FORBIDDEN => Err(provider_error(
            "Provider refused access. Check your API key.",
        )),
        status if status.is_success() => response.json().await.map_err(transport),
        _ => Err(provider_error(
            "Provider rejected the request. Check the base URL and model.",
        )),
    }
}

async fn complete(st: &AppState, messages: Vec<Value>, seconds: u64) -> AppResult<String> {
    let (cfg, secret) = provider(st);
    let result = request(cfg, secret.as_deref(), Some(messages), seconds).await?;
    result["choices"][0]["message"]["content"]
        .as_str()
        .map(str::to_owned)
        .ok_or_else(|| provider_error("Missing chat reply from AI provider"))
}

#[allow(dead_code)]
pub async fn chat(st: &AppState, messages: Vec<Value>) -> AppResult<String> {
    complete(st, messages, 120).await
}

pub async fn test_connection(State(st): State<AppState>) -> (StatusCode, Json<Value>) {
    match complete(
        &st,
        vec![json!({"role":"user","content":"Reply with OK."})],
        10,
    )
    .await
    {
        Ok(_) => (
            StatusCode::OK,
            Json(json!({"ok":true,"detail":"Connected to the chat model."})),
        ),
        Err(err) => (err.status, Json(json!({"ok":false,"detail":err.message}))),
    }
}

pub async fn models(State(st): State<AppState>) -> AppResult<Json<Vec<String>>> {
    let (cfg, secret, stored) = {
        let _guard = st.ai_lock.lock().unwrap();
        (load(&st), key(&st), file_key(&st))
    };
    let result = request(cfg, secret.as_deref(), None, 10).await?;
    let list = result["data"]
        .as_array()
        .ok_or_else(|| provider_error("Missing model list from AI provider"))?;

    Ok(Json(
        list.iter()
            .filter_map(|item| item["id"].as_str())
            .filter(|id| !secret.iter().chain(&stored).any(|s| id.contains(s)))
            .map(str::to_owned)
            .collect(),
    ))
}
