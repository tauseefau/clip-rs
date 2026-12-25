use std::collections::HashMap;
use std::io::Write as _;
use std::path::PathBuf;
use std::pin::Pin;
use std::sync::{Arc, Mutex};
use std::task::{Context, Poll};

use axum::body::{Body, Bytes};
use axum::extract::{Path as AxPath, Query, Request, State};
use axum::http::{header, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::Json;
use futures_util::{Stream, StreamExt};
use serde_json::{json, Value};
use tokio_util::io::ReaderStream;
use tokio_util::sync::CancellationToken;
use uuid::Uuid;

use crate::media::audio_mime;
use crate::state::{
    aspect_dims, clean_title, is_color, now_ms, AppError, AppResult, AppState, Recording, MAX_RENDER_SECONDS,
};
use crate::util::{ffprobe_duration, js_number, read_json, run, run_progress, run_stderr, sanitize_filename, to_srt, wrap};

const LOUDNORM: &str = "acompressor=threshold=-20dB:ratio=3:attack=5:release=120,loudnorm=I=-14:TP=-1.5:LRA=11";

pub struct JobState {
    pub state: String,
    pub step: String,
    pub progress: f64,
    pub error: Option<String>,
    pub id: Option<String>,
    pub url: Option<String>,
}

pub struct RenderJob {
    pub state: Mutex<JobState>,
    pub cancel: CancellationToken,
}

impl RenderJob {
    pub fn snapshot(&self) -> Value {
        let s = self.state.lock().unwrap();
        let mut map = serde_json::Map::new();
        map.insert("state".into(), json!(s.state));
        map.insert("step".into(), json!(s.step));
        map.insert("progress".into(), json!(s.progress));
        if let Some(err) = &s.error {
            map.insert("error".into(), json!(err));
        }
        if let Some(id) = &s.id {
            map.insert("id".into(), json!(id));
        }
        if let Some(url) = &s.url {
            map.insert("url".into(), json!(url));
        }
        Value::Object(map)
    }
}

#[derive(Clone, Debug)]
struct Overlay {
    text: String,
    x: f64,
    y: f64,
    size: f64,
    color: String,
    font: String,
    bold: bool,
    start: Option<f64>,
    end: Option<f64>,
}

#[derive(Clone, Debug)]
struct Caption {
    start: f64,
    end: f64,
    text: String,
}

#[derive(Clone, Debug)]
struct Zoom {
    start: f64,
    end: f64,
    level: f64,
    x: f64,
    y: f64,
}

#[derive(Clone, Debug)]
struct CaptionStyle {
    size: String,
    position: String,
    look: String,
}

#[derive(Clone, Debug)]
struct Watermark {
    corner: String,
    size: f64,
    opacity: f64,
    margin: f64,
}

/// Built-in sound effects (public/sfx/<id>.mp3, made by scripts/make-sfx.sh).
pub const SFX: [&str; 12] = [
    "whoosh", "swoosh", "pop", "click", "ding", "chime", "notify", "riser", "thud", "typing", "shutter", "swell",
];

#[derive(Clone, Debug)]
struct Sfx {
    id: String,
    at: f64,
    volume: f64,
}

#[derive(Clone, Debug)]
struct Revoice {
    start: f64,
    end: f64,
    text: String,
}

#[derive(Clone, Debug)]
struct MusicSel {
    id: String,
    volume: f64,
}

pub struct ValidatedEdit {
    start: f64,
    end: f64,
    cuts: Vec<(f64, f64)>,
    kept: f64,
    background: String,
    overlays: Vec<Overlay>,
    captions: Vec<Caption>,
    zooms: Vec<Zoom>,
    caption_style: CaptionStyle,
    aspect: String,
    fit: String,
    speed: f64,
    normalize: bool,
    denoise: bool,
    duck: bool,
    watermark: Option<Watermark>,
    music: Option<MusicSel>,
    track: Option<crate::state::MusicRow>,
    sfx: Vec<Sfx>,
    revoice: Vec<Revoice>,
    edit_json: String,
}

fn finite(value: Option<&Value>, name: &str) -> AppResult<f64> {
    value
        .and_then(Value::as_f64)
        .filter(|v| v.is_finite())
        .ok_or_else(|| AppError::bad(format!("{name} must be a number")))
}

fn in_range(value: f64, min: f64, max: f64) -> bool {
    value.is_finite() && value >= min && value <= max
}

fn bool_field(obj: &Value, key: &str, default: bool) -> AppResult<bool> {
    match obj.get(key) {
        None => Ok(default),
        Some(Value::Bool(b)) => Ok(*b),
        Some(_) => {
            let mut chars = key.chars();
            let label: String = chars
                .next()
                .map(|c| c.to_ascii_uppercase())
                .into_iter()
                .chain(chars)
                .collect();
            Err(AppError::bad(format!("{label} must be true or false")))
        }
    }
}

fn str_field<'a>(obj: &'a Value, key: &str, default: &'a str) -> AppResult<&'a str> {
    match obj.get(key) {
        None => Ok(default),
        Some(Value::String(s)) => Ok(s.as_str()),
        Some(_) => Err(AppError::bad(format!("{key} must be a string"))),
    }
}

fn normalise_cuts(raw: Option<&Value>, length: f64) -> AppResult<Vec<(f64, f64)>> {
    let cuts = match raw {
        None | Some(Value::Null) => return Ok(vec![(0.0, length)]),
        Some(Value::Array(items)) => items,
        Some(_) => return Err(AppError::bad("Cuts must be an array")),
    };
    if cuts.len() > 200 {
        return Err(AppError::bad("At most 200 cuts"));
    }
    if cuts.is_empty() {
        return Err(AppError::bad("Cuts must keep at least part of the clip"));
    }
    let mut previous = 0.0_f64;
    let mut out = Vec::with_capacity(cuts.len());
    for range in cuts {
        let pair = range.as_array().filter(|a| a.len() == 2);
        let (a, b) = match pair {
            Some(a) => (a[0].as_f64(), a[1].as_f64()),
            None => (None, None),
        };
        let (a, b) = match (a, b) {
            (Some(a), Some(b)) if a.is_finite() && b.is_finite() => (a, b),
            _ => return Err(AppError::bad("Each cut must be a [start, end] pair of numbers")),
        };
        if b <= a {
            return Err(AppError::bad("Each cut must end after it starts"));
        }
        if b - a < 0.1 - 1e-6 {
            return Err(AppError::bad("Each cut must be at least 0.1 seconds long"));
        }
        if a < 0.0 || b > length + 1e-6 {
            return Err(AppError::bad("Cuts must lie inside the trimmed clip"));
        }
        if a < previous - 1e-6 {
            return Err(AppError::bad("Cuts must be in ascending order and must not overlap"));
        }
        previous = b;
        out.push((a, b.min(length)));
    }
    Ok(out)
}

pub fn check_edit(st: &AppState, payload: &Value) -> AppResult<Value> {
    let validated = validate_edit(st, payload)?;
    serde_json::from_str(&validated.edit_json).map_err(|_| AppError::bad("Invalid normalized edit"))
}

fn validate_edit(st: &AppState, payload: &Value) -> AppResult<ValidatedEdit> {
    if !payload.is_object() {
        return Err(AppError::bad("Edit must be a JSON object"));
    }
    let start = payload
        .get("trim")
        .and_then(|trim| trim.get("start"))
        .and_then(Value::as_f64)
        .unwrap_or(f64::NAN);
    let end = payload
        .get("trim")
        .and_then(|trim| trim.get("end"))
        .and_then(Value::as_f64)
        .unwrap_or(f64::NAN);
    if !start.is_finite() || !end.is_finite() || start < 0.0 {
        return Err(AppError::bad("Trim start and end must be numbers"));
    }
    if end <= start {
        return Err(AppError::bad("Trim end must be after start"));
    }
    if end - start > MAX_RENDER_SECONDS {
        return Err(AppError::bad(format!("Trimmed length cannot exceed {} seconds", MAX_RENDER_SECONDS)));
    }
    let cuts = normalise_cuts(payload.get("cuts"), end - start)?;
    let kept: f64 = cuts.iter().map(|(a, b)| b - a).sum();

    let background = str_field(payload, "background", "#0b0b0c")?;
    if !is_color(background) {
        return Err(AppError::bad("Background must be a #rrggbb colour"));
    }
    let background = background.to_string();

    let empty = Vec::new();
    let overlays_arr = match payload.get("overlays") {
        None => &empty,
        Some(Value::Array(a)) => a,
        Some(_) => return Err(AppError::bad("Overlays must be an array")),
    };
    if overlays_arr.len() > 20 {
        return Err(AppError::bad("At most 20 overlays"));
    }
    let mut overlays = Vec::with_capacity(overlays_arr.len());
    for overlay in overlays_arr {
        if !overlay.is_object() {
            return Err(AppError::bad("Each overlay must be an object"));
        }
        let from_val = overlay.get("start").filter(|v| !v.is_null());
        let to_val = overlay.get("end").filter(|v| !v.is_null());
        if from_val.is_some() != to_val.is_some() {
            return Err(AppError::bad("Overlay start and end must be set together"));
        }
        let (from, to) = match (from_val, to_val) {
            (Some(f), Some(t)) => {
                let f = f.as_f64().filter(|v| v.is_finite());
                let t = t.as_f64().filter(|v| v.is_finite());
                match (f, t) {
                    (Some(f), Some(t)) if f >= 0.0 && t > f => (Some(f), Some(t)),
                    _ => return Err(AppError::bad("Overlay start and end must be numbers, with end after start")),
                }
            }
            _ => (None, None),
        };
        let text = match overlay.get("text").and_then(Value::as_str) {
            Some(t) if !t.trim().is_empty() && t.chars().count() <= 200 => t.to_string(),
            _ => return Err(AppError::bad("Overlay text must be 1-200 characters")),
        };
        let x = finite(overlay.get("x"), "Overlay x")?;
        let y = finite(overlay.get("y"), "Overlay y")?;
        if !in_range(x, 0.0, 1.0) || !in_range(y, 0.0, 1.0) {
            return Err(AppError::bad("Overlay x and y must be between 0 and 1"));
        }
        let size = finite(overlay.get("size"), "Overlay size")?;
        if !in_range(size, 8.0, 200.0) {
            return Err(AppError::bad("Overlay size must be between 8 and 200"));
        }
        let color = overlay.get("color").and_then(Value::as_str).unwrap_or("");
        if !is_color(color) {
            return Err(AppError::bad("Overlay colour must be a #rrggbb colour"));
        }
        let font = overlay.get("font").and_then(Value::as_str).unwrap_or("");
        if !["sans", "sans-bold", "serif"].contains(&font) {
            return Err(AppError::bad("Overlay font must be sans, sans-bold or serif"));
        }
        let bold = overlay.get("bold").and_then(Value::as_bool).unwrap_or(false);
        overlays.push(Overlay {
            text,
            x,
            y,
            size,
            color: color.to_string(),
            font: font.to_string(),
            bold,
            start: from,
            end: to,
        });
    }

    let aspect = match payload.get("aspect") {
        None => "16:9",
        Some(Value::String(s)) => s.as_str(),
        Some(_) => return Err(AppError::bad("Aspect must be 16:9, 9:16 or 1:1")),
    };
    if aspect_dims(aspect).is_none() {
        return Err(AppError::bad("Aspect must be 16:9, 9:16 or 1:1"));
    }
    let aspect = aspect.to_string();
    let fit = match payload.get("fit") {
        None => "pad",
        Some(Value::String(s)) => s.as_str(),
        Some(_) => return Err(AppError::bad("Fit must be pad or crop")),
    };
    if !["pad", "crop"].contains(&fit) {
        return Err(AppError::bad("Fit must be pad or crop"));
    }
    let fit = fit.to_string();
    let normalize = bool_field(payload, "normalize", true)?;
    let denoise = bool_field(payload, "denoise", false)?;
    let duck = bool_field(payload, "duck", true)?;
    let speed = match payload.get("speed") {
        None | Some(Value::Null) => 1.0,
        Some(v) => v.as_f64().filter(|n| n.is_finite()).ok_or_else(|| AppError::bad("Speed must be between 0.5 and 2"))?,
    };
    if !in_range(speed, 0.5, 2.0) {
        return Err(AppError::bad("Speed must be between 0.5 and 2"));
    }

    let empty = Vec::new();
    let captions_arr = match payload.get("captions") {
        None => &empty,
        Some(Value::Array(a)) => a,
        Some(_) => return Err(AppError::bad("Captions must be an array")),
    };
    if captions_arr.len() > 100 {
        return Err(AppError::bad("At most 100 captions"));
    }
    let mut captions = Vec::with_capacity(captions_arr.len());
    for caption in captions_arr {
        if !caption.is_object() {
            return Err(AppError::bad("Each caption must be an object"));
        }
        let from = finite(caption.get("start"), "Caption start")?;
        let to = finite(caption.get("end"), "Caption end")?;
        if from < 0.0 || to <= from {
            return Err(AppError::bad("Caption start and end must be numbers, with end after start"));
        }
        if to > kept + 1e-6 {
            return Err(AppError::bad("Caption ends past the trimmed clip"));
        }
        let text = match caption.get("text").and_then(Value::as_str) {
            Some(t) if !t.trim().is_empty() && t.chars().count() <= 200 => t.to_string(),
            _ => return Err(AppError::bad("Caption text must be 1-200 characters")),
        };
        captions.push(Caption { start: from, end: to, text });
    }

    let zooms_arr = match payload.get("zooms") {
        None => &empty,
        Some(Value::Array(a)) => a,
        Some(_) => return Err(AppError::bad("Zooms must be an array")),
    };
    if zooms_arr.len() > 20 {
        return Err(AppError::bad("At most 20 zooms"));
    }
    let mut zooms = Vec::with_capacity(zooms_arr.len());
    for zoom in zooms_arr {
        if !zoom.is_object() {
            return Err(AppError::bad("Each zoom must be an object"));
        }
        let from = finite(zoom.get("start"), "Zoom start")?;
        let to = finite(zoom.get("end"), "Zoom end")?;
        if from < 0.0 || to <= from {
            return Err(AppError::bad("Zoom start and end must be numbers, with end after start"));
        }
        let level = finite(zoom.get("level"), "Zoom level")?;
        if !in_range(level, 1.1, 5.0) {
            return Err(AppError::bad("Zoom level must be between 1.1 and 5"));
        }
        let x = finite(zoom.get("x"), "Zoom x")?;
        let y = finite(zoom.get("y"), "Zoom y")?;
        if !in_range(x, 0.0, 1.0) || !in_range(y, 0.0, 1.0) {
            return Err(AppError::bad("Zoom x and y must be between 0 and 1"));
        }
        zooms.push(Zoom { start: from, end: to, level, x, y });
    }

    let mut style = CaptionStyle { size: "m".into(), position: "bottom".into(), look: "box".into() };
    if let Some(cs) = payload.get("captionStyle").filter(|v| v.is_object()) {
        if let Some(v) = cs.get("size") {
            style.size = v.as_str().ok_or_else(|| AppError::bad("Caption size must be s, m or l"))?.to_string();
        }
        if let Some(v) = cs.get("position") {
            style.position = v.as_str().ok_or_else(|| AppError::bad("Caption position must be bottom, middle or top"))?.to_string();
        }
        if let Some(v) = cs.get("look") {
            style.look = v.as_str().ok_or_else(|| AppError::bad("Caption look must be box, outline or highlight"))?.to_string();
        }
    }
    if !["s", "m", "l"].contains(&style.size.as_str()) {
        return Err(AppError::bad("Caption size must be s, m or l"));
    }
    if !["bottom", "middle", "top"].contains(&style.position.as_str()) {
        return Err(AppError::bad("Caption position must be bottom, middle or top"));
    }
    if !["box", "outline", "highlight"].contains(&style.look.as_str()) {
        return Err(AppError::bad("Caption look must be box, outline or highlight"));
    }

    let watermark = match payload.get("watermark").filter(|v| !v.is_null()) {
        None => None,
        Some(wm) => {
            let corner = wm.get("corner").and_then(Value::as_str).unwrap_or("");
            if !["tl", "tr", "bl", "br"].contains(&corner) {
                return Err(AppError::bad("Watermark corner must be tl, tr, bl or br"));
            }
            let size = finite(wm.get("size"), "Watermark size")?;
            if !in_range(size, 0.05, 0.3) {
                return Err(AppError::bad("Watermark size must be between 0.05 and 0.3"));
            }
            let opacity = finite(wm.get("opacity"), "Watermark opacity")?;
            if !in_range(opacity, 0.1, 1.0) {
                return Err(AppError::bad("Watermark opacity must be between 0.1 and 1"));
            }
            let margin = finite(wm.get("margin"), "Watermark margin")?;
            if !in_range(margin, 0.0, 0.1) {
                return Err(AppError::bad("Watermark margin must be between 0 and 0.1"));
            }
            if !st.watermark.exists() {
                return Err(AppError::bad("No watermark uploaded"));
            }
            Some(Watermark { corner: corner.to_string(), size, opacity, margin })
        }
    };

    let music = match payload.get("music").filter(|v| !v.is_null()) {
        None => None,
        Some(m) => {
            let id = match m.get("id").and_then(Value::as_str) {
                Some(s) => s.to_string(),
                None => return Err(AppError::bad("Music id must be a string")),
            };
            let volume = finite(m.get("volume"), "Music volume")?;
            if !in_range(volume, 0.0, 1.0) {
                return Err(AppError::bad("Music volume must be between 0 and 1"));
            }
            Some(MusicSel { id, volume })
        }
    };
    let track = match &music {
        Some(m) => Some(st.music_get(&m.id).map_err(|_| AppError::bad("Music track not found"))?),
        None => None,
    };

    let sfx_rows = match payload.get("sfx").filter(|v| !v.is_null()) {
        None => Vec::new(),
        Some(v) => v.as_array().cloned().ok_or_else(|| AppError::bad("Sound effects must be a list"))?,
    };
    if sfx_rows.len() > 50 {
        return Err(AppError::bad("At most 50 sound effects"));
    }
    let mut sfx = Vec::new();
    for row in &sfx_rows {
        let id = row.get("id").and_then(Value::as_str).unwrap_or_default();
        if !SFX.contains(&id) {
            return Err(AppError::bad(format!("Unknown sound effect: {id}")));
        }
        let at = finite(row.get("at"), "Sound effect time")?;
        if at < 0.0 {
            return Err(AppError::bad("Sound effect time must be 0 or more"));
        }
        if at > kept + 1e-6 {
            return Err(AppError::bad("A sound effect starts after the end of the video"));
        }
        let volume = match row.get("volume") {
            None | Some(Value::Null) => 1.0,
            v => finite(v, "Sound effect volume")?,
        };
        if !in_range(volume, 0.0, 2.0) {
            return Err(AppError::bad("Sound effect volume must be between 0 and 2"));
        }
        sfx.push(Sfx { id: id.to_string(), at, volume });
    }

    let rv_rows = match payload.get("revoice").filter(|v| !v.is_null()) {
        None => Vec::new(),
        Some(v) => v.as_array().cloned().ok_or_else(|| AppError::bad("Re-voice must be a list"))?,
    };
    if rv_rows.len() > 20 {
        return Err(AppError::bad("At most 20 re-voiced parts"));
    }
    let mut revoice: Vec<Revoice> = Vec::new();
    for row in &rv_rows {
        let a = finite(row.get("start"), "Re-voice start")?;
        let b = finite(row.get("end"), "Re-voice end")?;
        let text = row.get("text").and_then(Value::as_str).unwrap_or_default().trim().to_string();
        if b <= a {
            return Err(AppError::bad("Re-voice end must be after its start"));
        }
        if a < 0.0 || b > kept + 1e-6 {
            return Err(AppError::bad("Re-voice must lie inside the video"));
        }
        if text.is_empty() || text.chars().count() > 1000 {
            return Err(AppError::bad("Re-voice text must be 1 to 1000 characters"));
        }
        revoice.push(Revoice { start: a, end: b, text });
    }
    revoice.sort_by(|x, y| x.start.total_cmp(&y.start));
    if revoice.windows(2).any(|w| w[1].start < w[0].end) {
        return Err(AppError::bad("Re-voice parts must not overlap"));
    }

    let edit_json = serde_json::to_string(&json!({
        "trim": { "start": start, "end": end },
        "cuts": cuts.iter().map(|(a, b)| json!([a, b])).collect::<Vec<_>>(),
        "background": background,
        "overlays": overlays.iter().map(|o| json!({
            "text": o.text, "x": o.x, "y": o.y, "size": o.size, "color": o.color,
            "font": o.font, "bold": o.bold, "start": o.start, "end": o.end,
        })).collect::<Vec<_>>(),
        "zooms": zooms.iter().map(|z| json!({
            "start": z.start, "end": z.end, "level": z.level, "x": z.x, "y": z.y,
        })).collect::<Vec<_>>(),
        "captionStyle": { "size": style.size, "position": style.position, "look": style.look },
        "captions": captions.iter().map(|c| json!({ "start": c.start, "end": c.end, "text": c.text })).collect::<Vec<_>>(),
        "aspect": aspect,
        "fit": fit,
        "speed": speed,
        "normalize": normalize,
        "denoise": denoise,
        "duck": duck,
        "watermark": watermark.as_ref().map(|w| json!({
            "corner": w.corner, "size": w.size, "opacity": w.opacity, "margin": w.margin,
        })),
        "music": music.as_ref().map(|m| json!({ "id": m.id, "volume": m.volume })),
        "sfx": sfx.iter().map(|x| json!({ "id": x.id, "at": x.at, "volume": x.volume })).collect::<Vec<_>>(),
        "revoice": revoice.iter().map(|r| json!({ "start": r.start, "end": r.end, "text": r.text })).collect::<Vec<_>>(),
    }))
    .unwrap_or_default();

    Ok(ValidatedEdit {
        start,
        end,
        cuts,
        kept,
        background,
        overlays,
        captions,
        zooms,
        caption_style: style,
        aspect,
        fit,
        speed,
        normalize,
        denoise,
        duck,
        watermark,
        music,
        track,
        sfx,
        revoice,
        edit_json,
    })
}

/// Filter for re-voiced speech input `index` (`secs` long) filling start..end of the kept timeline: sped up to
/// at most 1.25x to fit (never slowed), cut at the end of its slot, placed at its start, padded to the output.
fn revoice_filter(i: usize, index: usize, secs: f64, start: f64, end: f64, speed: f64, output_seconds: f64) -> String {
    let slot = (end - start) / speed;
    let tempo = (secs / slot).clamp(1.0, 1.25);
    let ms = (start / speed * 1000.0).round();
    let fade = ((slot - 0.05).max(0.0) * 1000.0).round() / 1000.0;
    format!("[{index}:a:0]atempo={tempo},atrim=duration={slot},afade=t=out:st={fade}:d=0.05,adelay={ms}:all=1,apad,atrim=duration={output_seconds}[rv{i}]")
}

/// Speech for one re-voiced part, cached in <data>/revoice by text, voice and model.
async fn revoice_file(st: &AppState, text: &str) -> AppResult<std::path::PathBuf> {
    let path = st.data.join("revoice").join(format!("{}.mp3", crate::ai::speech_cache_key(st, text)));
    if !path.is_file() {
        let audio = crate::ai::speech(st, text, None).await?;
        tokio::fs::create_dir_all(path.parent().unwrap()).await?;
        let part = path.with_extension("part"); // a killed write never leaves a short file in the cache
        tokio::fs::write(&part, audio).await?;
        tokio::fs::rename(&part, &path).await?;
    }
    Ok(path)
}

/// The built-in effect as a file ffmpeg can read: copied out of the app once, into <data>/sfx.
async fn sfx_file(st: &AppState, id: &str) -> AppResult<std::path::PathBuf> {
    let path = st.data.join("sfx").join(format!("{id}.mp3"));
    if !path.is_file() {
        let bytes = crate::PublicAssets::get(&format!("sfx/{id}.mp3"))
            .ok_or_else(|| AppError::bad(format!("Unknown sound effect: {id}")))?;
        tokio::fs::create_dir_all(path.parent().unwrap()).await?;
        let part = path.with_extension("part");
        tokio::fs::write(&part, bytes.data.as_ref()).await?;
        tokio::fs::rename(&part, &path).await?;
    }
    Ok(path)
}

fn drawtext(overlay: &Overlay, textfile: &str, scale: f64) -> String {
    let family = if overlay.font == "serif" { "DejaVuSerif" } else { "DejaVuSans" };
    let bold = overlay.bold || overlay.font == "sans-bold";
    let fontfile = format!("{family}{}.ttf", if bold { "-Bold" } else { "" });
    let enabled = match overlay.start {
        Some(from) => format!(":enable='between(t,{}, {})'", from, overlay.end.unwrap_or(from)),
        None => String::new(),
    };
    let enabled = enabled.replace(", ", ",");
    format!(
        "drawtext=fontfile=../fonts/{fontfile}:textfile={textfile}:expansion=none:fontsize={}:fontcolor={}:x=(w-text_w)*{}:y=(h-text_h)*{}:box=1:boxcolor=black@0.35:boxborderw={}{enabled}",
        (overlay.size * scale).round() as i64,
        overlay.color,
        overlay.x,
        overlay.y,
        (12.0 * scale).round() as i64,
    )
}

const CAPTION_SIZE: [(&str, f64); 3] = [("s", 0.035), ("m", 0.045), ("l", 0.06)];

fn caption_size(size: &str) -> f64 {
    CAPTION_SIZE.iter().find(|(k, _)| *k == size).map(|(_, v)| *v).unwrap_or(0.045)
}

fn caption_filters(caption: &Caption, line_files: &[String], size: i64, style: &CaptionStyle) -> Vec<String> {
    let line_height = (size as f64 * 1.35).round() as i64;
    let block = line_files.len() as i64 * line_height;
    let top = match style.position.as_str() {
        "top" => "h*0.08".to_string(),
        "middle" => format!("(h-{block})/2"),
        _ => format!("h*0.92-{block}"),
    };
    let pad = (size as f64 / 4.0).round() as i64;
    let paint = match style.look.as_str() {
        "outline" => format!("fontcolor=white:borderw={}:bordercolor=black", (size / 9).max(2)),
        "highlight" => format!("fontcolor=black:box=1:boxcolor=0xffd60a:boxborderw={pad}"),
        _ => format!("fontcolor=white:box=1:boxcolor=black:boxborderw={pad}"),
    };
    let bold = if style.look == "box" { "" } else { "-Bold" };
    line_files
        .iter()
        .enumerate()
        .map(|(i, file)| {
            format!(
                "drawtext=fontfile=../fonts/DejaVuSans{bold}.ttf:textfile={file}:expansion=none:fontsize={size}:{paint}:y_align=font:x=(w-text_w)/2:y={top}+{}:enable='between(t,{}, {})'",
                i as i64 * line_height,
                caption.start,
                caption.end
            )
            .replace(", ", ",")
        })
        .collect()
}

fn zoom_filter(zooms: &[Zoom], width: u32, height: u32) -> String {
    let ramp = |z: &Zoom| format!("clip((it-{})/0.4,0,1)*clip(({}-it)/0.4,0,1)", z.start, z.end);
    let level = format!(
        "min(5,1+{})",
        zooms.iter().map(|z| format!("{}*{}", z.level - 1.0, ramp(z))).collect::<Vec<_>>().join("+")
    );
    let at = |key: &str| {
        zooms
            .iter()
            .map(|z| {
                let value = if key == "x" { z.x } else { z.y };
                format!("{value}*between(it,{}, {})", z.start, z.end).replace(", ", ",")
            })
            .collect::<Vec<_>>()
            .join("+")
    };
    format!(
        "fps=30,zoompan=z='{level}':x='(iw-iw/zoom)*({})':y='(ih-ih/zoom)*({})':d=1:s={width}x{height}:fps=30",
        at("x"),
        at("y")
    )
}

fn json_number(value: &Value) -> Option<f64> {
    if let Some(n) = value.as_f64() {
        return n.is_finite().then_some(n);
    }
    value.as_str().and_then(|s| s.trim().parse::<f64>().ok()).filter(|n| n.is_finite())
}

async fn measure_loudness(st: &AppState, inputs: &[String], agraph: &[String], label: &str) -> String {
    let mut args: Vec<String> = vec!["-hide_banner".into(), "-nostats".into()];
    args.extend(inputs.iter().cloned());
    args.extend([
        "-filter_complex".into(),
        agraph.join(";"),
        "-map".into(),
        label.into(),
        "-f".into(),
        "null".into(),
        "-".into(),
    ]);
    let (_, _, stderr) = run_stderr(&st.ffmpeg, &args, Some(&st.tmp)).await;
    let Some(start) = stderr.rfind('{') else { return String::new() };
    let Ok(parsed) = serde_json::from_str::<Value>(&stderr[start..]) else { return String::new() };
    let keys = ["input_i", "input_tp", "input_lra", "input_thresh", "target_offset"];
    let values: Option<Vec<f64>> = keys.iter().map(|k| json_number(&parsed[*k])).collect();
    let Some(v) = values else { return String::new() };
    format!(
        ":measured_I={}:measured_TP={}:measured_LRA={}:measured_thresh={}:offset={}:linear=true",
        v[0], v[1], v[2], v[3], v[4]
    )
}

fn strip_title_suffix(mut base: &str) -> &str {
    loop {
        if let Some(s) = base.strip_suffix(" (edited)") {
            base = s;
            continue;
        }
        let mut stripped = false;
        for aspect in ["16:9", "9:16", "1:1"] {
            let marker = format!(" — {aspect} ");
            if let Some(idx) = base.rfind(&marker) {
                let rest = &base[idx + marker.len()..];
                if let Some(num) = rest.strip_suffix('x') {
                    if num.parse::<f64>().is_ok() {
                        base = &base[..idx];
                        stripped = true;
                        break;
                    }
                }
            }
        }
        if !stripped {
            break;
        }
    }
    base
}

fn render_title(title: &str, aspect: &str, speed: f64) -> String {
    let suffix = format!(" — {aspect} {speed}x");
    let base = strip_title_suffix(title);
    let max_chars = 120usize.saturating_sub(suffix.chars().count());
    let cut: String = base.chars().take(max_chars).collect();
    format!("{cut}{suffix}")
}

pub async fn start_render(State(st): State<AppState>, AxPath(source_id): AxPath<String>, req: Request) -> AppResult<Response> {
    let source = st.get_recording(&source_id)?;
    let payload = read_json(req).await?;
    let validated = validate_edit(&st, &payload)?;
    if !validated.revoice.is_empty() {
        crate::ai::speech_ready(&st)?; // say so now, not after a long render
    }
    let job_id = Uuid::new_v4().to_string();
    let job = Arc::new(RenderJob {
        state: Mutex::new(JobState {
            state: "queued".into(),
            step: "queued".into(),
            progress: 0.0,
            error: None,
            id: None,
            url: None,
        }),
        cancel: CancellationToken::new(),
    });
    st.jobs.lock().unwrap().insert(job_id.clone(), job.clone());
    let spawn_state = st.clone();
    tokio::spawn(async move {
        run_render(spawn_state, job, source, validated).await;
    });
    Ok((StatusCode::ACCEPTED, Json(json!({ "jobId": job_id }))).into_response())
}

async fn run_render(st: AppState, job: Arc<RenderJob>, source: Recording, v: ValidatedEdit) {
    let id = Uuid::new_v4().to_string();
    let file = st.media.join(format!("{id}.webm"));
    let partial = st.media.join(format!("{id}.webm.part"));
    let src = st.media.join(format!("{}.webm", source.id));
    let output_seconds = v.kept / v.speed;

    let set_step = |name: &str, progress: f64| {
        let mut s = job.state.lock().unwrap();
        s.state = "running".into();
        s.step = name.into();
        s.progress = progress;
    };

    // Relative text files written under TMP; removed below whatever happens.
    let mut temp_files: Vec<PathBuf> = Vec::new();

    // Build the filter graph; any error lands on the job below.
    let result: Result<(), AppError> = async {
        let audio_streams = run(
            &st.ffprobe,
            &[
                "-v".into(), "error".into(), "-select_streams".into(), "a".into(),
                "-show_entries".into(), "stream=index".into(), "-of".into(), "csv=p=0".into(),
                src.to_string_lossy().to_string(),
            ],
            None,
        )
        .await
        .ok_or_else(|| AppError::new(StatusCode::INTERNAL_SERVER_ERROR, "Render failed"))?;

        let (width, height) = aspect_dims(&v.aspect).unwrap();
        let scale = width as f64 / 1280.0;
        let cap_size = (height as f64 * caption_size(&v.caption_style.size)).round() as i64;
        let cap_chars = (width as f64 * 0.9
            / (cap_size as f64 * if v.caption_style.look == "box" { 0.6 } else { 0.68 }))
            .floor() as usize;
        let caption_lines: Vec<Vec<String>> = v
            .captions
            .iter()
            .map(|c| wrap(&c.text, cap_chars.max(1)))
            .collect();

        let text_files: Vec<String> = (0..v.overlays.len()).map(|i| format!("{id}-{i}.txt")).collect();
        let caption_files: Vec<Vec<String>> = caption_lines
            .iter()
            .enumerate()
            .map(|(i, lines)| (0..lines.len()).map(|j| format!("{id}-c{i}-{j}.txt")).collect())
            .collect();
        for name in text_files.iter().chain(caption_files.iter().flatten()) {
            temp_files.push(st.tmp.join(name));
        }

        let mut filters: Vec<String> = Vec::new();
        if !v.zooms.is_empty() {
            let size = run(
                &st.ffprobe,
                &[
                    "-v".into(), "error".into(), "-select_streams".into(), "v:0".into(),
                    "-show_entries".into(), "stream=width,height".into(), "-of".into(), "csv=p=0".into(),
                    src.to_string_lossy().to_string(),
                ],
                None,
            )
            .await
            .ok_or_else(|| AppError::new(StatusCode::INTERNAL_SERVER_ERROR, "Render failed"))?;
            let parts: Vec<f64> = size.trim().split(',').filter_map(|n| n.trim().parse::<f64>().ok()).collect();
            if parts.len() < 2 {
                return Err(AppError::new(StatusCode::INTERNAL_SERVER_ERROR, "Render failed"));
            }
            let w = ((parts[0] / 2.0).floor() * 2.0).max(0.0) as u32;
            let h = ((parts[1] / 2.0).floor() * 2.0).max(0.0) as u32;
            if w == 0 || h == 0 {
                return Err(AppError::new(StatusCode::INTERNAL_SERVER_ERROR, "Render failed"));
            }
            filters.push(zoom_filter(&v.zooms, w, h));
        }
        if v.fit == "crop" {
            filters.push(format!("scale={width}:{height}:force_original_aspect_ratio=increase"));
            filters.push(format!("crop={width}:{height}"));
        } else {
            filters.push(format!("scale={width}:{height}:force_original_aspect_ratio=decrease"));
            filters.push(format!("pad={width}:{height}:(ow-iw)/2:(oh-ih)/2:color={}", v.background));
        }
        for (i, overlay) in v.overlays.iter().enumerate() {
            filters.push(drawtext(overlay, &text_files[i], scale));
        }
        for (i, caption) in v.captions.iter().enumerate() {
            filters.extend(caption_filters(caption, &caption_files[i], cap_size, &v.caption_style));
        }
        filters.push(format!("setpts=PTS/{}", v.speed));

        let mut inputs: Vec<String> = vec!["-ss".into(), format!("{}", v.start), "-to".into(), format!("{}", v.end), "-i".into(), src.to_string_lossy().to_string()];
        let mut graph: Vec<String> = Vec::new();
        for (i, (a, b)) in v.cuts.iter().enumerate() {
            graph.push(format!("[0:v:0]trim={a}:{b},setpts=PTS-STARTPTS[v{i}]"));
        }
        let concat_inputs: String = (0..v.cuts.len()).map(|i| format!("[v{i}]")).collect();
        graph.push(format!("{concat_inputs}concat=n={}:v=1:a=0[vcat]", v.cuts.len()));
        graph.push(format!("[vcat]{}[base]", filters.join(",")));
        let mut video = "[base]".to_string();
        if let Some(wm) = &v.watermark {
            let left = wm.corner.ends_with('l');
            let top = wm.corner.starts_with('t');
            let margin = (wm.margin * width as f64).round() as i64;
            inputs.push("-i".into());
            inputs.push(st.watermark.to_string_lossy().to_string());
            graph.push(format!(
                "[1:v]scale={}:-1,format=rgba,colorchannelmixer=aa={}[mark]",
                (wm.size * width as f64).round() as i64,
                wm.opacity
            ));
            graph.push(format!(
                "[base][mark]overlay={}:{}[marked]",
                if left { format!("{margin}") } else { format!("W-w-{margin}") },
                if top { format!("{margin}") } else { format!("H-h-{margin}") }
            ));
            video = "[marked]".into();
        }

        let mut agraph: Vec<String> = Vec::new();
        let mut voice: Option<String> = None;
        if !audio_streams.trim().is_empty() {
            for (i, (a, b)) in v.cuts.iter().enumerate() {
                agraph.push(format!(
                    "[0:a:0]atrim={a}:{b},asetpts=PTS-STARTPTS,afade=t=in:d=0.03,afade=t=out:st={}:d=0.03[a{i}]",
                    b - a - 0.03
                ));
            }
            let audio_inputs: String = (0..v.cuts.len()).map(|i| format!("[a{i}]")).collect();
            agraph.push(format!(
                "{audio_inputs}concat=n={}:v=0:a=1,atempo={}[voice]",
                v.cuts.len(),
                v.speed
            ));
            voice = Some("[voice]".into());
            if v.denoise {
                agraph.push("[voice]afftdn=nf=-25[voiceclean]".into());
                voice = Some("[voiceclean]".into());
            }
        }
        if let (Some(vc), false) = (&voice, v.revoice.is_empty()) {
            let ranges: Vec<String> = v.revoice.iter()
                .map(|r| format!("between(t,{},{})", r.start / v.speed, r.end / v.speed)).collect();
            agraph.push(format!("{vc}volume=0:enable='{}'[voicemuted]", ranges.join("+")));
            voice = Some("[voicemuted]".into());
        }
        // re-voiced speech joins the voice before music, so ducking lowers the music under it too
        if !v.revoice.is_empty() {
            let mut parts: Vec<String> = voice.iter().cloned().collect();
            for (i, r) in v.revoice.iter().enumerate() {
                let file = revoice_file(&st, &r.text).await?;
                let secs = crate::util::ffprobe_duration(&st, &file).await;
                let index = inputs.iter().filter(|a| *a == "-i").count();
                inputs.extend(["-i".into(), file.to_string_lossy().to_string()]);
                agraph.push(revoice_filter(i, index, if secs.is_finite() { secs } else { 0.0 }, r.start, r.end, v.speed, output_seconds));
                parts.push(format!("[rv{i}]"));
            }
            agraph.push(format!("{}amix=inputs={}:duration=longest:normalize=0[voicenew]", parts.concat(), parts.len()));
            voice = Some("[voicenew]".into());
        }
        let mut audio: Vec<String> = Vec::new();
        if let Some(vc) = &voice {
            audio.push(vc.clone());
        }
        if let (Some(track), Some(music)) = (&v.track, &v.music) {
            let demuxer = audio_mime(&track.ext).map(|(_, d)| d).unwrap_or("mp3");
            inputs.push("-stream_loop".into());
            inputs.push("-1".into());
            inputs.push("-f".into());
            inputs.push(demuxer.into());
            inputs.push("-i".into());
            inputs.push(st.music.join(format!("{}.{}", track.id, track.ext)).to_string_lossy().to_string());
            let music_index = inputs.iter().filter(|a| *a == "-i").count() - 1; // the input just added
            agraph.push(format!(
                "[{music_index}:a:0]atrim=duration={output_seconds},volume={}[bed]",
                music.volume
            ));
            if let Some(vc) = &voice {
                if v.duck {
                    agraph.push(format!("{vc}asplit=2[voiceMix][duckKey]"));
                    agraph.push("[bed][duckKey]sidechaincompress=threshold=0.02:ratio=8:attack=5:release=300[bedDuck]".into());
                    audio.clear();
                    audio.push("[voiceMix]".into());
                    audio.push("[bedDuck]".into());
                } else {
                    audio.push("[bed]".into());
                }
            } else {
                audio.push("[bed]".into());
            }
        }
        for (i, x) in v.sfx.iter().enumerate() {
            let file = sfx_file(&st, &x.id).await?;
            let index = inputs.iter().filter(|a| *a == "-i").count();
            inputs.extend(["-i".into(), file.to_string_lossy().to_string()]);
            let ms = (x.at / v.speed * 1000.0).round();
            agraph.push(format!(
                "[{index}:a:0]adelay={ms}:all=1,volume={},apad,atrim=duration={output_seconds}[sfx{i}]",
                x.volume
            ));
            audio.push(format!("[sfx{i}]"));
        }
        if audio.len() >= 2 {
            agraph.push(format!("{}amix=inputs={}:duration=longest:normalize=0[mix]", audio.concat(), audio.len()));
        }
        let mut final_audio = if audio.len() >= 2 { Some("[mix]".to_string()) } else { audio.first().cloned() };
        if let Some(fa) = &final_audio {
            if v.normalize {
                let measure_graph = {
                    let mut g = agraph.clone();
                    g.push(format!("{fa}{LOUDNORM}:print_format=json[measure]"));
                    g
                };
                let measured = measure_loudness(&st, &inputs, &measure_graph, "[measure]").await;
                agraph.push(format!("{fa}{LOUDNORM}{measured},aresample=48000[loud]"));
                final_audio = Some("[loud]".into());
            }
        }
        graph.extend(agraph);
        let mut maps: Vec<String> = vec!["-map".into(), video];
        if let Some(fa) = &final_audio {
            maps.push("-map".into());
            maps.push(fa.clone());
        }
        if v.track.is_some() {
            maps.push("-shortest".into());
        }

        // Write overlay and caption text files in the render working directory.
        for (i, overlay) in v.overlays.iter().enumerate() {
            tokio::fs::write(st.tmp.join(&text_files[i]), &overlay.text).await?;
        }
        for (i, lines) in caption_lines.iter().enumerate() {
            for (j, line) in lines.iter().enumerate() {
                tokio::fs::write(st.tmp.join(&caption_files[i][j]), line).await?;
            }
        }

        set_step("preparing", 0.0);
        set_step("rendering", 0.0);
        let mut args: Vec<String> = vec!["-y".into()];
        args.extend(inputs.iter().cloned());
        args.push("-filter_complex".into());
        args.push(graph.join(";"));
        args.extend(maps);
        args.extend([
            "-c:v".into(), "libvpx-vp9".into(), "-crf".into(), "20".into(), "-b:v".into(), "0".into(),
            "-cpu-used".into(), "4".into(), "-row-mt".into(), "1".into(), "-pix_fmt".into(), "yuv420p".into(),
            "-c:a".into(), "libopus".into(), "-progress".into(), "pipe:1".into(), "-nostats".into(),
            "-f".into(), "webm".into(),
            partial.to_string_lossy().to_string(),
        ]);
        let progress_state = job.clone();
        let rendered = run_progress(&st.ffmpeg, &args, &st.tmp, &job.cancel, move |seconds| {
            progress_state.state.lock().unwrap().progress = (seconds / output_seconds).min(0.99);
        })
        .await;
        if rendered.is_none() {
            let canceled = job.cancel.is_cancelled();
            return Err(AppError::new(
                StatusCode::INTERNAL_SERVER_ERROR,
                if canceled { "Render canceled" } else { "Render failed" },
            ));
        }
        // ffmpeg exits 0 with an empty file when the trim starts past the end of the source.
        let probed = ffprobe_duration(&st, &partial).await;
        if !(probed > 0.0) {
            return Err(AppError::bad("Trim starts past the end of the recording"));
        }
        if job.cancel.is_cancelled() {
            return Err(AppError::new(StatusCode::INTERNAL_SERVER_ERROR, "Render canceled"));
        }
        set_step("finishing", 0.99);
        let size = tokio::fs::metadata(&partial).await?.len() as i64;
        tokio::fs::rename(&partial, &file).await?;
        let duration_ms = (probed.min(output_seconds) * 1000.0).round() as i64;
        let stored_captions = if v.captions.is_empty() {
            None
        } else {
            Some(
                serde_json::to_string(
                    &v.captions
                        .iter()
                        .map(|c| json!({ "start": c.start / v.speed, "end": c.end / v.speed, "text": c.text }))
                        .collect::<Vec<_>>(),
                )
                .unwrap_or_default(),
            )
        };
        st.insert_recording(
            &id,
            &render_title(&source.title, &v.aspect, v.speed),
            now_ms(),
            duration_ms,
            size,
            "video/webm",
            stored_captions.as_deref(),
            Some(&source.id),
            Some(&v.edit_json),
        )?;
        {
            let mut s = job.state.lock().unwrap();
            s.state = "done".into();
            s.step = "done".into();
            s.progress = 1.0;
            s.id = Some(id.clone());
            s.url = Some(format!("/watch/{id}"));
        }
        Ok(())
    }
    .await;

    // Clean up temp text files regardless of outcome.
    for path in &temp_files {
        let _ = tokio::fs::remove_file(path).await;
    }
    if let Err(err) = result {
        let _ = tokio::fs::remove_file(&partial).await;
        let _ = tokio::fs::remove_file(&file).await;
        if job.cancel.is_cancelled() {
            let mut s = job.state.lock().unwrap();
            s.state = "canceled".into();
            s.step = "canceled".into();
            s.progress = 0.0;
            s.error = Some("Render canceled".into());
        } else {
            eprintln!("Render {} failed: {}", source.id, err.message);
            let mut s = job.state.lock().unwrap();
            s.state = "error".into();
            s.step = "error".into();
            s.error = Some(err.message);
        }
    }
}

pub async fn get_render_job(State(st): State<AppState>, AxPath(job_id): AxPath<String>) -> AppResult<Response> {
    let job = st
        .jobs
        .lock()
        .unwrap()
        .get(&job_id)
        .cloned()
        .ok_or_else(|| AppError::not_found("Render job not found (jobs are forgotten when the server restarts)"))?;
    Ok(Json(job.snapshot()).into_response())
}

pub async fn cancel_render_job(State(st): State<AppState>, AxPath(job_id): AxPath<String>) -> AppResult<Response> {
    let job = st
        .jobs
        .lock()
        .unwrap()
        .get(&job_id)
        .cloned()
        .ok_or_else(|| AppError::not_found("Render job not found (jobs are forgotten when the server restarts)"))?;
    {
        let mut s = job.state.lock().unwrap();
        if s.state == "queued" || s.state == "running" {
            job.cancel.cancel();
            s.state = "canceled".into();
            s.step = "canceled".into();
            s.progress = 0.0;
            s.error = Some("Render canceled".into());
        }
    }
    Ok(Json(json!({ "ok": true })).into_response())
}

/// Keep ranges the validator accepts: pieces of at least 0.1 s, at most 200 (closest pieces merged).
pub fn cap_cuts(cuts: Vec<(f64, f64)>) -> Vec<(f64, f64)> {
    let mut cuts: Vec<(f64, f64)> = cuts
        .into_iter()
        .filter(|(a, b)| b - a >= 0.1)
        .map(|(a, b)| (round_ms(a), round_ms(b)))
        .collect();
    while cuts.len() > 200 && cuts.len() >= 2 {
        let mut idx = 0usize;
        let mut best = f64::INFINITY;
        for j in 0..cuts.len() - 1 {
            let gap = cuts[j + 1].0 - cuts[j].1;
            if gap < best {
                best = gap;
                idx = j;
            }
        }
        let merged_cut = (cuts[idx].0, cuts[idx + 1].1);
        cuts.splice(idx..=idx + 1, [merged_cut]);
    }
    cuts
}

fn round_ms(t: f64) -> f64 {
    (t * 1000.0).round() / 1000.0
}

fn keep_ranges(silences: Vec<(f64, f64)>, start: f64, end: f64) -> Vec<(f64, f64)> {
    let mut merged: Vec<(f64, f64)> = Vec::new();
    for (a, b) in silences {
        if let Some(last) = merged.last_mut() {
            if a - last.1 < 0.4 {
                last.1 = last.1.max(b);
                continue;
            }
        }
        merged.push((a, b));
    }
    let length = end - start;
    let mut keep: Vec<(f64, f64)> = Vec::new();
    let mut cursor = 0.0_f64;
    for (a, b) in merged {
        let from = (a + 0.15 - start).clamp(0.0, length);
        let to = (b - 0.15 - start).clamp(0.0, length);
        if to <= from {
            continue;
        }
        if from > cursor {
            keep.push((cursor, from));
        }
        cursor = cursor.max(to);
    }
    if cursor < length {
        keep.push((cursor, length));
    }
    cap_cuts(keep)
}

fn extract_silences(stderr: &str) -> Vec<(f64, f64)> {
    let mut silences: Vec<(f64, f64)> = Vec::new();
    for line in stderr.lines() {
        let (kind, rest) = if let Some(idx) = line.find("silence_start:") {
            ("start", &line[idx + "silence_start:".len()..])
        } else if let Some(idx) = line.find("silence_end:") {
            ("end", &line[idx + "silence_end:".len()..])
        } else {
            continue;
        };
        let value = match rest.trim().split_whitespace().next().and_then(|t| t.parse::<f64>().ok()) {
            Some(v) if v.is_finite() => v,
            _ => continue,
        };
        if kind == "start" {
            silences.push((value.max(0.0), f64::INFINITY));
        } else if let Some(last) = silences.last_mut() {
            if last.1 == f64::INFINITY {
                last.1 = value;
            } else {
                silences.push((0.0, value));
            }
        } else {
            silences.push((0.0, value));
        }
    }
    silences
}

pub async fn detect_silence(State(st): State<AppState>, AxPath(id): AxPath<String>, Query(query): Query<HashMap<String, String>>) -> AppResult<Response> {
    let recording = st.get_recording(&id)?;
    let src = st.media.join(format!("{id}.webm"));
    if !src.exists() {
        return Err(AppError::not_found("Not found"));
    }
    let start = match query.get("start") {
        Some(v) => js_number(v),
        None => 0.0,
    };
    let end = match query.get("end") {
        Some(v) => js_number(v),
        None => recording.duration_ms as f64 / 1000.0,
    };
    if !start.is_finite() || !end.is_finite() || start < 0.0 || end <= start {
        return Err(AppError::bad("Start and end must be numbers, with end after start"));
    }
    let src_arg = src.to_string_lossy().to_string();
    let (code, _, stderr) = run_stderr(
        &st.ffmpeg,
        &[
            "-hide_banner".into(), "-nostats".into(), "-i".into(), src_arg.clone(), "-vn".into(),
            "-af".into(), "volumedetect".into(), "-f".into(), "null".into(), "-".into(),
        ],
        None,
    )
    .await;
    let peak = stderr
        .find("max_volume: ")
        .and_then(|idx| stderr[idx + "max_volume: ".len()..].trim().split_whitespace().next().and_then(|v| v.parse::<f64>().ok()));
    let peak = match peak {
        Some(p) if code == Some(0) && p.is_finite() => p,
        _ => return Err(AppError::bad("This recording has no audio to analyse")),
    };
    let noise = (peak - 20.0).clamp(-45.0, -20.0);
    let (dcode, _, dstderr) = run_stderr(
        &st.ffmpeg,
        &[
            "-hide_banner".into(), "-nostats".into(), "-i".into(), src_arg, "-vn".into(),
            "-af".into(), format!("silencedetect=noise={noise}dB:d=0.7"), "-f".into(), "null".into(), "-".into(),
        ],
        None,
    )
    .await;
    if dcode != Some(0) {
        return Err(AppError::new(StatusCode::INTERNAL_SERVER_ERROR, "Silence detection failed"));
    }
    let silences = extract_silences(&dstderr);
    let cuts = keep_ranges(silences, start, end);
    let total = round_ms(end - start);
    let kept: f64 = cuts.iter().map(|(a, b)| b - a).sum();
    Ok(Json(json!({
        "cuts": cuts.iter().map(|(a, b)| json!([a, b])).collect::<Vec<_>>(),
        "removed": round_ms(total - kept),
        "total": total,
    }))
    .into_response())
}

pub async fn serve_srt(State(st): State<AppState>, AxPath(id): AxPath<String>) -> AppResult<Response> {
    let rec = st.get_recording(&id)?;
    let captions = rec.captions.ok_or_else(|| AppError::not_found("No captions"))?;
    let parsed: Vec<Value> = serde_json::from_str(&captions).unwrap_or_default();
    let body = to_srt(&parsed);
    let mut resp = Response::new(Body::from(body));
    let headers = resp.headers_mut();
    headers.insert(header::CONTENT_TYPE, "application/x-subrip; charset=utf-8".parse().unwrap());
    headers.insert(header::CONTENT_DISPOSITION, format!("attachment; filename=\"kinemara-{id}.srt\"").parse().unwrap());
    Ok(resp)
}

fn format_chapter_time(seconds: f64) -> String {
    let s = seconds.round().max(0.0) as i64;
    let h = s / 3600;
    let m = (s % 3600) / 60;
    let r = s % 60;
    if h > 0 { format!("{h}:{m:02}:{r:02}") } else { format!("{m}:{r:02}") }
}

fn build_chapters(captions: Option<&Vec<Value>>) -> Vec<Value> {
    let mut base: Vec<(f64, String)> = match captions {
        Some(caps) if !caps.is_empty() => caps
            .iter()
            .map(|c| {
                let start = c["start"].as_f64().unwrap_or(0.0);
                let text = c["text"].as_str().unwrap_or("");
                let first = text
                    .split(|ch| matches!(ch, '.' | '!' | '?' | '\n'))
                    .next()
                    .unwrap_or("")
                    .trim();
                let title: String = if first.is_empty() { "Chapter".into() } else { first.chars().take(60).collect() };
                (start, title)
            })
            .collect(),
        _ => vec![(0.0, "Intro".to_string())],
    };
    if base.first().map(|(t, _)| *t > 0.0).unwrap_or(false) {
        base.insert(0, (0.0, "Intro".to_string()));
    }
    let mut out: Vec<(f64, String)> = Vec::new();
    for chapter in base {
        if out.is_empty() || chapter.0 - out.last().unwrap().0 >= 10.0 {
            out.push(chapter);
        }
    }
    out.into_iter().map(|(t, title)| json!({ "t": t, "title": title })).collect()
}

pub const SUPPORT_FILE: &str = "support-link.txt";

/// The user's own donate/support link, added to every YouTube description they export.
pub fn support_link(st: &AppState) -> Option<String> {
    std::fs::read_to_string(st.data.join(SUPPORT_FILE)).ok().map(|s| s.trim().to_string()).filter(|s| !s.is_empty())
}

/// YouTube description: title, chapters, the user's support link if set, and a credit line.
pub fn description_text(st: &AppState, title: &str, chapters: &[Value]) -> String {
    let mut lines: Vec<String> = vec![title.to_string(), String::new()];
    for chapter in chapters {
        let t = chapter["t"].as_f64().unwrap_or(0.0);
        lines.push(format!("{} {}", format_chapter_time(t), chapter["title"].as_str().unwrap_or("")));
    }
    lines.push(String::new());
    if let Some(link) = support_link(st) {
        lines.push(format!("Support this channel: {link}"));
        lines.push(String::new());
    }
    lines.push("---".into());
    lines.push("Made with Kinemara: https://diyyourdata.com/kinemara".into());
    lines.join("\n")
}

pub async fn serve_metadata_json(st: &AppState, id: &str) -> AppResult<Response> {
    serve_metadata(st, id, "json").await
}

pub async fn serve_metadata_txt(st: &AppState, id: &str) -> AppResult<Response> {
    serve_metadata(st, id, "txt").await
}

async fn serve_metadata(st: &AppState, id: &str, format: &str) -> AppResult<Response> {
    let rec = st.get_recording(id)?;
    let captions: Vec<Value> = rec.captions.as_deref().and_then(|c| serde_json::from_str(c).ok()).unwrap_or_default();
    let chapters = build_chapters(if captions.is_empty() { None } else { Some(&captions) });
    if format == "json" {
        return Ok(Json(json!({ "title": rec.title, "description": "", "tags": [], "chapters": chapters })).into_response());
    }
    let body = description_text(st, &rec.title, &chapters);
    let name = sanitize_filename(&clean_title(&rec.title), "metadata");
    let mut resp = Response::new(Body::from(body));
    let headers = resp.headers_mut();
    headers.insert(header::CONTENT_TYPE, "text/plain; charset=utf-8".parse().unwrap());
    headers.insert(
        header::CONTENT_DISPOSITION,
        format!("attachment; filename=\"{name}-description.txt\"").parse().unwrap(),
    );
    headers.insert("x-content-type-options", "nosniff".parse().unwrap());
    Ok(resp)
}

/// ffmpeg xfade name for a Stitch transition; None for a plain cut.
fn transition_name(name: &str) -> Option<&'static str> {
    match name {
        "fade" => Some("fade"),
        "fadeblack" => Some("fadeblack"),
        "slide" => Some("slideleft"),
        "wipe" => Some("wipeleft"),
        _ => None,
    }
}

