use std::path::Path;
use std::process::Stdio;

use axum::extract::Request;
use axum::http::StatusCode;
use serde_json::Value;
use tokio::io::{AsyncBufReadExt, BufReader};
use tokio::process::Command;
use tokio_util::sync::CancellationToken;

use crate::state::{AppError, AppResult, AppState, MAX_JSON};

/// Builds a child command; on Windows it runs without a console window so ffmpeg never flashes one.
pub(crate) fn tool_command(program: &Path) -> Command {
    #[allow(unused_mut)]
    let mut cmd = Command::new(program);
    #[cfg(windows)]
    cmd.creation_flags(0x0800_0000); // CREATE_NO_WINDOW
    cmd
}

/// Resolves to stdout, or None if the command could not run or exited non-zero.
pub async fn run(command: &Path, args: &[String], cwd: Option<&Path>) -> Option<String> {
    let mut cmd = tool_command(command);
    cmd.args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null());
    if let Some(cwd) = cwd {
        cmd.current_dir(cwd);
    }
    let output = cmd.output().await.ok()?;
    if !output.status.success() {
        return None;
    }
    Some(String::from_utf8_lossy(&output.stdout).to_string())
}

/// Like run(), but keeps stderr: silencedetect and volumedetect report there, at info level.
pub async fn run_stderr(command: &Path, args: &[String], cwd: Option<&Path>) -> (Option<i32>, String, String) {
    let mut cmd = tool_command(command);
    cmd.args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    if let Some(cwd) = cwd {
        cmd.current_dir(cwd);
    }
    match cmd.output().await {
        Ok(output) => (
            output.status.code(),
            String::from_utf8_lossy(&output.stdout).to_string(),
            String::from_utf8_lossy(&output.stderr).to_string(),
        ),
        Err(_) => (None, String::new(), String::new()),
    }
}

/// Runs a command and parses `-progress pipe:1` output; cancelling kills the child.
pub async fn run_progress<F>(
    command: &Path,
    args: &[String],
    cwd: &Path,
    cancel: &CancellationToken,
    mut on_progress: F,
) -> Option<String>
where
    F: FnMut(f64),
{
    if cancel.is_cancelled() {
        return None;
    }
    let mut child = tool_command(command)
        .args(args)
        .current_dir(cwd)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .ok()?;
    let stdout = child.stdout.take()?;
    let mut lines = BufReader::new(stdout).lines();
    let mut out = String::new();
    let mut canceled = false;
    loop {
        tokio::select! {
            _ = cancel.cancelled() => {
                canceled = true;
                let _ = child.kill().await;
                break;
            }
            line = lines.next_line() => {
                match line {
                    Ok(Some(line)) => {
                        out.push_str(&line);
                        out.push('\n');
                        if let Some(value) = line.strip_prefix("out_time_ms=") {
                            if let Ok(us) = value.trim().parse::<f64>() {
                                on_progress(us / 1e6);
                            }
                        }
                    }
                    _ => break,
                }
            }
        }
    }
    if canceled {
        let _ = child.wait().await;
        return None;
    }
    // stdout is closed; wait for exit, still allowing cancel while waiting.
    let status = tokio::select! {
        _ = cancel.cancelled() => {
            let _ = child.kill().await;
            None
        }
        result = child.wait() => result.ok(),
    };
    match status {
        Some(s) if s.success() && !cancel.is_cancelled() => Some(out),
        _ => None,
    }
}

pub async fn ffprobe_duration(st: &AppState, path: &Path) -> f64 {
    let args: Vec<String> = [
        "-v", "error", "-show_entries", "format=duration", "-of", "csv=p=0",
        &path.to_string_lossy(),
    ]
    .iter()
    .map(|s| s.to_string())
    .collect();
    match run(&st.ffprobe, &args, None).await {
        Some(out) => out.trim().parse::<f64>().unwrap_or(0.0),
        None => 0.0,
    }
}

pub async fn ffprobe_has_audio(st: &AppState, path: &Path) -> bool {
    let args: Vec<String> = [
        "-v", "error", "-select_streams", "a", "-show_entries", "stream=index", "-of", "csv=p=0",
        &path.to_string_lossy(),
    ]
    .iter()
    .map(|s| s.to_string())
    .collect();
    matches!(run(&st.ffprobe, &args, None).await, Some(s) if !s.trim().is_empty())
}

/// MediaRecorder WebM has no duration; returns 0 if the file has none, error if it is not a video.
pub async fn probe_upload(st: &AppState, file: &Path) -> AppResult<i64> {
    let args: Vec<String> = [
        "-v", "error", "-format_whitelist", "matroska,mov", "-protocol_whitelist", "file",
        "-select_streams", "v", "-show_entries",
        "stream=index:stream_disposition=attached_pic:format=duration", "-of", "json",
        &file.to_string_lossy(),
    ]
    .iter()
    .map(|s| s.to_string())
    .collect();
    let output = run(&st.ffprobe, &args, None).await.ok_or_else(|| AppError::bad("Upload is not a video"))?;
    let parsed: serde_json::Value = serde_json::from_str(&output).map_err(|_| AppError::bad("Upload is not a video"))?;
    let has_video = parsed["streams"]
        .as_array()
        .map(|streams| streams.iter().any(|s| s["disposition"]["attached_pic"].as_i64().unwrap_or(0) == 0))
        .unwrap_or(false);
    if !has_video {
        return Err(AppError::bad("Upload is not a video"));
    }
    let duration = parsed["format"]["duration"].as_str().and_then(|v| v.parse::<f64>().ok()).unwrap_or(0.0);
    Ok((duration * 1000.0).round() as i64)
}

