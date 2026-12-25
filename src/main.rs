mod create;
mod transcribe;
mod ai;
mod agent;
mod clean;
#[cfg(test)]
mod ai_tests;
mod media;
mod render;
mod state;
mod update;
mod util;

use std::collections::HashMap;
use std::net::Ipv4Addr;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use axum::extract::{Path as AxPath, Query, Request, State};
use axum::http::{header, HeaderValue, Method, StatusCode};
use axum::middleware::{self, Next};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use axum::{Json, Router};
use rust_embed::RustEmbed;
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use subtle::ConstantTimeEq;
use tokio::net::TcpListener;

use crate::state::{clean_title, init_db, now_ms, AppError, AppResult, AppState, Inner};
use crate::util::read_json;

#[derive(RustEmbed)]
#[folder = "public/"]
pub(crate) struct PublicAssets;

#[derive(RustEmbed)]
#[folder = "fonts/"]
struct FontAssets;

const VERSION: &str = env!("CARGO_PKG_VERSION");
/// Where "Support Kinemara" sends people: a Stripe Payment Link, pay what you want.
const DONATE_URL: &str = "https://buy.stripe.com/cNi14n2ARaWrgnR0t77EQ01";
const DEFAULT_PORT: u16 = 3001;

struct Options {
    data: Option<PathBuf>,
    port: Option<u16>,
    port_from_cli: bool,
    no_open: bool,
    token: Option<String>,
    ffmpeg: Option<PathBuf>,
    ffprobe: Option<PathBuf>,
}

fn usage() -> String {
    format!(
        "Kinemara — free screen recorder & video editor\nVersion {VERSION}\n\
\n\
USAGE:\n\
    kinemara [OPTIONS]\n\
\n\
OPTIONS:\n\
    --port <PORT>     Port to listen on (default: {DEFAULT_PORT}; uses the next free port if busy)\n\
    --data <DIR>      Folder for recordings, brand assets and the database\n\
                      (default: OS application-data folder)\n\
    --token <TOKEN>   Require a token to open the app (env: KINEMARA_TOKEN)\n\
    --no-open         Do not open the browser automatically\n\
    -h, --help        Show this help\n\
    -V, --version     Show the version\n\
\n\
ENVIRONMENT:\n\
    KINEMARA_DATA, KINEMARA_TOKEN, KINEMARA_AI_KEY, PORT, FFMPEG, FFPROBE\n\
\n\
The app listens on 127.0.0.1 only. Close the console window or press Ctrl+C to quit.\n"
    )
}

fn parse_args() -> Result<Options, String> {
    let mut opts = Options {
        data: None,
        port: None,
        port_from_cli: false,
        no_open: false,
        token: None,
        ffmpeg: None,
        ffprobe: None,
    };
    let args: Vec<String> = std::env::args().skip(1).collect();
    let mut i = 0;
    while i < args.len() {
        let arg = &args[i];
        let (name, inline) = match arg.split_once('=') {
            Some((n, v)) if n.starts_with("--") => (n, Some(v.to_string())),
            _ => (arg.as_str(), None),
        };
        let mut take_value = |what: &str| -> Result<String, String> {
            if let Some(v) = &inline {
                return Ok(v.clone());
            }
            i += 1;
            args.get(i)
                .cloned()
                .ok_or_else(|| format!("{what} needs a value"))
        };
        match name {
            "-h" | "--help" => {
                print!("{}", usage());
                std::process::exit(0);
            }
            "-V" | "--version" => {
                println!("Kinemara {VERSION}");
                std::process::exit(0);
            }
            "--no-open" => {
                if inline.is_some() {
                    return Err("--no-open does not take a value".into());
                }
                opts.no_open = true;
            }
            "--port" => {
                let value = take_value("--port")?;
                let port: u16 = value.trim().parse().map_err(|_| format!("Invalid port: {value}"))?;
                opts.port = Some(port);
                opts.port_from_cli = true;
            }
            "--data" => {
                let value = take_value("--data")?;
                if value.trim().is_empty() {
                    return Err("--data needs a folder".into());
                }
                opts.data = Some(expand_tilde(PathBuf::from(value)));
            }
            "--token" => {
                let value = take_value("--token")?;
                opts.token = if value.is_empty() { None } else { Some(value) };
            }
            "--ffmpeg" => {
                let value = take_value("--ffmpeg")?;
                opts.ffmpeg = Some(PathBuf::from(value));
            }
            "--ffprobe" => {
                let value = take_value("--ffprobe")?;
                opts.ffprobe = Some(PathBuf::from(value));
            }
            other => {
                return Err(format!("Unknown option: {other}"));
            }
        }
        i += 1;
    }
    Ok(opts)
}

fn expand_tilde(path: PathBuf) -> PathBuf {
    let Some(raw) = path.to_str() else { return path };
    if raw == "~" || raw.starts_with("~/") || raw.starts_with("~\\") {
        if let Some(home) = std::env::var_os("HOME").or_else(|| std::env::var_os("USERPROFILE")) {
            let home = PathBuf::from(home);
            if raw == "~" {
                return home;
            }
            return home.join(&raw[2..]);
        }
    }
    path
}

