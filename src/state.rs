use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};

use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use axum::Json;
use rusqlite::{Connection, OptionalExtension};
use serde_json::{json, Value};
use serde::Serialize;

use crate::render::RenderJob;

#[derive(Debug)]
pub struct AppError {
    pub status: StatusCode,
    pub message: String,
}

impl AppError {
    pub fn new(status: StatusCode, message: impl Into<String>) -> Self {
        Self { status, message: message.into() }
    }
    pub fn bad(message: impl Into<String>) -> Self {
        Self::new(StatusCode::BAD_REQUEST, message)
    }
    pub fn not_found(message: impl Into<String>) -> Self {
        Self::new(StatusCode::NOT_FOUND, message)
    }
}

impl IntoResponse for AppError {
    fn into_response(self) -> Response {
        (self.status, Json(json!({ "error": self.message }))).into_response()
    }
}

impl From<rusqlite::Error> for AppError {
    fn from(err: rusqlite::Error) -> Self {
        eprintln!("database error: {err}");
        Self::new(StatusCode::INTERNAL_SERVER_ERROR, "Internal error")
    }
}

impl From<std::io::Error> for AppError {
    fn from(err: std::io::Error) -> Self {
        eprintln!("io error: {err}");
        Self::new(StatusCode::INTERNAL_SERVER_ERROR, "Internal error")
    }
}

pub type AppResult<T> = Result<T, AppError>;

#[derive(Debug, Clone, Serialize)]
pub struct Recording {
    pub id: String,
    pub title: String,
    pub created_at: i64,
    pub duration_ms: i64,
    pub size: i64,
    pub mime: String,
    pub captions: Option<String>,
    pub source_id: Option<String>,
    pub edit: Option<String>,
    pub transcript: Option<String>,
}

#[derive(Debug, Clone, Serialize)]
pub struct Comment {
    pub id: i64,
    pub recording_id: String,
    pub author: String,
    pub body: String,
    pub created_at: i64,
    pub t: Option<f64>,
}

#[derive(Debug, Clone)]
pub struct MusicRow {
    pub id: String,
    pub name: String,
    pub ext: String,
    pub size: i64,
}

#[derive(Clone)]
pub struct AppState(pub Arc<Inner>);

pub struct Inner {
    pub data: PathBuf,
    pub ai_lock: Mutex<()>,
    pub port: u16,
    pub media: PathBuf,
    pub tmp: PathBuf,
    pub music: PathBuf,
    pub watermark: PathBuf,
    pub db: Mutex<Connection>,
    pub ffmpeg: PathBuf,
    pub ffprobe: PathBuf,
    pub token: Option<String>,
    pub jobs: Mutex<HashMap<String, Arc<RenderJob>>>,
    pub transcripts: Mutex<HashMap<String, Value>>,
    pub creations: Mutex<HashMap<String, Value>>,
    pub waveforms: Mutex<HashMap<String, Option<String>>>,
    pub building: Mutex<HashMap<PathBuf, Arc<tokio::sync::Mutex<()>>>>,
}

impl std::ops::Deref for AppState {
    type Target = Inner;
    fn deref(&self) -> &Inner {
        &self.0
    }
}

pub const ASPECTS: [(&str, u32, u32); 3] = [("16:9", 1920, 1080), ("9:16", 1080, 1920), ("1:1", 1080, 1080)];
pub const MAX_UPLOAD: u64 = 500 * 1024 * 1024;
pub const MAX_JSON: usize = 1024 * 1024;
pub const MAX_WATERMARK: usize = 5 * 1024 * 1024;
pub const MAX_MUSIC: usize = 20 * 1024 * 1024;
pub const MAX_DURATION_MS: i64 = 4 * 60 * 60 * 1000;
pub const MAX_RENDER_SECONDS: f64 = 3600.0;

pub fn aspect_dims(aspect: &str) -> Option<(u32, u32)> {
    ASPECTS.iter().find(|(name, _, _)| *name == aspect).map(|(_, w, h)| (*w, *h))
}