/// Breaks on spaces only, matching the editor's drawtext wrap.
pub fn wrap(text: &str, chars: usize) -> Vec<String> {
    let mut lines: Vec<String> = vec![String::new()];
    for word in text.trim().split_whitespace() {
        let last_len = lines.last().map(|l| l.chars().count()).unwrap_or(0);
        if last_len > 0 && last_len + 1 + word.chars().count() > chars {
            lines.push(word.to_string());
        } else {
            let last = lines.last_mut().unwrap();
            if !last.is_empty() {
                last.push(' ');
            }
            last.push_str(word);
        }
    }
    lines
}

pub fn srt_time(seconds: f64) -> String {
    let ms = (seconds * 1000.0).round().max(0.0) as u64;
    format!(
        "{:02}:{:02}:{:02},{:03}",
        ms / 3_600_000,
        (ms / 60_000) % 60,
        (ms / 1000) % 60,
        ms % 1000
    )
}

pub fn to_srt(captions: &[serde_json::Value]) -> String {
    let mut sorted: Vec<&serde_json::Value> = captions.iter().collect();
    sorted.sort_by(|a, b| {
        let av = a["start"].as_f64().unwrap_or(0.0);
        let bv = b["start"].as_f64().unwrap_or(0.0);
        av.partial_cmp(&bv).unwrap_or(std::cmp::Ordering::Equal)
    });
    let mut out = String::new();
    for (i, caption) in sorted.iter().enumerate() {
        let start = caption["start"].as_f64().unwrap_or(0.0);
        let end = caption["end"].as_f64().unwrap_or(0.0);
        let text = caption["text"].as_str().unwrap_or("").trim();
        let text = text
            .lines()
            .map(|l| l.trim())
            .filter(|l| !l.is_empty())
            .collect::<Vec<_>>()
            .join("\n");
        out.push_str(&format!("{}\n{} --> {}\n{}\n\n", i + 1, srt_time(start), srt_time(end), text));
    }
    out
}

pub fn percent_decode(value: &str) -> String {
    let bytes = value.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%' && i + 2 < bytes.len() {
            let hex = std::str::from_utf8(&bytes[i + 1..i + 3]).ok();
            if let Some(byte) = hex.and_then(|h| u8::from_str_radix(h, 16).ok()) {
                out.push(byte);
                i += 3;
                continue;
            }
        }
        out.push(bytes[i]);
        i += 1;
    }
    String::from_utf8_lossy(&out).to_string()
}

pub fn sanitize_filename(title: &str, fallback: &str) -> String {
    let filtered: String = title
        .chars()
        .filter(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | ' '))
        .collect();
    let trimmed = filtered.trim();
    let cut: String = trimmed.chars().take(60).collect();
    if cut.is_empty() { fallback.to_string() } else { cut }
}

/// Mirrors JavaScript's Number(): blank strings are 0, anything unparsable is NaN.
pub fn js_number(value: &str) -> f64 {
    let trimmed = value.trim();
    if trimmed.is_empty() {
        return 0.0;
    }
    trimmed.parse::<f64>().unwrap_or(f64::NAN)
}

/// Reads a JSON request body with the original 1 MiB cap. Primitives and null are rejected,
/// matching the Node server's `Body must be a JSON object`; arrays pass through and are
/// validated by the individual handlers.
pub async fn read_json(req: Request) -> AppResult<Value> {
    let (parts, body) = req.into_parts();
    if let Some(length) = parts
        .headers
        .get("content-length")
        .and_then(|v| v.to_str().ok())
        .and_then(|v| v.trim().parse::<u64>().ok())
    {
        if length > MAX_JSON as u64 {
            return Err(AppError::new(StatusCode::PAYLOAD_TOO_LARGE, "Body too large"));
        }
    }
    let bytes = axum::body::to_bytes(body, MAX_JSON + 1)
        .await
        .map_err(|_| AppError::new(StatusCode::PAYLOAD_TOO_LARGE, "Body too large"))?;
    if bytes.len() > MAX_JSON {
        return Err(AppError::new(StatusCode::PAYLOAD_TOO_LARGE, "Body too large"));
    }
    let value: Value =
        serde_json::from_slice(&bytes).map_err(|_| AppError::bad("Body must be a JSON object"))?;
    if value.is_object() || value.is_array() {
        Ok(value)
    } else {
        Err(AppError::bad("Body must be a JSON object"))
    }
}

#[cfg(test)]
mod tests {
    use crate::{state::is_color, valid_id};

    #[test]
    fn valid_id_accepts_only_safe_ids() {
        assert!(valid_id("abc-123"));
        for id in ["", "../x", "A"] {
            assert!(!valid_id(id));
        }
    }

    #[test]
    fn is_color_requires_hex_rgb() {
        assert!(is_color("#ffffff"));
        for color in ["red", "white", "red:x", "white,drawbox"] {
            assert!(!is_color(color));
        }
    }
}