fn data_folder(base: PathBuf, old: &str, new: &str) -> PathBuf {
    let legacy = base.join(old);
    if legacy.is_dir() {
        legacy
    } else {
        base.join(new)
    }
}

#[test]
fn data_folder_prefers_existing_recordings() {
    for (old, new) in [("Clip", "Kinemara"), ("clip", "kinemara")] {
        let dir = tempfile::tempdir().unwrap();
        let base = dir.path();
        assert_eq!(data_folder(base.into(), old, new), base.join(new));
        std::fs::create_dir(base.join(new)).unwrap();
        std::fs::create_dir(base.join(old)).unwrap();
        assert_eq!(data_folder(base.into(), old, new), base.join(old));
    }
}

fn default_data_dir() -> PathBuf {
    #[cfg(windows)]
    {
        if let Some(dir) = std::env::var_os("LOCALAPPDATA").filter(|v| !v.is_empty()) {
            return data_folder(PathBuf::from(dir), "Clip", "Kinemara");
        }
        if let Some(profile) = std::env::var_os("USERPROFILE") {
            return data_folder(PathBuf::from(profile).join("AppData").join("Local"), "Clip", "Kinemara");
        }
    }
    #[cfg(target_os = "macos")]
    {
        if let Some(home) = std::env::var_os("HOME") {
            return data_folder(PathBuf::from(home)
                .join("Library")
                .join("Application Support"), "Clip", "Kinemara");
        }
    }
    #[cfg(all(unix, not(target_os = "macos")))]
    {
        if let Some(xdg) = std::env::var_os("XDG_DATA_HOME").filter(|v| !v.is_empty()) {
            return data_folder(PathBuf::from(xdg), "clip", "kinemara");
        }
        if let Some(home) = std::env::var_os("HOME") {
            return data_folder(PathBuf::from(home).join(".local").join("share"), "clip", "kinemara");
        }
    }
    if let Ok(exe) = std::env::current_exe() {
        if let Some(dir) = exe.parent() {
            return data_folder(dir.into(), "clip-data", "kinemara-data");
        }
    }
    data_folder(PathBuf::new(), "clip-data", "kinemara-data")
}

fn env_non_empty(key: &str) -> Option<String> {
    std::env::var(key).ok().filter(|v| !v.is_empty())
}

/// FFMPEG/FFPROBE env -> alongside the executable -> PATH.
fn resolve_tool(cli: Option<&PathBuf>, env_key: &str, file_stem: &str) -> PathBuf {
    if let Some(path) = cli {
        return path.clone();
    }
    if let Some(value) = env_non_empty(env_key) {
        let path = PathBuf::from(&value);
        // A bare command name ("ffmpeg") is resolved through PATH; a path is used as given.
        if path.components().count() > 1 || path.exists() {
            return path;
        }
        return path;
    }
    let exe_name = if cfg!(windows) { format!("{file_stem}.exe") } else { file_stem.to_string() };
    if let Ok(exe) = std::env::current_exe() {
        if let Some(dir) = exe.parent() {
            let candidate = dir.join(&exe_name);
            if candidate.is_file() {
                return candidate;
            }
        }
    }
    PathBuf::from(exe_name)
}

fn tool_available(tool: &Path) -> bool {
    std::process::Command::new(tool)
        .arg("-version")
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .map(|s| s.success())
        .unwrap_or(false)
}

fn extract_fonts(fonts_dir: &Path) -> std::io::Result<()> {
    for name in FontAssets::iter() {
        let rel = name.as_ref();
        if rel.contains('/') || rel.contains('\\') || rel.contains("..") {
            continue;
        }
        let Some(content) = FontAssets::get(rel) else { continue };
        let dest = fonts_dir.join(rel);
        let current = std::fs::read(&dest).ok();
        if current.as_deref() != Some(content.data.as_ref()) {
            std::fs::write(&dest, content.data.as_ref())?;
        }
    }
    Ok(())
}

/// True when a Kinemara answers /api/health on 127.0.0.1:port (within 300 ms).
/// shortcut: with KINEMARA_TOKEN set the health route needs the token, so a second copy still starts; send it if that matters.
async fn is_kinemara(port: u16) -> bool {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    let probe = async {
        let mut s = tokio::net::TcpStream::connect((Ipv4Addr::LOCALHOST, port)).await.ok()?;
        let req = format!("GET /api/health HTTP/1.0\r\nHost: 127.0.0.1:{port}\r\n\r\n");
        s.write_all(req.as_bytes()).await.ok()?;
        let mut buf = Vec::new();
        s.take(4096).read_to_end(&mut buf).await.ok()?;
        Some(String::from_utf8_lossy(&buf).contains("\"app\":\"kinemara\""))
    };
    tokio::time::timeout(std::time::Duration::from_millis(300), probe).await.ok().flatten().unwrap_or(false)
}

/// The port of a Kinemara already running on base..base+19, the ports bind_listener tries, so a second launch
/// opens it instead of starting another server on the same data.
async fn running_instance(base: u16) -> Option<u16> {
    for offset in 0..20u16 {
        let port = base.checked_add(offset)?;
        if is_kinemara(port).await {
            return Some(port);
        }
    }
    None
}