pub fn clean_title(title: &str) -> String {
    let trimmed = title.trim();
    let cut: String = trimmed.chars().take(200).collect();
    if cut.is_empty() { "Untitled recording".into() } else { cut }
}

pub fn is_color(value: &str) -> bool {
    value.len() == 7 && value.starts_with('#') && value[1..].chars().all(|c| c.is_ascii_hexdigit())
}

pub fn init_db(path: &PathBuf) -> rusqlite::Result<Connection> {
    let conn = Connection::open(path)?;
    conn.execute_batch(
        "PRAGMA foreign_keys = ON;
         CREATE TABLE IF NOT EXISTS recordings (
           id TEXT PRIMARY KEY,
           title TEXT NOT NULL,
           created_at INTEGER NOT NULL,
           duration_ms INTEGER NOT NULL,
           size INTEGER NOT NULL,
           mime TEXT NOT NULL
         );
         CREATE TABLE IF NOT EXISTS comments (
           id INTEGER PRIMARY KEY AUTOINCREMENT,
           recording_id TEXT NOT NULL REFERENCES recordings(id) ON DELETE CASCADE,
           author TEXT NOT NULL,
           body TEXT NOT NULL,
           created_at INTEGER NOT NULL
         );
         CREATE INDEX IF NOT EXISTS comments_recording ON comments(recording_id, id);
         CREATE TABLE IF NOT EXISTS music (
           id TEXT PRIMARY KEY,
           name TEXT NOT NULL,
           ext TEXT NOT NULL,
           size INTEGER NOT NULL
         );",
    )?;
    let columns: Vec<String> = {
        let mut stmt = conn.prepare("PRAGMA table_info(recordings)")?;
        let rows = stmt.query_map([], |row| row.get::<_, String>(1))?;
        rows.filter_map(Result::ok).collect()
    };
    for name in ["captions", "source_id", "edit", "transcript"] {
        if !columns.iter().any(|c| c == name) {
            conn.execute_batch(&format!("ALTER TABLE recordings ADD COLUMN {name} TEXT"))?;
        }
    }
    let comment_columns: Vec<String> = {
        let mut stmt = conn.prepare("PRAGMA table_info(comments)")?;
        let rows = stmt.query_map([], |row| row.get::<_, String>(1))?;
        rows.filter_map(Result::ok).collect()
    };
    if !comment_columns.iter().any(|c| c == "t") {
        conn.execute_batch("ALTER TABLE comments ADD COLUMN t REAL")?;
    }
    Ok(conn)
}

fn row_to_recording(row: &rusqlite::Row<'_>) -> rusqlite::Result<Recording> {
    Ok(Recording {
        id: row.get("id")?,
        title: row.get("title")?,
        created_at: row.get("created_at")?,
        duration_ms: row.get("duration_ms")?,
        size: row.get("size")?,
        mime: row.get("mime")?,
        captions: row.get("captions")?,
        source_id: row.get("source_id")?,
        edit: row.get("edit")?,
        transcript: row.get("transcript")?,
    })
}

impl AppState {
    pub fn get_recording(&self, id: &str) -> AppResult<Recording> {
        let conn = self.db.lock().unwrap();
        let mut stmt = conn.prepare("SELECT * FROM recordings WHERE id = ?1")?;
        stmt.query_row([id], row_to_recording)
            .optional()?
            .ok_or_else(|| AppError::not_found("Recording not found"))
    }

    pub fn list_recordings(&self) -> AppResult<Vec<Value>> {
        let conn = self.db.lock().unwrap();
        let mut stmt = conn.prepare(
            "SELECT r.*, (SELECT COUNT(*) FROM comments c WHERE c.recording_id = r.id) AS comments
             FROM recordings r ORDER BY r.created_at DESC, r.rowid DESC",
        )?;
        let rows = stmt.query_map([], |row| {
            let rec = row_to_recording(row)?;
            let comments: i64 = row.get("comments")?;
            let mut value = serde_json::to_value(&rec).unwrap_or(Value::Null);
            if let Value::Object(map) = &mut value {
                map.insert("comments".into(), json!(comments));
            }
            Ok(value)
        })?;
        Ok(rows.filter_map(Result::ok).collect())
    }

