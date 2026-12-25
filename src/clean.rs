//! Clean speech: filler words and long pauses between words become cuts (ranges to keep).

use axum::extract::{Path, State};
use axum::Json;
use serde_json::{json, Value};

use crate::state::{AppError, AppResult, AppState};

#[derive(Clone, Debug, PartialEq)]
pub struct Word {
    pub start: f64,
    pub end: f64,
    pub text: String,
}

const FILLERS: [&str; 8] = ["um", "uh", "er", "erm", "ah", "hmm", "mm", "uhm"];
const PAD: f64 = 0.15; // speech kept either side of a shortened pause

fn is_filler(text: &str) -> bool {
    let t: String = text.chars().filter(|c| c.is_alphabetic()).collect::<String>().to_lowercase();
    FILLERS.contains(&t.as_str())
}

/// Keep ranges (relative to `start`) after removing filler words and pauses over `pause` seconds from the
/// current keep ranges `cuts` (empty = all of start..end). Word times are absolute. Also returns how many
/// fillers and pauses were removed from what was kept.
pub fn clean_cuts(words: &[Word], start: f64, end: f64, cuts: &[(f64, f64)], pause: f64) -> (Vec<(f64, f64)>, usize, usize) {
    let mut keep: Vec<(f64, f64)> = if cuts.is_empty() {
        vec![(start, end)]
    } else {
        cuts.iter().map(|&(a, b)| (a + start, b + start)).collect()
    };
    let overlaps = |keep: &[(f64, f64)], (a, b): (f64, f64)| keep.iter().any(|&(x, y)| a < y && b > x);
    let (mut fillers, mut pauses) = (0, 0);
    let cut = |keep: &mut Vec<(f64, f64)>, (a, b): (f64, f64)| {
        *keep = keep
            .iter()
            .flat_map(|&(x, y)| [(x, a.min(y)), (b.max(x), y)])
            .filter(|&(x, y)| y - x >= 0.05)
            .collect();
    };
    for w in words.iter().filter(|w| is_filler(&w.text)) {
        if overlaps(&keep, (w.start, w.end)) {
            fillers += 1;
            cut(&mut keep, (w.start, w.end));
        }
    }
    for pair in words.windows(2) {
        let gap = (pair[0].end + PAD, pair[1].start - PAD);
        if pair[1].start - pair[0].end > pause && overlaps(&keep, gap) {
            pauses += 1;
            cut(&mut keep, gap);
        }
    }
    // pieces the validator refuses (under 0.1 s, over 200) are dropped or merged
    (crate::render::cap_cuts(keep.into_iter().map(|(a, b)| (a - start, b - start)).collect()), fillers, pauses)
}

/// Words from whisper.cpp full JSON (-ojf): a token starting with a space starts a new word.
pub fn whisper_words(doc: &Value) -> Vec<Word> {
    let mut out: Vec<Word> = Vec::new();
    for seg in doc["transcription"].as_array().into_iter().flatten() {
        for tok in seg["tokens"].as_array().into_iter().flatten() {
            let (Some(text), Some(from), Some(to)) =
                (tok["text"].as_str(), tok["offsets"]["from"].as_f64(), tok["offsets"]["to"].as_f64())
            else {
                continue;
            };
            if text.starts_with("[_") || text.trim().is_empty() {
                continue;
            }
            match out.last_mut() {
                Some(last) if !text.starts_with(' ') => {
                    last.text.push_str(text);
                    last.end = to / 1000.0;
                }
                _ => out.push(Word { start: from / 1000.0, end: to / 1000.0, text: text.trim().into() }),
            }
        }
    }
    out
}

/// Words from an ElevenLabs speech-to-text reply (spacing and audio events skipped).
pub fn eleven_words(words: &Value) -> Vec<Word> {
    words
        .as_array()
        .into_iter()
        .flatten()
        .filter(|w| w["type"] == "word")
        .filter_map(|w| Some(Word { start: w["start"].as_f64()?, end: w["end"].as_f64()?, text: w["text"].as_str()?.trim().into() }))
        .collect()
}

fn words_file(st: &AppState, id: &str) -> std::path::PathBuf {
    st.data.join("words").join(format!("{id}.json"))
}