async fn bind_listener(port: Option<u16>, from_cli: bool) -> std::io::Result<(TcpListener, u16)> {
    if let Some(port) = port {
        if port == 0 || from_cli {
            let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, port)).await?;
            let actual = listener.local_addr()?.port();
            return Ok((listener, actual));
        }
    }
    let base = port.unwrap_or(DEFAULT_PORT);
    if base != 0 {
        for offset in 0..20u16 {
            let Some(candidate) = base.checked_add(offset) else { break };
            if let Ok(listener) = TcpListener::bind((Ipv4Addr::LOCALHOST, candidate)).await {
                let actual = listener.local_addr()?.port();
                return Ok((listener, actual));
            }
        }
    }
    let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).await?;
    let actual = listener.local_addr()?.port();
    Ok((listener, actual))
}

// ---------------------------------------------------------------------------
// Auth and request guards
// ---------------------------------------------------------------------------

fn sha256(value: &str) -> [u8; 32] {
    let mut hasher = Sha256::new();
    hasher.update(value.as_bytes());
    hasher.finalize().into()
}

fn token_eq(candidate: &str, expected: &str) -> bool {
    let a = sha256(candidate);
    let b = sha256(expected);
    bool::from(a.ct_eq(&b))
}

/// URLSearchParams-style decoding: '+' is a space, then percent-escapes.
fn percent_decode_query(value: &str) -> String {
    let replaced = value.replace('+', " ");
    util::percent_decode(&replaced)
}

fn query_token(uri: &axum::http::Uri) -> Option<String> {
    let query = uri.query()?;
    for pair in query.split('&') {
        let (key, value) = pair.split_once('=').unwrap_or((pair, ""));
        if percent_decode_query(key) == "token" {
            return Some(percent_decode_query(value));
        }
    }
    None
}

fn cookie_token(headers: &axum::http::HeaderMap) -> Option<String> {
    let cookie = headers.get(header::COOKIE)?.to_str().ok()?;
    for part in cookie.split(';') {
        let part = part.trim_start();
        if let Some(value) = part.strip_prefix("clip_token=") {
            return Some(util::percent_decode(value));
        }
    }
    None
}

/// Matches JavaScript's encodeURIComponent for the characters used in cookies/URLs.
fn encode_uri_component(value: &str) -> String {
    let mut out = String::with_capacity(value.len());
    for &byte in value.as_bytes() {
        let ch = byte as char;
        if ch.is_ascii_alphanumeric() || matches!(ch, '-' | '_' | '.' | '!' | '~' | '*' | '\'' | '(' | ')') {
            out.push(ch);
        } else {
            out.push_str(&format!("%{byte:02X}"));
        }
    }
    out
}

async fn security(State(st): State<AppState>, req: Request, next: Next) -> Response {
    let host = req.headers().get(header::HOST).and_then(|v| v.to_str().ok()).unwrap_or("");
    if host != format!("127.0.0.1:{}", st.port) && host != format!("localhost:{}", st.port) {
        return AppError::new(StatusCode::FORBIDDEN, "Wrong host").into_response();
    }

    let mut set_cookie = false;
    if let Some(token) = st.token.as_deref() {
        let from_query = query_token(req.uri()).map(|candidate| token_eq(&candidate, token)).unwrap_or(false);
        let from_header = req
            .headers()
            .get("x-clip-token")
            .and_then(|v| v.to_str().ok())
            .map(|candidate| token_eq(candidate, token))
            .unwrap_or(false);
        let from_cookie = cookie_token(req.headers()).map(|candidate| token_eq(&candidate, token)).unwrap_or(false);
        if !from_query && !from_header && !from_cookie {
            return AppError::new(
                StatusCode::UNAUTHORIZED,
                "Missing or wrong token. Open this server once with ?token=<KINEMARA_TOKEN>.",
            )
            .into_response();
        }
        set_cookie = from_query;
    } else {
        // Even with no token, avoid burning time on the query string; nothing to do.
    }

    // Stop other websites driving this API from a visitor's browser.
    if req.method() != Method::GET {
        let cross_site = req
            .headers()
            .get("sec-fetch-site")
            .and_then(|v| v.to_str().ok())
            .map(|v| v.eq_ignore_ascii_case("cross-site"))
            .unwrap_or(false);
        if cross_site {
            return AppError::new(StatusCode::FORBIDDEN, "Cross-site request").into_response();
        }
    }

    if req.method() == Method::POST {
        let mime = req.headers().get(header::CONTENT_TYPE)
            .and_then(|v| v.to_str().ok())
            .and_then(|v| v.split(';').next())
            .unwrap_or("")
            .trim()
            .to_ascii_lowercase();
        let valid = match req.uri().path() {
            "/api/recordings" => mime.strip_prefix("video/").is_some_and(|s| !s.is_empty()),
            "/api/brand/watermark" => mime.strip_prefix("image/").is_some_and(|s| !s.is_empty()),
            "/api/brand/music" => mime.strip_prefix("audio/").is_some_and(|s| !s.is_empty()) || mime == "application/octet-stream",
            _ => mime == "application/json",
        };
        if !valid {
            return AppError::new(StatusCode::UNSUPPORTED_MEDIA_TYPE, "Unsupported media type").into_response();
        }
    }

    let mut response = next.run(req).await;
    if set_cookie {
        if let Some(token) = st.token.as_deref() {
            let cookie = format!(
                "clip_token={}; Path=/; Max-Age=31536000; HttpOnly; SameSite=Lax",
                encode_uri_component(token)
            );
            if let Ok(value) = HeaderValue::from_str(&cookie) {
                response.headers_mut().insert(header::SET_COOKIE, value);
            }
        }
    }
    response
}