    pub fn insert_recording(
        &self,
        id: &str,
        title: &str,
        created_at: i64,
        duration_ms: i64,
        size: i64,
        mime: &str,
        captions: Option<&str>,
        source_id: Option<&str>,
        edit: Option<&str>,
    ) -> AppResult<()> {
        let conn = self.db.lock().unwrap();
        conn.execute(
            "INSERT INTO recordings (id, title, created_at, duration_ms, size, mime, captions, source_id, edit)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9)",
            rusqlite::params![id, title, created_at, duration_ms, size, mime, captions, source_id, edit],
        )?;
        Ok(())
    }

    pub fn rename_recording(&self, id: &str, title: &str) -> AppResult<()> {
        let conn = self.db.lock().unwrap();
        conn.execute("UPDATE recordings SET title = ?1 WHERE id = ?2", rusqlite::params![title, id])?;
        Ok(())
    }

    pub fn delete_recording(&self, id: &str) -> AppResult<()> {
        let conn = self.db.lock().unwrap();
        conn.execute("DELETE FROM recordings WHERE id = ?1", [id])?;
        Ok(())
    }

    pub fn comments(&self, recording_id: &str) -> AppResult<Vec<Comment>> {
        let conn = self.db.lock().unwrap();
        let mut stmt = conn.prepare("SELECT * FROM comments WHERE recording_id = ?1 ORDER BY id")?;
        let rows = stmt.query_map([recording_id], |row| {
            Ok(Comment {
                id: row.get("id")?,
                recording_id: row.get("recording_id")?,
                author: row.get("author")?,
                body: row.get("body")?,
                created_at: row.get("created_at")?,
                t: row.get("t")?,
            })
        })?;
        Ok(rows.filter_map(Result::ok).collect())
    }

    pub fn add_comment(&self, recording_id: &str, author: &str, body: &str, created_at: i64, t: Option<f64>) -> AppResult<Comment> {
        let conn = self.db.lock().unwrap();
        conn.execute(
            "INSERT INTO comments (recording_id, author, body, created_at, t) VALUES (?1, ?2, ?3, ?4, ?5)",
            rusqlite::params![recording_id, author, body, created_at, t],
        )?;
        let id = conn.last_insert_rowid();
        Ok(Comment { id, recording_id: recording_id.to_string(), author: author.to_string(), body: body.to_string(), created_at, t })
    }

    pub fn music_list(&self) -> AppResult<Vec<MusicRow>> {
        let conn = self.db.lock().unwrap();
        let mut stmt = conn.prepare("SELECT id, name, ext, size FROM music ORDER BY rowid")?;
        let rows = stmt.query_map([], |row| {
            Ok(MusicRow { id: row.get(0)?, name: row.get(1)?, ext: row.get(2)?, size: row.get(3)? })
        })?;
        Ok(rows.filter_map(Result::ok).collect())
    }

    pub fn music_get(&self, id: &str) -> AppResult<MusicRow> {
        let conn = self.db.lock().unwrap();
        let mut stmt = conn.prepare("SELECT id, name, ext, size FROM music WHERE id = ?1")?;
        stmt.query_row([id], |row| {
            Ok(MusicRow { id: row.get(0)?, name: row.get(1)?, ext: row.get(2)?, size: row.get(3)? })
        })
        .optional()?
        .ok_or_else(|| AppError::not_found("Track not found"))
    }

    pub fn music_insert(&self, row: &MusicRow) -> AppResult<()> {
        let conn = self.db.lock().unwrap();
        conn.execute(
            "INSERT INTO music VALUES (?1, ?2, ?3, ?4)",
            rusqlite::params![row.id, row.name, row.ext, row.size],
        )?;
        Ok(())
    }

    pub fn music_remove(&self, id: &str) -> AppResult<()> {
        let conn = self.db.lock().unwrap();
        conn.execute("DELETE FROM music WHERE id = ?1", [id])?;
        Ok(())
    }
}

pub fn now_ms() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis() as i64)
        .unwrap_or(0)
}