/// Keeps word timings beside the recording; an empty list removes an older file.
pub fn save_words(st: &AppState, id: &str, words: &[Word]) {
    let path = words_file(st, id);
    if words.is_empty() {
        let _ = std::fs::remove_file(path);
        return;
    }
    let rows: Vec<Value> = words.iter().map(|w| json!([w.start, w.end, w.text])).collect();
    let _ = std::fs::create_dir_all(path.parent().unwrap());
    let _ = std::fs::write(path, Value::Array(rows).to_string());
}

pub fn load_words(st: &AppState, id: &str) -> Option<Vec<Word>> {
    let rows: Vec<Value> = serde_json::from_str(&std::fs::read_to_string(words_file(st, id)).ok()?).ok()?;
    Some(
        rows.iter()
            .filter_map(|r| Some(Word { start: r[0].as_f64()?, end: r[1].as_f64()?, text: r[2].as_str()?.into() }))
            .collect(),
    )
}

pub fn remove_words(st: &AppState, id: &str) {
    let _ = std::fs::remove_file(words_file(st, id));
}

fn ms(t: f64) -> f64 {
    (t * 1000.0).round() / 1000.0
}

/// Kept-timeline time -> time from trim start, through keep ranges.
fn to_source(t: f64, keeps: &[(f64, f64)]) -> f64 {
    let mut cum = 0.0;
    for &(a, b) in keeps {
        if t <= cum + (b - a) + 1e-9 {
            return a + (t - cum);
        }
        cum += b - a;
    }
    keeps.last().map_or(t, |k| k.1)
}

/// Time from trim start -> kept-timeline time; a time inside a removed part moves to where the next kept part starts.
fn to_kept(s: f64, keeps: &[(f64, f64)]) -> f64 {
    let mut cum = 0.0;
    for &(a, b) in keeps {
        if s < a {
            return cum;
        }
        if s <= b {
            return cum + (s - a);
        }
        cum += b - a;
    }
    cum
}

/// Moves timed items (captions, zooms, overlays, sound effects, re-voice) from the `old` keep ranges to `new`,
/// so they stay on the same moment of the recording; an item whose moment was removed is dropped.
pub fn remap_edit(edit: &mut Value, old: &[(f64, f64)], new: &[(f64, f64)]) {
    let map = |t: f64| ms(to_kept(to_source(t, old), new));
    for key in ["captions", "zooms", "revoice", "overlays"] {
        if let Some(items) = edit.get_mut(key).and_then(Value::as_array_mut) {
            items.retain_mut(|it| match (it["start"].as_f64(), it["end"].as_f64()) {
                (Some(a), Some(b)) => {
                    let (a, b) = (map(a), map(b));
                    it["start"] = json!(a);
                    it["end"] = json!(b);
                    b - a >= 0.05
                }
                _ => true, // an overlay shown for the whole video has no times
            });
        }
    }
    if let Some(items) = edit.get_mut("sfx").and_then(Value::as_array_mut) {
        for it in items {
            if let Some(at) = it["at"].as_f64() {
                it["at"] = json!(map(at));
            }
        }
    }
}

/// Transcript segments (recording seconds) on the kept timeline the edit uses; removed speech is left out.
pub fn kept_segments(segments: &Value, trim_start: f64, cuts: &[(f64, f64)]) -> Value {
    let all = [(0.0, f64::MAX)];
    let keeps = if cuts.is_empty() { &all[..] } else { cuts };
    Value::Array(
        segments
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(|seg| {
                let a = ms(to_kept(seg["start"].as_f64()? - trim_start, keeps));
                let b = ms(to_kept(seg["end"].as_f64()? - trim_start, keeps));
                (b - a >= 0.05).then(|| json!({"start": a, "end": b, "text": seg["text"]}))
            })
            .collect(),
    )
}

/// Cleans an edit in place (cuts plus every timed item moved with them) and returns the note for the user.
pub fn clean_edit(st: &AppState, id: &str, edit: &mut Value) -> String {
    let n = |v: &Value| v.as_f64().unwrap_or(0.0);
    let (start, end) = (n(&edit["trim"]["start"]), n(&edit["trim"]["end"]));
    let mut old: Vec<(f64, f64)> = edit["cuts"].as_array().into_iter().flatten().map(|c| (n(&c[0]), n(&c[1]))).collect();
    if old.is_empty() {
        old = vec![(0.0, end - start)];
    }
    let (new, note) = apply(st, id, start, end, &old);
    if new != old {
        remap_edit(edit, &old, &new);
        edit["cuts"] = json!(new.iter().map(|(a, b)| json!([a, b])).collect::<Vec<_>>());
    }
    note
}