// ---------------------------------------------------------------------------
// Static frontend (embedded in the binary)
// ---------------------------------------------------------------------------

fn not_found() -> Response {
    AppError::not_found("Not found").into_response()
}

fn valid_id(id: &str) -> bool {
    !id.is_empty() && id.chars().all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-')
}

fn page_for_path(pathname: &str) -> Option<&'static str> {
    match pathname {
        "/" => Some("/index.html"),
        "/library" => Some("/library.html"),
        "/stitch" => Some("/stitch.html"),
        "/create" => Some("/create.html"),
        "/ai" => Some("/ai.html"),
        "/help" => Some("/help.html"),
        _ => {
            if let Some(id) = pathname.strip_prefix("/watch/") {
                if valid_id(id) {
                    return Some("/watch.html");
                }
            }
            if let Some(id) = pathname.strip_prefix("/edit/") {
                if valid_id(id) {
                    return Some("/edit.html");
                }
            }
            None
        }
    }
}

fn mime_for(path: &str) -> Option<&'static str> {
    let ext = Path::new(path).extension().and_then(|e| e.to_str())?;
    match ext {
        "html" => Some("text/html; charset=utf-8"),
        "css" => Some("text/css; charset=utf-8"),
        "js" => Some("text/javascript; charset=utf-8"),
        "svg" => Some("image/svg+xml"),
        "png" => Some("image/png"),
        "webp" => Some("image/webp"),
        "ico" => Some("image/x-icon"),
        "mp3" => Some("audio/mpeg"), // built-in sound effects, played by the editor
        _ => None,
    }
}

fn static_asset(decoded_path: &str) -> Response {
    if !decoded_path.starts_with('/')
        || decoded_path.contains('\0')
        || decoded_path.contains('\\')
        || decoded_path.split('/').any(|seg| seg == "..")
    {
        return not_found();
    }
    let Some(mime) = mime_for(decoded_path) else {
        return not_found();
    };
    let rel = decoded_path.trim_start_matches('/');
    if rel.is_empty() {
        return not_found();
    }
    let Some(asset) = PublicAssets::get(rel) else {
        return not_found();
    };
    let mut bytes = asset.data.into_owned();
    // HTML pages carry a {{VERSION}} placeholder in the footer.
    if mime.starts_with("text/html") {
        if let Ok(text) = std::str::from_utf8(&bytes) {
            if text.contains("{{VERSION}}") {
                bytes = text.replace("{{VERSION}}", VERSION).into_bytes();
            }
        }
    }
    let mut response = Response::new(axum::body::Body::from(bytes.clone()));
    let headers = response.headers_mut();
    headers.insert(header::CONTENT_TYPE, HeaderValue::from_static(mime));
    headers.insert(header::CONTENT_LENGTH, HeaderValue::from_str(&bytes.len().to_string()).unwrap());
    headers.insert(header::X_CONTENT_TYPE_OPTIONS, HeaderValue::from_static("nosniff"));
    response
}

async fn fallback(req: Request) -> Response {
    if req.method() != Method::GET {
        return not_found();
    }
    let pathname = req.uri().path().to_string();
    if let Some(page) = page_for_path(&pathname) {
        return static_asset(page);
    }
    let decoded = util::percent_decode(&pathname);
    static_asset(&decoded)
}

// ---------------------------------------------------------------------------
// API handlers
// ---------------------------------------------------------------------------

async fn health() -> Json<Value> {
    Json(json!({ "ok": true, "app": "kinemara", "version": VERSION }))
}

async fn list_recordings(State(st): State<AppState>) -> AppResult<Response> {
    let rows = st.list_recordings()?;
    Ok(Json(rows).into_response())
}

async fn rename_recording(State(st): State<AppState>, AxPath(id): AxPath<String>, req: Request) -> AppResult<Response> {
    st.get_recording(&id)?;
    let payload = read_json(req).await?;
    let title = match payload.get("title") {
        Some(Value::String(s)) => s,
        _ => return Err(AppError::bad("Title must be a string")),
    };
    if title.chars().count() > 200 {
        return Err(AppError::bad("Title cannot exceed 200 characters"));
    }
    st.rename_recording(&id, &clean_title(title))?;
    let updated = st.get_recording(&id)?;
    Ok(Json(updated).into_response())
}