/// Joins [v0][a0].. with `xfade`/`acrossfade` of `t` seconds into [v][a]; clip `k` lasts `durations[k]`.
fn transition_graph(durations: &[f64], xfade: &str, t: f64) -> Vec<String> {
    let mut g = Vec::new();
    let (mut v, mut a) = ("[v0]".to_string(), "[a0]".to_string());
    let mut running = durations[0];
    for (k, d) in durations.iter().enumerate().skip(1) {
        let offset = ((running - t) * 1000.0).round() / 1000.0;
        g.push(format!("{v}[v{k}]xfade=transition={xfade}:duration={t}:offset={offset}[x{k}]"));
        g.push(format!("{a}[a{k}]acrossfade=d={t}[y{k}]"));
        v = format!("[x{k}]");
        a = format!("[y{k}]");
        running += d - t;
    }
    g.push(format!("{v}null[v]"));
    g.push(format!("{a}anull[a]"));
    g
}

pub async fn stitch(State(st): State<AppState>, req: Request) -> AppResult<Response> {
    let payload = read_json(req).await?;
    let raw_ids = match payload.get("ids").and_then(Value::as_array) {
        Some(arr) if arr.len() >= 2 => arr,
        _ => return Err(AppError::bad("At least two recordings are required")),
    };
    if raw_ids.len() > 20 {
        return Err(AppError::bad("At most 20 recordings"));
    }
    let ids: Vec<String> = raw_ids.iter().map(|v| v.as_str().unwrap_or("").to_string()).collect();
    let title = payload.get("title").and_then(Value::as_str).unwrap_or("");
    let transition = payload.get("transition").and_then(Value::as_str).unwrap_or("cut");
    let xfade = transition_name(transition);
    if xfade.is_none() && !matches!(transition, "cut" | "none") {
        return Err(AppError::bad("Choose a transition: cut, fade, fadeblack, slide or wipe"));
    }
    let tsec = match payload.get("transitionSeconds") {
        None | Some(Value::Null) => 0.5,
        v => finite(v, "Transition length")?,
    };
    if xfade.is_some() && !in_range(tsec, 0.2, 2.0) {
        return Err(AppError::bad("Transition length must be between 0.2 and 2 seconds"));
    }
    let recordings: Vec<Recording> = ids.iter().map(|id| st.get_recording(id)).collect::<AppResult<_>>()?;
    for rec in &recordings {
        if !st.media.join(format!("{}.webm", rec.id)).exists() {
            return Err(AppError::not_found("Not found"));
        }
    }
    let id = Uuid::new_v4().to_string();
    let file = st.media.join(format!("{id}.webm"));
    let partial = st.media.join(format!("{id}.webm.part"));
    let sources: Vec<String> = recordings.iter().map(|r| st.media.join(format!("{}.webm", r.id)).to_string_lossy().to_string()).collect();

    struct Probe {
        width: Option<u32>,
        height: Option<u32>,
        audio: bool,
        duration: f64,
    }
    let mut probes: Vec<Probe> = Vec::new();
    for source in &sources {
        let out = run(
            &st.ffprobe,
            &[
                "-v".into(), "error".into(), "-show_entries".into(), "stream=codec_type,width,height:format=duration".into(),
                "-of".into(), "json".into(), source.clone(),
            ],
            None,
        )
        .await;
        let parsed: Value = out.as_deref().and_then(|s| serde_json::from_str(s).ok()).unwrap_or(Value::Null);
        let streams = parsed["streams"].as_array().cloned().unwrap_or_default();
        let video = streams.iter().find(|s| s["codec_type"].as_str() == Some("video"));
        let audio = streams.iter().any(|s| s["codec_type"].as_str() == Some("audio"));
        let duration = parsed["format"]["duration"].as_str().and_then(|v| v.parse::<f64>().ok()).unwrap_or(f64::NAN);
        probes.push(Probe {
            width: video.and_then(|v| v["width"].as_u64()).map(|v| v as u32),
            height: video.and_then(|v| v["height"].as_u64()).map(|v| v as u32),
            audio,
            duration,
        });
    }
    if probes.iter().any(|p| p.width.unwrap_or(0) == 0 || p.height.unwrap_or(0) == 0) {
        return Err(AppError::bad("Every recording must have a video track"));
    }
    let w = (probes[0].width.unwrap() / 2) * 2;
    let h = (probes[0].height.unwrap() / 2) * 2;
    // browser recordings often carry no duration in the file: fall back to the length Kinemara stored
    let durations: Vec<f64> = probes.iter().zip(&recordings)
        .map(|(p, r)| if p.duration.is_finite() && p.duration > 0.0 { p.duration } else { r.duration_ms as f64 / 1000.0 })
        .collect();
    if xfade.is_some() {
        if let Some(i) = durations.iter().position(|d| *d < tsec + 0.1) {
            return Err(AppError::bad(format!("Clip {} is too short for a {tsec} s transition", i + 1)));
        }
    }
    // xfade needs the same frame rate and time base on both sides, and exact clip lengths for its offsets
    let (vprep, aprep) = match xfade {
        Some(_) => (",fps=30,settb=AVTB", ""),
        None => ("", ""),
    };
    let mut graph: Vec<String> = Vec::new();
    for (i, probe) in probes.iter().enumerate() {
        let trim_v = if xfade.is_some() { format!(",trim=duration={},setpts=PTS-STARTPTS", durations[i]) } else { String::new() };
        let trim_a = if xfade.is_some() { format!(",atrim=duration={},asetpts=PTS-STARTPTS", durations[i]) } else { String::new() };
        graph.push(format!(
            "[{i}:v:0]scale={w}:{h}:force_original_aspect_ratio=decrease,pad={w}:{h}:(ow-iw)/2:(oh-ih)/2,setsar=1,format=yuv420p{vprep}{trim_v}[v{i}]"
        ));
        if probe.audio {
            graph.push(format!("[{i}:a:0]aresample=48000,aformat=channel_layouts=stereo{aprep}{trim_a}[a{i}]"));
        } else {
            let duration = durations[i].max(0.1);
            graph.push(format!("anullsrc=r=48000:cl=stereo,atrim=duration={duration}[a{i}]"));
        }
    }
    match xfade {
        Some(name) => graph.extend(transition_graph(&durations, name, tsec)),
        None => {
            let concat_inputs: String = (0..probes.len()).map(|i| format!("[v{i}][a{i}]")).collect();
            graph.push(format!("{concat_inputs}concat=n={}:v=1:a=1[v][a]", probes.len()));
        }
    }

    let mut args: Vec<String> = vec!["-y".into()];
    for source in &sources {
        args.push("-i".into());
        args.push(source.clone());
    }
    args.extend([
        "-filter_complex".into(), graph.join(";"),
        "-map".into(), "[v]".into(), "-map".into(), "[a]".into(),
        "-c:v".into(), "libvpx-vp9".into(), "-crf".into(), "20".into(), "-b:v".into(), "0".into(),
        "-cpu-used".into(), "4".into(), "-row-mt".into(), "1".into(), "-pix_fmt".into(), "yuv420p".into(),
        "-c:a".into(), "libopus".into(),
        "-f".into(), "webm".into(), partial.to_string_lossy().to_string(),
    ]);
    let done = run(&st.ffmpeg, &args, Some(&st.tmp)).await;
    if done.is_none() {
        let _ = tokio::fs::remove_file(&partial).await;
        return Err(AppError::new(StatusCode::INTERNAL_SERVER_ERROR, "Stitch failed"));
    }
    let probed = ffprobe_duration(&st, &partial).await;
    if !(probed > 0.0) {
        let _ = tokio::fs::remove_file(&partial).await;
        return Err(AppError::new(StatusCode::INTERNAL_SERVER_ERROR, "Stitch produced no output"));
    }
    let size = tokio::fs::metadata(&partial).await?.len() as i64;
    tokio::fs::rename(&partial, &file).await?;
    let duration_ms = (probed * 1000.0).round() as i64;
    let final_title: String = if title.is_empty() { "Stitched clip".into() } else { title.chars().take(200).collect() };
    st.insert_recording(&id, &final_title, now_ms(), duration_ms, size, "video/webm", None, Some(&recordings[0].id), None)?;
    Ok((StatusCode::CREATED, Json(json!({ "id": id, "url": format!("/watch/{id}") }))).into_response())
}

