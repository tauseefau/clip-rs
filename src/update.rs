//! Asks GitHub at most once a day for the latest Kinemara release, so the pages can offer an update.
//! Sends nothing but a plain request; failures are silent. KINEMARA_NO_UPDATE_CHECK=1 turns it off.
use axum::Json;
use serde_json::{json, Value};
use std::{
    sync::Mutex,
    time::{Duration, Instant},
};

const CURRENT: &str = env!("CARGO_PKG_VERSION");
const API: &str = "https://api.github.com/repos/tauseefau/kinemara/releases/latest";
const DOWNLOAD: &str = "https://github.com/tauseefau/kinemara/releases/latest";
static CACHE: Mutex<Option<(Instant, Value)>> = Mutex::new(None);

/// True when `latest` (e.g. "0.2.1" or "v0.2.1") is a higher x.y.z than `current`.
pub fn is_newer(latest: &str, current: &str) -> bool {
    let parse = |v: &str| -> Option<(u64, u64, u64)> {
        let mut it = v.trim().trim_start_matches('v').split(['.', '-']).map(|p| p.parse::<u64>().ok());
        Some((it.next()??, it.next()??, it.next()??))
    };
    matches!((parse(latest), parse(current)), (Some(l), Some(c)) if l > c)
}

async fn fetch_latest() -> Option<String> {
    let client = reqwest::Client::builder()
        .timeout(Duration::from_secs(10))
        .user_agent(format!("Kinemara/{CURRENT}"))
        .build()
        .ok()?;
    let body: Value = client.get(API).send().await.ok()?.error_for_status().ok()?.json().await.ok()?;
    body["tag_name"].as_str().map(|t| t.trim_start_matches('v').to_string())
}

pub async fn check() -> Json<Value> {
    let off = std::env::var_os("KINEMARA_NO_UPDATE_CHECK").is_some_and(|v| !v.is_empty() && v != "0");
    if off {
        return Json(json!({ "current": CURRENT, "latest": null, "newer": false }));
    }
    if let Some((at, value)) = CACHE.lock().unwrap().as_ref() {
        let ttl = if value["latest"].is_null() { 3600 } else { 86_400 }; // retry failures after an hour
        if at.elapsed() < Duration::from_secs(ttl) {
            return Json(value.clone());
        }
    }
    let latest = fetch_latest().await;
    let newer = latest.as_deref().is_some_and(|l| is_newer(l, CURRENT));
    let value = json!({ "current": CURRENT, "latest": latest, "newer": newer, "url": DOWNLOAD });
    *CACHE.lock().unwrap() = Some((Instant::now(), value.clone()));
    Json(value)
}

#[cfg(test)]
mod tests {
    use super::is_newer;

    #[test]
    fn newer_versions_are_detected() {
        assert!(is_newer("0.2.1", "0.2.0"));
        assert!(is_newer("v0.10.0", "0.9.9"));
        assert!(is_newer("1.0.0", "0.99.99"));
    }

    #[test]
    fn same_older_or_odd_versions_are_not_newer() {
        assert!(!is_newer("0.2.0", "0.2.0"));
        assert!(!is_newer("0.1.9", "0.2.0"));
        assert!(!is_newer("garbage", "0.2.0"));
        assert!(!is_newer("0.3", "0.2.0"));
    }
}