async fn delete_recording(State(st): State<AppState>, AxPath(id): AxPath<String>) -> AppResult<Response> {
    st.get_recording(&id)?;
    st.delete_recording(&id)?;
    st.waveforms.lock().unwrap().remove(&id);
    let _ = tokio::fs::remove_file(st.media.join(format!("{id}.webm"))).await;
    clean::remove_words(&st, &id);

    // Webm first so no new build can start; a running one must land before its output can be removed.
    let outputs = [st.media.join(format!("{id}.mp4")), st.media.join(format!("{id}.jpg"))];
    let waits: Vec<Arc<tokio::sync::Mutex<()>>> = {
        let building = st.building.lock().unwrap();
        outputs.iter().filter_map(|path| building.get(path).cloned()).collect()
    };
    for lock in waits {
        let _guard = lock.lock().await;
    }
    for output in &outputs {
        let _ = tokio::fs::remove_file(output).await;
    }
    Ok(Json(json!({ "ok": true })).into_response())
}

async fn add_comment(State(st): State<AppState>, AxPath(id): AxPath<String>, req: Request) -> AppResult<Response> {
    let recording = st.get_recording(&id)?;
    let payload = read_json(req).await?;
    let body = match payload.get("body").and_then(Value::as_str) {
        Some(body) if !body.trim().is_empty() => body.trim().to_string(),
        _ => return Err(AppError::bad("Comment body is required")),
    };
    let author = payload
        .get("author")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|name| !name.is_empty())
        .unwrap_or("Guest")
        .to_string();
    let t = payload
        .get("t")
        .and_then(Value::as_f64)
        .filter(|v| v.is_finite())
        .map(|v| v.clamp(0.0, recording.duration_ms as f64 / 1000.0));
    let comment = st.add_comment(&id, &author, &body, now_ms(), t)?;
    Ok((StatusCode::CREATED, Json(comment)).into_response())
}

async fn recording_detail(State(st): State<AppState>, AxPath(id): AxPath<String>) -> AppResult<Response> {
    media::get_recording_json(&st, &id).await
}

async fn youtube_thumbnail(
    State(st): State<AppState>,
    AxPath(id): AxPath<String>,
    Query(params): Query<HashMap<String, String>>,
) -> AppResult<Response> {
    media::serve_youtube_thumbnail(&st, &id, &params).await
}

async fn get_support(State(st): State<AppState>) -> Json<Value> {
    Json(json!({ "url": render::support_link(&st).unwrap_or_default() }))
}

/// Saves the user's own donate link. Blank clears it; anything else must be a plain http(s) URL.
async fn save_support(State(st): State<AppState>, req: Request) -> AppResult<Response> {
    let payload = read_json(req).await?;
    let url = payload.get("url").and_then(Value::as_str).unwrap_or("").trim().to_string();
    let path = st.data.join(render::SUPPORT_FILE);
    if url.is_empty() {
        let _ = std::fs::remove_file(&path);
        return Ok(Json(json!({ "ok": true, "url": "" })).into_response());
    }
    let ok = url.len() <= 300
        && reqwest::Url::parse(&url).is_ok_and(|u| matches!(u.scheme(), "http" | "https") && u.host_str().is_some());
    if !ok || url.chars().any(char::is_whitespace) {
        return Err(AppError::bad("Enter a web address starting with https://"));
    }
    std::fs::write(&path, &url)?;
    Ok(Json(json!({ "ok": true, "url": url })).into_response())
}

async fn metadata_json(State(st): State<AppState>, AxPath(id): AxPath<String>) -> AppResult<Response> {
    render::serve_metadata_json(&st, &id).await
}

async fn metadata_txt(State(st): State<AppState>, AxPath(id): AxPath<String>) -> AppResult<Response> {
    render::serve_metadata_txt(&st, &id).await
}

async fn serve_media(State(st): State<AppState>, AxPath(file): AxPath<String>, req: Request) -> Response {
    let Some((id, ext)) = file.rsplit_once('.') else {
        return not_found();
    };
    if !valid_id(id) {
        return not_found();
    }
    let range = req
        .headers()
        .get(header::RANGE)
        .and_then(|v| v.to_str().ok())
        .map(str::to_string);
    let result = match ext {
        "webm" => media::serve_media_range(&st, range, id).await,
        "mp4" => media::serve_mp4(&st, id).await,
        "jpg" => media::serve_thumbnail(&st, id).await,
        _ => return not_found(),
    };
    result.unwrap_or_else(|err| err.into_response())
}

async fn shutdown_signal() {
    let ctrl_c = async {
        let _ = tokio::signal::ctrl_c().await;
    };
    #[cfg(unix)]
    let terminate = async {
        if let Ok(mut signal) = tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate()) {
            signal.recv().await;
        } else {
            std::future::pending::<()>().await;
        }
    };
    #[cfg(not(unix))]
    let terminate = std::future::pending::<()>();
    tokio::select! {
        _ = ctrl_c => {},
        _ = terminate => {},
    }
}