pub const NO_WORDS: &str = "No word timings for this recording. Transcribe it again with whisper.cpp or ElevenLabs to find filler words; long pauses can also go with Remove silence.";

/// Applies clean speech to an edit's trim and cuts. Returns the new cuts and a note for the user.
pub fn apply(st: &AppState, id: &str, start: f64, end: f64, cuts: &[(f64, f64)]) -> (Vec<(f64, f64)>, String) {
    match load_words(st, id) {
        None => (cuts.to_vec(), NO_WORDS.into()),
        Some(words) => {
            let (cuts, fillers, pauses) = clean_cuts(&words, start, end, cuts, 0.7);
            (cuts, format!("Removed {fillers} filler word{} and shortened {pauses} pause{}.",
                if fillers == 1 { "" } else { "s" }, if pauses == 1 { "" } else { "s" }))
        }
    }
}

/// POST /api/recordings/{id}/clean {edit} -> {edit, note}: the editor's edit with ums and pauses cut and its
/// timed items moved to match. A preview: nothing is rendered or saved.
pub async fn clean(State(st): State<AppState>, Path(id): Path<String>, Json(body): Json<Value>) -> AppResult<Json<Value>> {
    st.get_recording(&id)?;
    let mut edit = body.get("edit").cloned().filter(Value::is_object).ok_or_else(|| AppError::bad("Send the edit to clean"))?;
    let num = |v: &Value| v.as_f64().filter(|x| x.is_finite());
    match (num(&edit["trim"]["start"]), num(&edit["trim"]["end"])) {
        (Some(a), Some(b)) if a >= 0.0 && b > a => {}
        _ => return Err(AppError::bad("Trim start and end must be numbers, with end after start")),
    }
    let note = clean_edit(&st, &id, &mut edit);
    Ok(Json(json!({"edit": edit, "note": note})))
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn w(text: &str, start: f64, end: f64) -> Word {
        Word { start, end, text: text.into() }
    }

    #[test]
    fn fillers_become_cuts() {
        let words = [w("So", 0.0, 0.3), w("um,", 0.4, 0.8), w("hello", 0.9, 1.4)];
        let (cuts, fillers, _) = clean_cuts(&words, 0.0, 1.5, &[], 0.7);
        assert_eq!(fillers, 1);
        assert_eq!(cuts, vec![(0.0, 0.4), (0.8, 1.5)]);
    }
    #[test]
    fn long_pauses_shrink() {
        let words = [w("one", 0.0, 0.5), w("two", 3.0, 3.5)];
        let (cuts, _, pauses) = clean_cuts(&words, 0.0, 4.0, &[], 0.7);
        assert_eq!(pauses, 1);
        assert_eq!(cuts, vec![(0.0, 0.65), (2.85, 4.0)]);
    }
    #[test]
    fn clean_respects_existing_cuts() {
        // trim starts at 10 s; the user already removed 1-2 s (relative); the um sits inside the kept part
        let words = [w("hi", 10.2, 10.5), w("uh", 12.4, 12.6), w("there", 12.7, 13.0)];
        let (cuts, fillers, _) = clean_cuts(&words, 10.0, 14.0, &[(0.0, 1.0), (2.0, 4.0)], 5.0);
        assert_eq!(fillers, 1);
        assert_eq!(cuts, vec![(0.0, 1.0), (2.0, 2.4), (2.6, 4.0)]);
    }
    #[test]
    fn clean_without_words_keeps_cuts() {
        let (cuts, f, p) = clean_cuts(&[], 0.0, 5.0, &[(1.0, 3.0)], 0.7);
        assert_eq!((cuts, f, p), (vec![(1.0, 3.0)], 0, 0));
    }
    #[test]
    fn saved_words_feed_apply() {
        let (_dir, st) = crate::tests::test_state(None);
        let (same, note) = apply(&st, "r", 0.0, 2.0, &[]);
        assert!(same.is_empty() && note.contains("Transcribe it again"), "{note}");
        save_words(&st, "r", &[w("hi", 0.0, 0.3), w("um", 0.4, 0.6), w("you", 0.7, 1.0)]);
        let (cuts, note) = apply(&st, "r", 0.0, 2.0, &[]);
        assert_eq!(cuts, vec![(0.0, 0.4), (0.6, 2.0)]);
        assert!(note.contains("1 filler word "), "{note}");
    }
    #[test]
    fn clean_cuts_never_short_or_too_many() {
        let words = [w("um", 1.00, 1.30), w("a", 1.31, 1.39), w("uh", 1.39, 1.60), w("ok", 1.7, 2.0)];
        let (cuts, _, _) = clean_cuts(&words, 0.0, 3.0, &[], 0.7);
        assert!(cuts.iter().all(|(a, b)| b - a >= 0.1), "{cuts:?}");
        let many: Vec<Word> = (0..300).map(|i| w("word", i as f64 * 2.0, i as f64 * 2.0 + 0.5)).collect();
        let (cuts, _, pauses) = clean_cuts(&many, 0.0, 600.0, &[], 0.7);
        assert!(pauses > 200 && cuts.len() <= 200, "{} pieces", cuts.len());
    }
    #[test]
    fn remap_moves_timed_items_with_the_cuts() {
        // 1 s removed at 2-3 s of a 10 s clip: items after it move 1 s earlier, items inside it collapse
        let old = [(0.0, 10.0)];
        let new = [(0.0, 2.0), (3.0, 10.0)];
        let mut edit = json!({
            "captions": [{"start": 4.0, "end": 5.0, "text": "a"}, {"start": 2.2, "end": 2.8, "text": "gone"}],
            "sfx": [{"id": "pop", "at": 9.5, "volume": 1}],
            "revoice": [{"start": 1.0, "end": 6.0, "text": "x"}],
            "zooms": [], "overlays": [{"text": "t", "start": null, "end": null}]});
        remap_edit(&mut edit, &old, &new);
        assert_eq!(edit["captions"], json!([{"start": 3.0, "end": 4.0, "text": "a"}]));
        assert_eq!(edit["sfx"][0]["at"], json!(8.5));
        assert_eq!(edit["revoice"][0], json!({"start": 1.0, "end": 5.0, "text": "x"}));
        assert_eq!(edit["overlays"][0]["start"], Value::Null);
    }
    #[test]
    fn transcript_moves_to_kept_time() {
        let segs = json!([{"start": 11.0, "end": 12.0, "text": "kept"}, {"start": 12.5, "end": 13.0, "text": "cut"}, {"start": 14.0, "end": 15.0, "text": "later"}]);
        // trim starts at 10 s; keep 0-2.2 and 3.5-6 (relative)
        let out = kept_segments(&segs, 10.0, &[(0.0, 2.2), (3.5, 6.0)]);
        assert_eq!(out, json!([{"start": 1.0, "end": 2.0, "text": "kept"}, {"start": 2.7, "end": 3.7, "text": "later"}]));
    }
    #[test]
    fn whisper_full_json_gives_words() {
        let doc = json!({"transcription":[{"tokens":[
            {"text":"[_BEG_]","offsets":{"from":0,"to":0}},
            {"text":" Um","offsets":{"from":0,"to":300}},
            {"text":" hel","offsets":{"from":400,"to":600}},
            {"text":"lo","offsets":{"from":600,"to":800}},
            {"text":"[_TT_40]","offsets":{"from":800,"to":800}}]}]});
        assert_eq!(whisper_words(&doc), vec![w("Um", 0.0, 0.3), w("hello", 0.4, 0.8)]);
    }
    #[test]
    fn eleven_words_skips_spacing() {
        let words = json!([{"type":"word","text":"Hi","start":0.0,"end":0.2},{"type":"spacing","text":" ","start":0.2,"end":0.3},{"type":"word","text":"uh","start":0.3,"end":0.5}]);
        assert_eq!(eleven_words(&words), vec![w("Hi", 0.0, 0.2), w("uh", 0.3, 0.5)]);
    }
}