struct CleanupStream {
    inner: Option<Pin<Box<dyn Stream<Item = Result<Bytes, std::io::Error>> + Send>>>,
    paths: Vec<PathBuf>,
}

impl Stream for CleanupStream {
    type Item = Result<Bytes, std::io::Error>;
    fn poll_next(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Option<Self::Item>> {
        match self.inner.as_mut() {
            Some(inner) => inner.as_mut().poll_next(cx),
            None => Poll::Ready(None),
        }
    }
}

impl Drop for CleanupStream {
    fn drop(&mut self) {
        // Close the file first: Windows cannot delete a file that is still open.
        drop(self.inner.take());
        for path in &self.paths {
            if path.is_dir() {
                let _ = std::fs::remove_dir_all(path);
            } else {
                let _ = std::fs::remove_file(path);
            }
        }
    }
}

pub async fn serve_package(State(st): State<AppState>, AxPath(id): AxPath<String>) -> AppResult<Response> {
    let rec = st.get_recording(&id)?;
    let stage = st.tmp.join(format!("pkg-{}", Uuid::new_v4()));
    tokio::fs::create_dir_all(&stage).await?;
    let cleanup_stage = |stage: PathBuf| async move { let _ = tokio::fs::remove_dir_all(&stage).await; };
    let result: AppResult<Response> = async {
        let src_webm = st.media.join(format!("{id}.webm"));
        if !src_webm.exists() {
            return Err(AppError::not_found("Not found"));
        }
        let mp4 = st.media.join(format!("{id}.mp4"));
        let has_mp4 = mp4.exists();
        let video_path = if has_mp4 { &mp4 } else { &src_webm };
        let base = sanitize_filename(&clean_title(&rec.title), "clip");
        let video_name = format!("{base}.{}", if has_mp4 { "mp4" } else { "webm" });
        tokio::fs::copy(video_path, stage.join(&video_name)).await?;

        let thumb = stage.join("thumbnail.jpg");
        let _ = run(
            &st.ffmpeg,
            &[
                "-y".into(), "-ss".into(), "1".into(), "-i".into(), src_webm.to_string_lossy().to_string(),
                "-frames:v".into(), "1".into(),
                "-vf".into(), "scale=1280:720:force_original_aspect_ratio=decrease,pad=1280:720:(ow-iw)/2:(oh-ih)/2:color=0x0b0b0c".into(),
                "-q:v".into(), "2".into(), "-f".into(), "mjpeg".into(), thumb.to_string_lossy().to_string(),
            ],
            None,
        )
        .await;

        let captions: Vec<Value> = rec.captions.as_deref().and_then(|c| serde_json::from_str(c).ok()).unwrap_or_default();
        let chapters = build_chapters(if captions.is_empty() { None } else { Some(&captions) });
        tokio::fs::write(stage.join("description.txt"), description_text(&st, &rec.title, &chapters)).await?;
        if !captions.is_empty() {
            tokio::fs::write(stage.join("captions.srt"), to_srt(&captions)).await?;
        }

        // Build the zip (media stored uncompressed, text deflated).
        let zip_path = st.tmp.join(format!("pkg-{}.zip", Uuid::new_v4()));
        {
            let file = std::fs::File::create(&zip_path)?;
            let mut zip = zip::ZipWriter::new(file);
            let mut entries: Vec<PathBuf> = Vec::new();
            let mut dir = tokio::fs::read_dir(&stage).await?;
            while let Some(entry) = dir.next_entry().await? {
                entries.push(entry.path());
            }
            entries.sort();
            for entry in entries {
                let name = entry.file_name().unwrap().to_string_lossy().to_string();
                let is_video = name.ends_with(".mp4") || name.ends_with(".webm");
                let options = zip::write::SimpleFileOptions::default().compression_method(if is_video {
                    zip::CompressionMethod::Stored
                } else {
                    zip::CompressionMethod::Deflated
                });
                zip.start_file(name, options).map_err(|e| AppError::new(StatusCode::INTERNAL_SERVER_ERROR, format!("Could not build the package: {e}")))?;
                let bytes = tokio::fs::read(&entry).await?;
                zip.write_all(&bytes).map_err(|e| AppError::new(StatusCode::INTERNAL_SERVER_ERROR, format!("Could not build the package: {e}")))?;
            }
            zip.finish().map_err(|e| AppError::new(StatusCode::INTERNAL_SERVER_ERROR, format!("Could not build the package: {e}")))?;
        }
        let info = tokio::fs::metadata(&zip_path).await?;
        let file = tokio::fs::File::open(&zip_path).await?;
        let inner = Some(ReaderStream::new(file).boxed());
        let cleanup = CleanupStream { inner, paths: vec![zip_path.clone(), stage.clone()] };
        let name = sanitize_filename(&clean_title(&rec.title), "package");
        let mut resp = Response::new(Body::from_stream(cleanup));
        let headers = resp.headers_mut();
        headers.insert(header::CONTENT_TYPE, "application/zip".parse().unwrap());
        headers.insert(header::CONTENT_LENGTH, info.len().to_string().parse().unwrap());
        headers.insert(header::CONTENT_DISPOSITION, format!("attachment; filename=\"{name}.zip\"").parse().unwrap());
        headers.insert("x-content-type-options", "nosniff".parse().unwrap());
        Ok(resp)
    }
    .await;
    if result.is_err() {
        cleanup_stage(stage).await;
    }
    result
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn drawtext_uses_textfile_without_expansion() {
        let overlay = Overlay {
            text: "Raw text: %{pts}".into(),
            x: 0.5,
            y: 0.5,
            size: 24.0,
            color: "#ffffff".into(),
            font: "sans".into(),
            bold: false,
            start: None,
            end: None,
        };
        let filter = drawtext(&overlay, "overlay.txt", 1.0);
        assert!(filter.contains("textfile=overlay.txt"));
        assert!(filter.contains("expansion=none"));
        assert!(!filter.contains(&overlay.text));
    }

    #[test]
    fn validate_edit_rejects_cut_outside_trim() {
        let (_dir, state) = crate::tests::test_state(None);
        let edit = json!({"trim": {"start": 2, "end": 5}, "cuts": [[0, 4]]});
        let err = validate_edit(&state, &edit).err().expect("cut exceeds trimmed duration");
        assert_eq!(err.message, "Cuts must lie inside the trimmed clip");
    }
    #[test]
    fn sfx_validates_ids_and_times() {
        let (_dir, state) = crate::tests::test_state(None);
        let ok = json!({"trim": {"start": 0, "end": 5}, "sfx": [{"id": "whoosh", "at": 1.5, "volume": 0.8}]});
        let v = validate_edit(&state, &ok).unwrap();
        assert_eq!(v.sfx.len(), 1);
        assert!(v.edit_json.contains("\"sfx\":[{\"at\":1.5,\"id\":\"whoosh\",\"volume\":0.8}]"), "{}", v.edit_json);
        let bad = json!({"trim": {"start": 0, "end": 5}, "sfx": [{"id": "explosion", "at": 1, "volume": 1}]});
        assert!(validate_edit(&state, &bad).err().unwrap().message.contains("Unknown sound effect"));
    }
    #[cfg(unix)]
    #[tokio::test]
    async fn render_with_sfx_has_audio() {
        use axum::body::{to_bytes, Body};
        use tower::ServiceExt;
        let (_dir, st) = crate::tests::test_state(None);
        // a silent source (video only): any audio in the result comes from the sound effect
        let ok = tokio::process::Command::new("ffmpeg")
            .args(["-loglevel", "error", "-f", "lavfi", "-i", "color=size=160x90:rate=25:duration=3", "-c:v", "libvpx"])
            .arg(st.media.join("r.webm"))
            .status().await.unwrap();
        assert!(ok.success());
        st.insert_recording("r", "test", 0, 3000, 1, "video/webm", None, None, None).unwrap();
        let call = |method: &str, uri: String, body: Value| {
            let req = axum::http::Request::builder().method(method).uri(uri)
                .header("host", "localhost:4321").header("content-type", "application/json")
                .body(Body::from(body.to_string())).unwrap();
            let router = crate::build_router(st.clone());
            async move {
                let res = router.oneshot(req).await.unwrap();
                serde_json::from_slice::<Value>(&to_bytes(res.into_body(), 100000).await.unwrap()).unwrap()
            }
        };
        let edit = json!({"trim": {"start": 0, "end": 3}, "normalize": false, "sfx": [{"id": "ding", "at": 1, "volume": 1}]});
        let job = call("POST", "/api/recordings/r/render".into(), edit).await;
        let job_id = job["jobId"].as_str().unwrap_or_else(|| panic!("{job}")).to_owned();
        let done = tokio::time::timeout(std::time::Duration::from_secs(60), async {
            loop {
                let s = call("GET", format!("/api/renders/{job_id}"), Value::Null).await;
                if s["state"] == "done" || s["state"] == "error" { break s; }
                tokio::time::sleep(std::time::Duration::from_millis(200)).await;
            }
        }).await.unwrap();
        assert_eq!(done["state"], "done", "{done}");
        let out = st.media.join(format!("{}.webm", done["id"].as_str().unwrap()));
        assert!(crate::util::ffprobe_has_audio(&st, &out).await);
    }
    #[test]
    fn revoice_validates() {
        let (_dir, state) = crate::tests::test_state(None);
        let ok = json!({"trim": {"start": 0, "end": 5}, "revoice": [{"start": 1, "end": 2.5, "text": "Hello there"}]});
        assert_eq!(validate_edit(&state, &ok).unwrap().revoice.len(), 1);
        for (bad, msg) in [
            (json!([{"start": 2, "end": 1, "text": "x"}]), "Re-voice end must be after its start"),
            (json!([{"start": 4, "end": 6, "text": "x"}]), "Re-voice must lie inside the video"),
            (json!([{"start": 1, "end": 2, "text": " "}]), "Re-voice text must be 1 to 1000 characters"),
            (json!([{"start": 1, "end": 3, "text": "a"}, {"start": 2, "end": 4, "text": "b"}]), "Re-voice parts must not overlap"),
        ] {
            let edit = json!({"trim": {"start": 0, "end": 5}, "revoice": bad});
            assert_eq!(validate_edit(&state, &edit).err().unwrap().message, msg);
        }
    }
    #[test]
    fn revoice_filter_fits_range() {
        // 3 s of speech for a 2 s slot: sped up to the 1.25x limit, then cut to 2 s, placed at 1 s
        let f = revoice_filter(0, 4, 3.0, 1.0, 3.0, 1.0, 10.0);
        assert!(f.contains("atempo=1.25"), "{f}");
        assert!(f.contains("atrim=duration=2"), "{f}");
        assert!(f.contains("adelay=1000:all=1"), "{f}");
        assert!(f.contains("afade=t=out:st=1.95:d=0.05"), "a cut-off part fades instead of clicking: {f}");
        // shorter speech is never slowed down
        assert!(revoice_filter(0, 4, 1.0, 1.0, 3.0, 1.0, 10.0).contains("atempo=1,"));
    }
    #[tokio::test]
    async fn revoice_needs_speech_api() {
        use axum::body::Body;
        use tower::ServiceExt;
        let (_dir, st) = crate::tests::test_state(None);
        st.insert_recording("r", "test", 0, 5000, 1, "video/webm", None, None, None).unwrap();
        std::fs::write(st.media.join("r.webm"), b"x").unwrap();
        let edit = json!({"trim": {"start": 0, "end": 5}, "revoice": [{"start": 1, "end": 2, "text": "Hi"}]});
        let req = axum::http::Request::builder().method("POST").uri("/api/recordings/r/render")
            .header("host", "localhost:4321").header("content-type", "application/json")
            .body(Body::from(edit.to_string())).unwrap();
        let res = crate::build_router(st.clone()).oneshot(req).await.unwrap();
        assert_eq!(res.status(), 503);
    }
    #[cfg(unix)]
    #[tokio::test]
    async fn render_with_revoice() {
        use axum::body::{to_bytes, Body};
        use axum::{routing::post, Router};
        use tower::ServiceExt;
        let (_dir, st) = crate::tests::test_state(None);
        let ok = tokio::process::Command::new("ffmpeg")
            .args(["-loglevel", "error", "-f", "lavfi", "-i", "color=size=160x90:rate=25:duration=4", "-f", "lavfi", "-i", "sine=duration=4",
                   "-c:v", "libvpx", "-c:a", "libopus", "-shortest"])
            .arg(st.media.join("r.webm")).status().await.unwrap();
        assert!(ok.success());
        st.insert_recording("r", "test", 0, 4000, 1, "video/webm", None, None, None).unwrap();
        let tts = tokio::process::Command::new("ffmpeg")
            .args(["-loglevel", "error", "-f", "lavfi", "-i", "sine=frequency=800:duration=3", "-f", "mp3", "pipe:1"])
            .output().await.unwrap().stdout;
        let calls = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let seen = calls.clone();
        let router = Router::new().route("/v1/audio/speech", post(move || {
            seen.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            let tts = tts.clone();
            async move { tts }
        }));
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("http://{}/v1", listener.local_addr().unwrap());
        tokio::spawn(async move { axum::serve(listener, router).await.unwrap() });
        let call = |method: &str, uri: String, body: Value| {
            let req = axum::http::Request::builder().method(method).uri(uri)
                .header("host", "localhost:4321").header("content-type", "application/json")
                .body(Body::from(body.to_string())).unwrap();
            let router = crate::build_router(st.clone());
            async move {
                let res = router.oneshot(req).await.unwrap();
                serde_json::from_slice::<Value>(&to_bytes(res.into_body(), 100000).await.unwrap()).unwrap()
            }
        };
        call("POST", "/api/ai/settings".into(), json!({"preset":"custom","base_url":url,"chat_model":"c","tts_model":"tts","voice":"v","key":"mock-key-1"})).await;
        let edit = json!({"trim": {"start": 0, "end": 4}, "normalize": false, "revoice": [{"start": 1, "end": 3, "text": "Hello again"}]});
        for _ in 0..2 {
            let job = call("POST", "/api/recordings/r/render".into(), edit.clone()).await;
            let job_id = job["jobId"].as_str().unwrap_or_else(|| panic!("{job}")).to_owned();
            let done = tokio::time::timeout(std::time::Duration::from_secs(60), async {
                loop {
                    let s = call("GET", format!("/api/renders/{job_id}"), Value::Null).await;
                    if s["state"] == "done" || s["state"] == "error" { break s; }
                    tokio::time::sleep(std::time::Duration::from_millis(200)).await;
                }
            }).await.unwrap();
            assert_eq!(done["state"], "done", "{done}");
            let out = st.media.join(format!("{}.webm", done["id"].as_str().unwrap()));
            assert!((crate::util::ffprobe_duration(&st, &out).await - 4.0).abs() < 0.2);
        }
        assert_eq!(calls.load(std::sync::atomic::Ordering::SeqCst), 1, "second render reuses the cached speech");
        // with music and ducking: the graph must still be valid (re-voice is mixed into the voice before ducking)
        let bed = tokio::process::Command::new("ffmpeg")
            .args(["-loglevel", "error", "-f", "lavfi", "-i", "sine=frequency=220:duration=2", "-f", "mp3", "pipe:1"])
            .output().await.unwrap().stdout;
        std::fs::write(st.music.join("m1.mp3"), &bed).unwrap();
        st.db.lock().unwrap().execute("INSERT INTO music (id, name, ext, size) VALUES ('m1','bed','mp3',?1)", [bed.len() as i64]).unwrap();
        let mut with_music = edit.clone();
        with_music["music"] = json!({"id": "m1", "volume": 0.5});
        with_music["duck"] = json!(true);
        with_music["sfx"] = json!([{"id": "pop", "at": 0.5, "volume": 1}]);
        let job = call("POST", "/api/recordings/r/render".into(), with_music).await;
        let job_id = job["jobId"].as_str().unwrap_or_else(|| panic!("{job}")).to_owned();
        let done = tokio::time::timeout(std::time::Duration::from_secs(60), async {
            loop {
                let s = call("GET", format!("/api/renders/{job_id}"), Value::Null).await;
                if s["state"] == "done" || s["state"] == "error" { break s; }
                tokio::time::sleep(std::time::Duration::from_millis(200)).await;
            }
        }).await.unwrap();
        assert_eq!(done["state"], "done", "{done}");
    }
    #[test]
    fn transition_chain_offsets() {
        // clips of 4, 3 and 5 s with 0.5 s crossfades: each join starts 0.5 s before the running end
        let g = transition_graph(&[4.0, 3.0, 5.0], "fade", 0.5).join(";");
        assert!(g.contains("[v0][v1]xfade=transition=fade:duration=0.5:offset=3.5[x1]"), "{g}");
        assert!(g.contains("[x1][v2]xfade=transition=fade:duration=0.5:offset=6[x2]"), "{g}");
        assert!(g.contains("[a0][a1]acrossfade=d=0.5[y1]"), "{g}");
        assert!(g.ends_with("[x2]null[v];[y2]anull[a]"), "{g}");
    }
    #[test]
    fn transition_names_are_checked() {
        assert_eq!(transition_name("slide"), Some("slideleft"));
        assert_eq!(transition_name("cut"), None);
        assert_eq!(transition_name("bogus"), None);
    }
    #[cfg(unix)]
    #[tokio::test]
    async fn stitch_with_crossfade_overlaps_clips() {
        use axum::body::{to_bytes, Body};
        use tower::ServiceExt;
        let (_dir, st) = crate::tests::test_state(None);
        for (id, color, secs) in [("a", "red", "3"), ("b", "blue", "2")] {
            let ok = tokio::process::Command::new("ffmpeg")
                .args(["-loglevel", "error", "-f", "lavfi", "-i", &format!("color=c={color}:size=160x90:rate=25:duration={secs}"),
                       "-f", "lavfi", "-i", &format!("sine=duration={secs}"), "-c:v", "libvpx", "-c:a", "libopus", "-shortest"])
                .arg(st.media.join(format!("{id}.webm"))).status().await.unwrap();
            assert!(ok.success());
            st.insert_recording(id, id, 0, secs.parse::<i64>().unwrap() * 1000, 1, "video/webm", None, None, None).unwrap();
        }
        let req = axum::http::Request::builder().method("POST").uri("/api/stitch")
            .header("host", "localhost:4321").header("content-type", "application/json")
            .body(Body::from(json!({"ids": ["a", "b"], "transition": "fadeblack", "transitionSeconds": 0.5}).to_string())).unwrap();
        let res = crate::build_router(st.clone()).oneshot(req).await.unwrap();
        let body: Value = serde_json::from_slice(&to_bytes(res.into_body(), 100000).await.unwrap()).unwrap();
        let out = st.media.join(format!("{}.webm", body["id"].as_str().unwrap_or_else(|| panic!("{body}"))));
        let d = crate::util::ffprobe_duration(&st, &out).await;
        assert!((d - 4.5).abs() < 0.15, "3 s + 2 s - 0.5 s overlap, got {d}");
    }
    #[test]
    fn sfx_past_end_rejected() {
        let (_dir, state) = crate::tests::test_state(None);
        let edit = json!({"trim": {"start": 0, "end": 5}, "sfx": [{"id": "pop", "at": 6, "volume": 1}]});
        let err = validate_edit(&state, &edit).err().unwrap();
        assert_eq!(err.message, "A sound effect starts after the end of the video");
    }
}