fn open_browser(url: &str) {
    let url = url.to_string();
    #[cfg(target_os = "windows")]
    {
        use std::os::windows::process::CommandExt;
        let _ = std::process::Command::new("cmd")
            .args(["/C", "start", "", &url])
            .creation_flags(0x0800_0000) // CREATE_NO_WINDOW
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn();
    }
    #[cfg(target_os = "macos")]
    {
        let _ = std::process::Command::new("open")
            .arg(&url)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn();
    }
    #[cfg(all(unix, not(target_os = "macos")))]
    {
        std::thread::spawn(move || {
            for opener in ["xdg-open", "gio", "sensible-browser"] {
                let mut cmd = std::process::Command::new(opener);
                if opener == "gio" {
                    cmd.arg("open");
                }
                cmd.arg(&url)
                    .stdin(Stdio::null())
                    .stdout(Stdio::null())
                    .stderr(Stdio::null());
                if let Ok(status) = cmd.status() {
                    if status.success() {
                        break;
                    }
                }
            }
        });
    }
    #[cfg(not(any(target_os = "windows", target_os = "macos", unix)))]
    {
        let _ = url;
    }
}

pub fn build_router(state: AppState) -> Router {
    Router::new()
        .route("/api/health", get(health))
        .route("/api/update", get(update::check))
        .route("/donate", get(|| async { axum::response::Redirect::temporary(DONATE_URL) }))
        .route("/api/brand/support", get(get_support).post(save_support))
        .route("/api/ai/settings", get(ai::settings).post(ai::save))
        .route("/api/ai/test", post(ai::test_connection))
        .route("/api/ai/speech-test", post(ai::speech_test))
        .route("/api/ai/models", get(ai::models))
        .route("/api/ai/speech", post(ai::save_speech))
        .route("/api/recordings", get(list_recordings).post(media::create_recording))
        .route(
            "/api/recordings/{id}",
            get(recording_detail)
                .patch(rename_recording)
                .delete(delete_recording),
        )
        .route("/api/recordings/{id}/comments", post(add_comment))
        .route("/api/recordings/{id}/render", post(render::start_render))
        .route("/api/renders/{id}", get(render::get_render_job).delete(render::cancel_render_job))
        .route("/api/recordings/{id}/silence", get(render::detect_silence))
        .route("/api/recordings/{id}/captions.srt", get(render::serve_srt))
        .route("/api/recordings/{id}/thumbnail.jpg", get(youtube_thumbnail))
        .route("/api/recordings/{id}/metadata.json", get(metadata_json))
        .route("/api/recordings/{id}/metadata.txt", get(metadata_txt))
        .route("/api/recordings/{id}/package.zip", get(render::serve_package))
        .route("/api/create/available", get(create::available))
        .route("/api/create", post(create::start))
        .route("/api/create/{job}", get(create::status))
        .route("/api/stitch", post(render::stitch))
        .route(
            "/api/brand/watermark",
            get(media::serve_watermark)
                .post(media::save_watermark)
                .delete(media::delete_watermark),
        )
        .route("/api/brand/music", get(media::list_music).post(media::save_music))
        .route("/api/brand/music/{id}", get(media::serve_music).delete(media::delete_music))
        .route("/api/recordings/{id}/ai-edit", post(ai::ai_edit))
        .route("/api/recordings/{id}/clean", post(clean::clean))
        .route("/api/sfx", get(|| async { axum::Json(render::SFX) }))
        .route("/api/recordings/{id}/transcribe", post(transcribe::start))
        .route("/api/recordings/{id}/transcript", get(transcribe::get))
        .route("/api/transcribe/{id}", get(transcribe::status))
        .route("/media/{file}", get(serve_media))
        .fallback(fallback)
        .layer(middleware::from_fn_with_state(state.clone(), security))
        .with_state(state)
}

