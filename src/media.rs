use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use axum::body::Body;
use axum::extract::{Path as AxPath, Request, State};
use axum::http::{header, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::Json;
use base64::Engine;
use futures_util::StreamExt;
use serde_json::json;
use tokio::io::{AsyncReadExt, AsyncSeekExt, AsyncWriteExt};
use tokio_util::io::ReaderStream;

use crate::state::{clean_title, now_ms, AppError, AppResult, AppState, MusicRow, Recording, ASPECTS, MAX_DURATION_MS, MAX_MUSIC, MAX_UPLOAD, MAX_WATERMARK};
use crate::util::{ffprobe_has_audio, percent_decode, probe_upload, run, sanitize_filename, wrap};
use uuid::Uuid;

const PNG_MAGIC: [u8; 8] = [0x89, 0x50, 0x4e, 0x47, 0x0d, 0x0a, 0x1a, 0x0a];

pub fn audio_mime(ext: &str) -> Option<(&'static str, &'static str)> {
    match ext {
        "mp3" => Some(("audio/mpeg", "mp3")),
        "m4a" => Some(("audio/mp4", "mov")),
        "wav" => Some(("audio/wav", "wav")),
        "ogg" => Some(("audio/ogg", "ogg")),
        _ => None,
    }
}

pub async fn create_recording(State(st): State<AppState>, req: Request) -> AppResult<Response> {
    if let Some(len) = req.headers().get("content-length").and_then(|v| v.to_str().ok()).and_then(|v| v.parse::<u64>().ok()) {
        if len > MAX_UPLOAD {
            return Err(AppError::new(StatusCode::PAYLOAD_TOO_LARGE, "Upload exceeds 500 MB"));
        }
    }
    let title = req
        .headers()
        .get("x-title")
        .map(|v| String::from_utf8_lossy(v.as_bytes()).to_string())
        .unwrap_or_default();
    let claimed_ms = req
        .headers()
        .get("x-duration-ms")
        .and_then(|v| v.to_str().ok())
        .and_then(|v| v.trim().parse::<i64>().ok())
        .unwrap_or(0)
        .clamp(0, MAX_DURATION_MS);

    let id = Uuid::new_v4().to_string();
    let file = st.media.join(format!("{id}.webm"));
    let partial = st.media.join(format!("{id}.webm.part"));
    let mut out = match tokio::fs::File::create(&partial).await {
        Ok(f) => f,
        Err(err) => return Err(err.into()),
    };
    let mut size: u64 = 0;
    {
        let mut stream = req.into_body().into_data_stream();
        while let Some(chunk) = stream.next().await {
            let bytes = match chunk {
                Ok(b) => b,
                Err(_) => {
                    let _ = tokio::fs::remove_file(&partial).await;
                    return Err(AppError::bad("Upload interrupted"));
                }
            };
            size += bytes.len() as u64;
            if size > MAX_UPLOAD {
                drop(out);
                let _ = tokio::fs::remove_file(&partial).await;
                return Err(AppError::new(StatusCode::PAYLOAD_TOO_LARGE, "Upload exceeds 500 MB"));
            }
            if let Err(err) = out.write_all(&bytes).await {
                let _ = tokio::fs::remove_file(&partial).await;
                return Err(err.into());
            }
        }
    }
    if let Err(err) = out.flush().await {
        let _ = tokio::fs::remove_file(&partial).await;
        return Err(err.into());
    }
    drop(out);
    if size == 0 {
        let _ = tokio::fs::remove_file(&partial).await;
        return Err(AppError::bad("Empty upload"));
    }
    let probed = match probe_upload(&st, &partial).await {
        Ok(ms) => ms,
        Err(err) => {
            let _ = tokio::fs::remove_file(&partial).await;
            return Err(err);
        }
    };
    let duration_ms = if probed > 0 { probed } else { claimed_ms };
    if let Err(err) = tokio::fs::rename(&partial, &file).await {
        let _ = tokio::fs::remove_file(&partial).await;
        return Err(err.into());
    }
    st.insert_recording(
        &id,
        &clean_title(&title),
        now_ms(),
        duration_ms,
        size as i64,
        "video/webm",
        None,
        None,
        None,
    )?;
    Ok((StatusCode::CREATED, Json(json!({ "id": id, "url": format!("/watch/{id}") }))).into_response())
}

pub async fn serve_media_range(st: &AppState, range: Option<String>, id: &str) -> AppResult<Response> {
    let path = st.media.join(format!("{id}.webm"));
    let info = tokio::fs::metadata(&path).await.map_err(|_| AppError::not_found("Not found"))?;
    let total = info.len();
    let mut status = StatusCode::OK;
    let mut start: u64 = 0;
    let mut end: u64 = total.saturating_sub(1);

    if let Some(range) = range {
        if let Some(spec) = range.strip_prefix("bytes=") {
            if !spec.contains(',') {
                let mut parts = spec.splitn(2, '-');
                let a = parts.next().unwrap_or("").trim();
                let b = parts.next().unwrap_or("").trim();
                if !a.is_empty() || !b.is_empty() {
                    if let Ok(first) = a.parse::<u64>() {
                        start = first;
                        if let Ok(last) = b.parse::<u64>() {
                            end = end.min(last);
                        }
                    } else if let Ok(suffix) = b.parse::<u64>() {
                        start = total.saturating_sub(suffix);
                    }
                    if start > end || start >= total {
                        let mut resp = Response::new(Body::empty());
                        *resp.status_mut() = StatusCode::RANGE_NOT_SATISFIABLE;
                        resp.headers_mut().insert(header::ACCEPT_RANGES, "bytes".parse().unwrap());
                        resp.headers_mut().insert(header::CONTENT_RANGE, format!("bytes */{total}").parse().unwrap());
                        return Ok(resp);
                    }
                    status = StatusCode::PARTIAL_CONTENT;
                }
            }
        }
    }
    let len = if total == 0 { 0 } else { end - start + 1 };
    let mut file = tokio::fs::File::open(&path).await?;
    file.seek(std::io::SeekFrom::Start(start)).await?;
    let stream = ReaderStream::with_capacity(file.take(len), 64 * 1024);
    let mut resp = Response::new(Body::from_stream(stream));
    *resp.status_mut() = status;
    let headers = resp.headers_mut();
    headers.insert(header::ACCEPT_RANGES, "bytes".parse().unwrap());
    headers.insert(header::CONTENT_TYPE, "video/webm".parse().unwrap());
    headers.insert("x-content-type-options", "nosniff".parse().unwrap());
    headers.insert(header::CONTENT_LENGTH, len.to_string().parse().unwrap());
    if status == StatusCode::PARTIAL_CONTENT {
        headers.insert(header::CONTENT_RANGE, format!("bytes {start}-{end}/{total}").parse().unwrap());
    }
    Ok(resp)
}

/// Builds a derived file once: concurrent callers share one ffmpeg, readers only see a finished file.
pub async fn build_once(st: &AppState, out: &Path, format: &str, args: Vec<String>, failure: &str) -> AppResult<()> {
    if out.exists() {
        return Ok(());
    }
    let lock = {
        let mut map = st.building.lock().unwrap();
        map.entry(out.to_path_buf()).or_insert_with(|| Arc::new(tokio::sync::Mutex::new(()))).clone()
    };
    let _guard = lock.lock().await;
    if out.exists() {
        return Ok(());
    }
    let mut partial_os = out.as_os_str().to_os_string();
    partial_os.push(".part");
    let partial = PathBuf::from(partial_os);
    let mut full_args: Vec<String> = vec!["-y".into()];
    full_args.extend(args);
    full_args.push("-f".into());
    full_args.push(format.into());
    full_args.push(partial.to_string_lossy().to_string());
    let done = run(&st.ffmpeg, &full_args, None).await;
    let info = match done {
        Some(_) => tokio::fs::metadata(&partial).await.ok(),
        None => None,
    };
    match info {
        Some(meta) if meta.len() > 0 => {
            tokio::fs::rename(&partial, out).await?;
            Ok(())
        }
        _ => {
            let _ = tokio::fs::remove_file(&partial).await;
            Err(AppError::new(StatusCode::INTERNAL_SERVER_ERROR, failure))
        }
    }
}

pub async fn serve_mp4(st: &AppState, id: &str) -> AppResult<Response> {
    let src = st.media.join(format!("{id}.webm"));
    let out = st.media.join(format!("{id}.mp4"));
    if !src.exists() {
        return Err(AppError::not_found("Not found"));
    }
    let args: Vec<String> = vec![
        "-i".into(), src.to_string_lossy().to_string(),
        // Canvas capture is RGB (gbrp) full range; YouTube wants 4:2:0, 8-bit, BT.709 limited range.
        "-vf".into(), "format=yuv420p".into(),
        "-c:v".into(), "libx264".into(), "-preset".into(), "fast".into(), "-crf".into(), "19".into(),
        "-profile:v".into(), "high".into(), "-level".into(), "4.2".into(),
        "-color_primaries".into(), "bt709".into(), "-color_trc".into(), "bt709".into(),
        "-colorspace".into(), "bt709".into(), "-color_range".into(), "tv".into(),
        "-c:a".into(), "aac".into(), "-b:a".into(), "192k".into(), "-ar".into(), "48000".into(),
        "-movflags".into(), "+faststart".into(),
    ];
    build_once(st, &out, "mp4", args, "Transcode failed").await?;
    let info = tokio::fs::metadata(&out).await?;
    let file = tokio::fs::File::open(&out).await?;
    let mut resp = Response::new(Body::from_stream(ReaderStream::new(file)));
    let headers = resp.headers_mut();
    headers.insert(header::CONTENT_TYPE, "video/mp4".parse().unwrap());
    headers.insert(header::CONTENT_LENGTH, info.len().to_string().parse().unwrap());
    headers.insert(header::CONTENT_DISPOSITION, format!("attachment; filename=\"kinemara-{id}.mp4\"").parse().unwrap());
    Ok(resp)
}

pub async fn serve_thumbnail(st: &AppState, id: &str) -> AppResult<Response> {
    let src = st.media.join(format!("{id}.webm"));
    let out = st.media.join(format!("{id}.jpg"));
    if !src.exists() {
        return Err(AppError::not_found("Not found"));
    }
    let rec = st.get_recording(id)?;
    let seek = (rec.duration_ms as f64 / 2000.0).min(1.0).max(0.0);
    let args: Vec<String> = vec![
        "-ss".into(), format!("{seek}"),
        "-i".into(), src.to_string_lossy().to_string(),
        "-frames:v".into(), "1".into(),
        "-vf".into(), "scale=640:-2".into(),
    ];
    build_once(st, &out, "mjpeg", args, "Thumbnail failed").await?;
    let info = tokio::fs::metadata(&out).await?;
    let file = tokio::fs::File::open(&out).await?;
    let mut resp = Response::new(Body::from_stream(ReaderStream::new(file)));
    let headers = resp.headers_mut();
    headers.insert(header::CONTENT_TYPE, "image/jpeg".parse().unwrap());
    headers.insert(header::CONTENT_LENGTH, info.len().to_string().parse().unwrap());
    headers.insert("x-content-type-options", "nosniff".parse().unwrap());
    Ok(resp)
}

pub async fn serve_youtube_thumbnail(st: &AppState, id: &str, params: &HashMap<String, String>) -> AppResult<Response> {
    let src = st.media.join(format!("{id}.webm"));
    if !src.exists() {
        return Err(AppError::not_found("Not found"));
    }
    let rec = st.get_recording(id)?;
    // JS Number(params.get('t')): a missing/blank value is 0, unparsable falls back near the start.
    let requested = match params.get("t") {
        None => 0.0,
        Some(raw) => crate::util::js_number(raw),
    };
    let seek = if requested.is_finite() {
        requested.clamp(0.0, rec.duration_ms as f64 / 1000.0)
    } else {
        (rec.duration_ms as f64 / 2000.0).min(1.0)
    };
    let aspect = params.get("aspect").map(String::as_str).unwrap_or("16:9");
    let (w, h) = ASPECTS
        .iter()
        .find(|(name, _, _)| *name == aspect)
        .map(|(_, w, h)| (*w, *h))
        .unwrap_or((1920, 1080));
    let key = Uuid::new_v4().to_string();
    let out = st.tmp.join(format!("thumb-{key}.jpg"));
    let size = (h as f64 * if aspect == "9:16" { 0.055 } else { 0.12 }).round() as u32;
    let text: String = params
        .get("text")
        .map(|s| s.trim().chars().take(80).collect())
        .unwrap_or_default();
    let lines = if text.is_empty() {
        Vec::new()
    } else {
        wrap(&text, (w as f64 * 0.9 / (size as f64 * 0.68)).floor().max(1.0) as usize)
    };
    let line_files: Vec<String> = (0..lines.len()).map(|i| format!("thumb-{key}-{i}.txt")).collect();
    let mut headline = String::new();
    for (i, file) in line_files.iter().enumerate() {
        let offset = ((lines.len() - i) as f64 * size as f64 * 1.2).round() as i64;
        headline.push_str(&format!(
            ",drawtext=fontfile=../fonts/DejaVuSans-Bold.ttf:textfile={file}:expansion=none:fontsize={size}:fontcolor=white:borderw={}:bordercolor=black:y_align=font:x=(w-text_w)/2:y=h*0.94-{offset}",
            (size / 8).max(1)
        ));
    }
    for (i, line) in lines.iter().enumerate() {
        if let Err(err) = tokio::fs::write(st.tmp.join(&line_files[i]), line).await {
            cleanup_thumb_files(st, &out, &line_files).await;
            return Err(err.into());
        }
    }
    let args: Vec<String> = vec![
        "-y".into(),
        "-ss".into(), format!("{seek}"),
        "-i".into(), src.to_string_lossy().to_string(),
        "-frames:v".into(), "1".into(),
        "-vf".into(), format!(
            "scale={w}:{h}:force_original_aspect_ratio=decrease,pad={w}:{h}:(ow-iw)/2:(oh-ih)/2:color=0x0b0b0c{headline}"
        ),
        "-q:v".into(), "2".into(),
        "-f".into(), "mjpeg".into(),
        out.to_string_lossy().to_string(),
    ];
    let done = run(&st.ffmpeg, &args, Some(&st.tmp)).await;
    if done.is_none() {
        cleanup_thumb_files(st, &out, &line_files).await;
        return Err(AppError::new(StatusCode::INTERNAL_SERVER_ERROR, "Thumbnail failed"));
    }
    let body = match tokio::fs::read(&out).await {
        Ok(b) => b,
        Err(err) => {
            cleanup_thumb_files(st, &out, &line_files).await;
            return Err(err.into());
        }
    };
    cleanup_thumb_files(st, &out, &line_files).await;
    let name = sanitize_filename(&clean_title(&rec.title), "thumbnail");
    let suffix = if aspect == "9:16" { "-shorts" } else { "" };
    let mut resp = Response::new(Body::from(body));
    let headers = resp.headers_mut();
    headers.insert(header::CONTENT_TYPE, "image/jpeg".parse().unwrap());
    headers.insert(
        header::CONTENT_DISPOSITION,
        format!("attachment; filename=\"{name}{suffix}.jpg\"").parse().unwrap(),
    );
    headers.insert("x-content-type-options", "nosniff".parse().unwrap());
    Ok(resp)
}

async fn cleanup_thumb_files(st: &AppState, out: &Path, line_files: &[String]) {
    let _ = tokio::fs::remove_file(out).await;
    for file in line_files {
        let _ = tokio::fs::remove_file(st.tmp.join(file)).await;
    }
}

pub async fn save_watermark(State(st): State<AppState>, req: Request) -> AppResult<Response> {
    if let Some(length) = req
        .headers()
        .get("content-length")
        .and_then(|v| v.to_str().ok())
        .and_then(|v| v.trim().parse::<u64>().ok())
    {
        if length > MAX_WATERMARK as u64 {
            return Err(AppError::new(StatusCode::PAYLOAD_TOO_LARGE, "Watermark exceeds 5 MB"));
        }
    }
    let body = axum::body::to_bytes(req.into_body(), MAX_WATERMARK + 1)
        .await
        .map_err(|_| AppError::new(StatusCode::PAYLOAD_TOO_LARGE, "Watermark exceeds 5 MB"))?;
    if body.len() > MAX_WATERMARK {
        return Err(AppError::new(StatusCode::PAYLOAD_TOO_LARGE, "Watermark exceeds 5 MB"));
    }
    if body.len() < PNG_MAGIC.len() || body[..PNG_MAGIC.len()] != PNG_MAGIC {
        return Err(AppError::bad("Watermark must be a PNG"));
    }
    let mut partial_os = st.watermark.as_os_str().to_os_string();
    partial_os.push(".part");
    let partial = PathBuf::from(partial_os);
    tokio::fs::write(&partial, &body).await?;
    tokio::fs::rename(&partial, &st.watermark).await?;
    Ok(Json(json!({ "ok": true })).into_response())
}

pub async fn serve_watermark(State(st): State<AppState>) -> AppResult<Response> {
    let body = tokio::fs::read(&st.watermark).await.map_err(|_| AppError::not_found("No watermark"))?;
    let mut resp = Response::new(Body::from(body));
    resp.headers_mut().insert(header::CONTENT_TYPE, "image/png".parse().unwrap());
    resp.headers_mut().insert("x-content-type-options", "nosniff".parse().unwrap());
    Ok(resp)
}

pub async fn delete_watermark(State(st): State<AppState>) -> AppResult<Response> {
    let _ = tokio::fs::remove_file(&st.watermark).await;
    Ok(Json(json!({ "ok": true })).into_response())
}

fn audio_type(body: &[u8], filename: &str) -> AppResult<String> {
    let tag = |a: usize, b: usize| -> String {
        if body.len() >= b {
            body[a..b].iter().map(|c| *c as char).collect()
        } else {
            String::new()
        }
    };
    if tag(0, 3) == "ID3" || (body.len() >= 2 && body[0] == 0xff && (body[1] & 0xe0) == 0xe0) {
        return Ok("mp3".into());
    }
    if tag(0, 4) == "OggS" {
        return Ok("ogg".into());
    }
    if tag(0, 4) == "RIFF" && tag(8, 12) == "WAVE" {
        return Ok("wav".into());
    }
    if tag(4, 8) == "ftyp" {
        return Ok("m4a".into());
    }
    let ext = Path::new(filename).extension().and_then(|e| e.to_str()).unwrap_or("").to_lowercase();
    if audio_mime(&ext).is_some() {
        Ok(ext)
    } else {
        Err(AppError::bad("Music must be mp3, m4a, wav or ogg"))
    }
}

pub async fn save_music(State(st): State<AppState>, req: Request) -> AppResult<Response> {
    let filename = req
        .headers()
        .get("x-filename")
        .map(|v| percent_decode(&String::from_utf8_lossy(v.as_bytes())))
        .unwrap_or_default();
    if let Some(length) = req
        .headers()
        .get("content-length")
        .and_then(|v| v.to_str().ok())
        .and_then(|v| v.trim().parse::<u64>().ok())
    {
        if length > MAX_MUSIC as u64 {
            return Err(AppError::new(StatusCode::PAYLOAD_TOO_LARGE, "Music exceeds 20 MB"));
        }
    }
    let body = axum::body::to_bytes(req.into_body(), MAX_MUSIC + 1)
        .await
        .map_err(|_| AppError::new(StatusCode::PAYLOAD_TOO_LARGE, "Music exceeds 20 MB"))?;
    if body.len() > MAX_MUSIC {
        return Err(AppError::new(StatusCode::PAYLOAD_TOO_LARGE, "Music exceeds 20 MB"));
    }
    if body.is_empty() {
        return Err(AppError::bad("Empty upload"));
    }
    let filename = filename.trim().chars().take(200).collect::<String>();
    let ext = audio_type(&body, &filename)?;
    let id = Uuid::new_v4().to_string();
    let name = if filename.is_empty() { "Untitled track".to_string() } else { filename };
    tokio::fs::write(st.music.join(format!("{id}.{ext}")), &body).await?;
    st.music_insert(&MusicRow { id: id.clone(), name: name.clone(), ext, size: body.len() as i64 })?;
    Ok((StatusCode::CREATED, Json(json!({ "id": id, "name": name }))).into_response())
}

pub async fn list_music(State(st): State<AppState>) -> AppResult<Response> {
    let rows = st.music_list()?;
    let value: Vec<_> = rows
        .iter()
        .map(|r| json!({ "id": r.id, "name": r.name, "size": r.size }))
        .collect();
    Ok(Json(value).into_response())
}

pub async fn serve_music(State(st): State<AppState>, AxPath(id): AxPath<String>) -> AppResult<Response> {
    let row = st.music_get(&id)?;
    let (mime, _) = audio_mime(&row.ext).ok_or_else(|| AppError::not_found("Track not found"))?;
    let file = tokio::fs::File::open(st.music.join(format!("{id}.{}", row.ext)))
        .await
        .map_err(|_| AppError::not_found("Track not found"))?;
    let mut resp = Response::new(Body::from_stream(ReaderStream::new(file)));
    let headers = resp.headers_mut();
    headers.insert(header::CONTENT_TYPE, mime.parse().unwrap());
    headers.insert(header::CONTENT_LENGTH, row.size.to_string().parse().unwrap());
    headers.insert("x-content-type-options", "nosniff".parse().unwrap());
    Ok(resp)
}

pub async fn delete_music(State(st): State<AppState>, AxPath(id): AxPath<String>) -> AppResult<Response> {
    let row = st.music_get(&id)?;
    st.music_remove(&id)?;
    let _ = tokio::fs::remove_file(st.music.join(format!("{id}.{}", row.ext))).await;
    Ok(Json(json!({ "ok": true })).into_response())
}

pub async fn waveform(st: &AppState, id: &str) -> Option<String> {
    if let Some(cached) = st.waveforms.lock().unwrap().get(id).cloned() {
        return cached;
    }
    let src = st.media.join(format!("{id}.webm"));
    let result = if !src.exists() || !ffprobe_has_audio(st, &src).await {
        None
    } else {
        let out = st.tmp.join(format!("{id}-{}.png", Uuid::new_v4()));
        let args: Vec<String> = vec![
            "-y".into(),
            "-i".into(), src.to_string_lossy().to_string(),
            "-filter_complex".into(), "showwavespic=s=1600x120:colors=#6b6b74".into(),
            "-frames:v".into(), "1".into(),
            "-c:v".into(), "png".into(),
            "-f".into(), "image2".into(),
            "-update".into(), "1".into(),
            out.to_string_lossy().to_string(),
        ];
        let done = run(&st.ffmpeg, &args, None).await;
        let body = if done.is_some() { tokio::fs::read(&out).await.ok() } else { None };
        let _ = tokio::fs::remove_file(&out).await;
        match body {
            Some(bytes) if bytes.len() >= PNG_MAGIC.len() && bytes[..PNG_MAGIC.len()] == PNG_MAGIC => {
                Some(format!("data:image/png;base64,{}", base64::engine::general_purpose::STANDARD.encode(bytes)))
            }
            _ => None,
        }
    };
    st.waveforms.lock().unwrap().insert(id.to_string(), result.clone());
    result
}

pub async fn get_recording_json(st: &AppState, id: &str) -> AppResult<Response> {
    let rec: Recording = st.get_recording(id)?;
    let source_title = match &rec.source_id {
        Some(source_id) => st.get_recording(source_id).ok().map(|r| r.title),
        None => None,
    };
    let comments = st.comments(id)?;
    let wave = waveform(st, id).await;
    let mut value = serde_json::to_value(&rec).unwrap();
    if let serde_json::Value::Object(map) = &mut value {
        map.insert("source_title".into(), json!(source_title));
        map.insert("comments".into(), json!(comments));
        map.insert("waveform".into(), json!(wave));
    }
    Ok(Json(value).into_response())
}

pub async fn import_mp4(st: &AppState, path: &Path, title: &str) -> AppResult<Recording> {
    let duration = probe_upload(st, path).await?;
    let id = Uuid::new_v4().to_string();
    let file = st.media.join(format!("{id}.webm"));
    let temp = tempfile::Builder::new().suffix(".webm").tempfile_in(&st.media)?;
    let args = ["-y", "-i", &path.to_string_lossy(), "-c:v", "libvpx-vp9", "-deadline",
        "realtime", "-cpu-used", "6", "-row-mt", "1", "-crf", "28", "-b:v", "0",
        "-c:a", "libopus", &temp.path().to_string_lossy()].map(String::from);
    run(&st.ffmpeg, &args, None).await.ok_or_else(|| AppError::bad("Could not import video"))?;
    let size = temp.as_file().metadata()?.len() as i64;
    temp.persist(&file).map_err(|e| e.error)?;
    if let Err(err) = st.insert_recording(&id, &clean_title(title), now_ms(), duration, size,
        "video/webm", None, None, None) {
        let _ = tokio::fs::remove_file(file).await;
        return Err(err);
    }
    st.get_recording(&id)
}