#[tokio::main]
async fn main() {
    let opts = match parse_args() {
        Ok(opts) => opts,
        Err(message) => {
            eprintln!("kinemara: {message}\n\n{}", usage());
            std::process::exit(2);
        }
    };

    let data = opts
        .data
        .clone()
        .or_else(|| env_non_empty("KINEMARA_DATA").or_else(|| env_non_empty("CLIP_DATA")).map(PathBuf::from))
        .map(expand_tilde)
        .unwrap_or_else(default_data_dir);

    let media_dir = data.join("media");
    let tmp_dir = data.join("tmp");
    let brand_dir = data.join("brand");
    let music_dir = brand_dir.join("music");
    let fonts_dir = data.join("fonts");
    let watermark = brand_dir.join("watermark.png");

    for dir in [&data, &media_dir, &tmp_dir, &brand_dir, &music_dir, &fonts_dir] {
        if let Err(err) = std::fs::create_dir_all(dir) {
            eprintln!("kinemara: cannot create data folder {}: {err}", dir.display());
            eprintln!("Choose another folder with --data <DIR> or KINEMARA_DATA.");
            std::process::exit(1);
        }
    }
    if let Err(err) = extract_fonts(&fonts_dir) {
        eprintln!("kinemara: warning: could not write fonts to {}: {err}", fonts_dir.display());
    }

    let db_path = data.join("clip.db");
    let db = match init_db(&db_path) {
        Ok(conn) => conn,
        Err(err) => {
            eprintln!("kinemara: cannot open database {}: {err}", db_path.display());
            std::process::exit(1);
        }
    };

    let ffmpeg = resolve_tool(opts.ffmpeg.as_ref(), "FFMPEG", "ffmpeg");
    let ffprobe = resolve_tool(opts.ffprobe.as_ref(), "FFPROBE", "ffprobe");
    let ffmpeg_ok = tool_available(&ffmpeg);
    let ffprobe_ok = tool_available(&ffprobe);

    let token = opts
        .token
        .clone()
        .or_else(|| env_non_empty("KINEMARA_TOKEN").or_else(|| env_non_empty("CLIP_TOKEN")));
    let port = opts.port.or_else(|| env_non_empty("PORT").and_then(|v| v.parse::<u16>().ok()));

    if !opts.port_from_cli {
        if let Some(running) = running_instance(port.unwrap_or(DEFAULT_PORT)).await {
            let url = format!("http://127.0.0.1:{running}/");
            println!("Kinemara is already running: {url}");
            if !opts.no_open {
                open_browser(&url);
            }
            return;
        }
    }

    let (listener, actual_port) = match bind_listener(port, opts.port_from_cli).await {
        Ok(pair) => pair,
        Err(err) => {
            eprintln!("kinemara: cannot listen on 127.0.0.1:{}: {err}", port.unwrap_or(DEFAULT_PORT));
            if opts.port_from_cli {
                eprintln!("Close the program using that port or choose another one with --port <PORT>.");
            }
            std::process::exit(1);
        }
    };

    let inner = Inner {
        data: data.clone(),
        ai_lock: Mutex::new(()),
        port: actual_port,
        media: media_dir,
        tmp: tmp_dir,
        music: music_dir,
        watermark,
        db: Mutex::new(db),
        ffmpeg,
        ffprobe,
        token: token.clone(),
        creations: Mutex::new(HashMap::new()),
        transcripts: Mutex::new(HashMap::new()),
        jobs: Mutex::new(HashMap::new()),
        waveforms: Mutex::new(HashMap::new()),
        building: Mutex::new(HashMap::new()),
    };
    let state = AppState(Arc::new(inner));

    let app = build_router(state.clone());

    let base_url = format!("http://127.0.0.1:{actual_port}");
    let open_url = match &token {
        Some(token) => format!("{base_url}/?token={}", encode_uri_component(token)),
        None => format!("{base_url}/"),
    };

    println!("Kinemara {VERSION}");
    println!("  Open:    {base_url}");
    println!("  Data:    {}", data.display());
    println!("  ffmpeg:  {}{}", state.ffmpeg.display(), if ffmpeg_ok { "" } else { "  (not working)" });
    println!("  ffprobe: {}{}", state.ffprobe.display(), if ffprobe_ok { "" } else { "  (not working)" });
    if token.is_some() {
        println!("  Token:   required (the browser link includes it once)");
    }
    println!("Keep this window open while you use Kinemara. Press Ctrl+C to quit.");
    if !ffmpeg_ok || !ffprobe_ok {
        eprintln!();
        eprintln!("Warning: ffmpeg and ffprobe must be available to import and render videos.");
        eprintln!("Put ffmpeg.exe and ffprobe.exe next to kinemara.exe, or set FFMPEG and FFPROBE.");
    }

    if !opts.no_open {
        open_browser(&open_url);
    }

    let serve = axum::serve(listener, app).with_graceful_shutdown(shutdown_signal());
    if let Err(err) = serve.await {
        eprintln!("kinemara: server error: {err}");
    }

    // Stop any running render so ffmpeg does not outlive the server.
    let jobs: Vec<Arc<render::RenderJob>> = state.jobs.lock().unwrap().values().cloned().collect();
    for job in jobs {
        job.cancel.cancel();
    }
    if !state.jobs.lock().unwrap().is_empty() {
        tokio::time::sleep(Duration::from_millis(300)).await;
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn sound_effects_are_served_as_mp3() {
        let res = super::static_asset("/sfx/ding.mp3");
        assert_eq!(res.status(), axum::http::StatusCode::OK);
        assert_eq!(res.headers()["content-type"], "audio/mpeg");
    }
    use super::*;
    use axum::body::Body;
    use tower::ServiceExt;

    #[tokio::test]
    async fn a_second_launch_finds_the_running_kinemara() {
        let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).await.unwrap();
        let port = listener.local_addr().unwrap().port();
        let (_dir, st) = test_state_on(port, None);  // the Host check compares with the real port
        tokio::spawn(async move { axum::serve(listener, build_router(st)).await.unwrap() });
        assert!(is_kinemara(port).await);
        assert_eq!(running_instance(port).await, Some(port));

        // another program answering on a port (the old Node Clip, say) is not Kinemara
        let other = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).await.unwrap();
        let other_port = other.local_addr().unwrap().port();
        tokio::spawn(async move {
            use tokio::io::AsyncWriteExt;
            let (mut s, _) = other.accept().await.unwrap();
            let _ = s.write_all(b"HTTP/1.0 200 OK\r\n\r\n{\"ok\":true}").await;
        });
        assert!(!is_kinemara(other_port).await);
    }

    pub(crate) fn test_state(token: Option<&str>) -> (tempfile::TempDir, AppState) {
        test_state_on(4321, token)
    }

    fn test_state_on(port: u16, token: Option<&str>) -> (tempfile::TempDir, AppState) {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        let state = AppState(Arc::new(Inner {
            data: root.into(),
            ai_lock: Mutex::new(()),
            port,
            media: root.into(),
            tmp: root.into(),
            music: root.into(),
            watermark: root.join("watermark.png"),
            db: Mutex::new(init_db(&root.join("clip.db")).unwrap()),
            ffmpeg: "ffmpeg".into(),
            ffprobe: "ffprobe".into(),
            token: token.map(str::to_owned),
            creations: Mutex::new(HashMap::new()),
            transcripts: Mutex::new(HashMap::new()),
            jobs: Mutex::new(HashMap::new()),
            waveforms: Mutex::new(HashMap::new()),
            building: Mutex::new(HashMap::new()),
        }));
        (dir, state)
    }

    async fn status(req: axum::http::request::Builder, token: Option<&str>) -> StatusCode {
        let (_dir, state) = test_state(token);
        let req = req.body(Body::empty()).unwrap();
        build_router(state).oneshot(req).await.unwrap().status()
    }

    #[tokio::test]
    async fn donate_redirects_to_the_payment_page() {
        let (_dir, state) = test_state(None);
        let res = build_router(state)
            .oneshot(Request::get("/donate").header(header::HOST, "localhost:4321").body(Body::empty()).unwrap())
            .await
            .unwrap();
        assert_eq!(res.status(), StatusCode::TEMPORARY_REDIRECT);
        assert_eq!(res.headers()[header::LOCATION], DONATE_URL);
    }

    #[tokio::test]
    async fn support_link_is_validated_and_added_to_descriptions() {
        let (_dir, state) = test_state(None);
        let post = |url: &str| {
            Request::post("/api/brand/support")
                .header(header::HOST, "localhost:4321")
                .header(header::CONTENT_TYPE, "application/json")
                .body(Body::from(json!({ "url": url }).to_string()))
                .unwrap()
        };
        for bad in ["javascript:alert(1)", "ftp://x.example", "not a url", "https://a.example/x y"] {
            let res = build_router(state.clone()).oneshot(post(bad)).await.unwrap();
            assert_eq!(res.status(), StatusCode::BAD_REQUEST, "{bad}");
        }
        let res = build_router(state.clone()).oneshot(post("https://buy.stripe.com/test_123")).await.unwrap();
        assert_eq!(res.status(), StatusCode::OK);
        let text = render::description_text(&state, "My video", &[json!({ "t": 0.0, "title": "Intro" })]);
        assert!(text.contains("Support this channel: https://buy.stripe.com/test_123"), "{text}");
        assert!(text.contains("Made with Kinemara: https://diyyourdata.com/kinemara"));
        build_router(state.clone()).oneshot(post("")).await.unwrap();
        assert!(!render::description_text(&state, "My video", &[]).contains("Support this channel"));
    }

    #[tokio::test]
    async fn help_page_is_embedded() {
        let req = Request::get("/help").header(header::HOST, "localhost:4321");
        assert_eq!(status(req, None).await, StatusCode::OK);
    }

    fn post_request(path: &str, mime: &str) -> axum::http::request::Builder {
        axum::http::Request::post(path)
            .header(header::HOST, "localhost:4321")
            .header(header::CONTENT_TYPE, mime)
    }

    #[tokio::test]
    async fn host_other_than_localhost_is_refused() {
        for host in ["evil.example:4321", "localhost:1234"] {
            let req = axum::http::Request::get("/api/recordings").header(header::HOST, host);
            assert_eq!(status(req, None).await, StatusCode::FORBIDDEN);
        }
    }

    #[tokio::test]
    async fn localhost_hosts_are_allowed() {
        for host in ["127.0.0.1:4321", "localhost:4321"] {
            let req = axum::http::Request::get("/api/recordings").header(header::HOST, host);
            assert_eq!(status(req, None).await, StatusCode::OK);
        }
    }

    #[tokio::test]
    async fn post_without_json_is_415() {
        let req = post_request("/api/stitch", "text/plain");
        assert_eq!(status(req, None).await, StatusCode::UNSUPPORTED_MEDIA_TYPE);
    }

    #[tokio::test]
    async fn uploads_keep_their_media_types() {
        for (path, mime) in [
            ("/api/recordings", "video/webm"),
            ("/api/brand/watermark", "image/png"),
            ("/api/brand/music", "audio/mpeg"),
        ] {
            assert_ne!(status(post_request(path, mime), None).await, StatusCode::UNSUPPORTED_MEDIA_TYPE);
            assert_eq!(status(post_request(path, "text/plain"), None).await, StatusCode::UNSUPPORTED_MEDIA_TYPE);
        }
        // A music file the browser can't type is sent as octet-stream (a preflighted type, so still not cross-site).
        assert_ne!(status(post_request("/api/brand/music", "application/octet-stream"), None).await, StatusCode::UNSUPPORTED_MEDIA_TYPE);
    }

    #[tokio::test]
    async fn cross_site_post_is_403() {
        let req = post_request("/api/stitch", "application/json").header("sec-fetch-site", "cross-site");
        assert_eq!(status(req, None).await, StatusCode::FORBIDDEN);
    }

    #[tokio::test]
    async fn wrong_token_is_401() {
        let req = post_request("/api/stitch", "application/json").header("x-clip-token", "wrong");
        assert_eq!(status(req, Some("expected")).await, StatusCode::UNAUTHORIZED);
    }
}
