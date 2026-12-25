# AI audio + sound effects Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: superpowers:executing-plans. Steps use checkbox syntax.

**Goal:** clean speech, sound effects and re-voice in Kinemara's edit + Ask AI. **Spec:** `docs/superpowers/specs/2026-12-25-ai-audio-sfx-design.md`
**Tech:** Rust (axum, ffmpeg filter graphs), plain JS pages. Build `~/.cargo/bin/cargo`. Branch `create-sound` (carries the Sound choice).

## Global Constraints
- Edits stay previews until the user renders. New edit fields: `sfx`, `revoice` (validated in `check_edit`), `cleanSpeech` (Ask AI only, never stored).
- Fillers: um, uh, er, erm, ah, hmm, mm, uhm (case-insensitive, punctuation stripped). Pause limit 0.7 s, keep 0.15 s either side of speech.
- Limits: sfx max 50, volume 0-2; revoice max 20, text max 1000 chars, speed-up max 1.25x.

## Review Focus
1. A recording with no word file → button says to transcribe again; cleanSpeech from Ask AI falls back to silence-based cuts, never errors. (Task 1 test `clean_without_words_uses_silences`)
2. Cuts from cleaning intersect the user's existing trim/cuts, never re-add removed parts. (Task 1 `clean_respects_existing_cuts`)
3. An sfx `at` past the end of the kept timeline is rejected with a clear message. (Task 2 `sfx_past_end_rejected`)
4. Re-voice without a speech API → 503 before any render work. (Task 3 `revoice_needs_speech_api`)
5. Re-voice speech longer than its range → sped up ≤1.25x then cut; never shifts later audio. (Task 3 `revoice_filter_fits_range`)

### Task 1: word timings + clean speech
Files: `src/transcribe.rs` (whisper `-ojf`, keep words; ElevenLabs words), `src/clean.rs` (new: `pub fn clean_cuts(words:&[Word], silences:&[(f64,f64)], start:f64, end:f64, cuts:&[(f64,f64)], pause:f64) -> Vec<(f64,f64)>`, `pub struct Word{start,end,text}`, `pub fn load_words(st,id)->Option<Vec<Word>>`), `src/main.rs` route `POST /api/recordings/{id}/clean` → `{cuts, removed_fillers, removed_pauses, note}`, `src/ai.rs` ai_edit handles `cleanSpeech`, `public/edit.html` button.
Tests: `fillers_become_cuts`, `long_pauses_shrink`, `clean_respects_existing_cuts`, `clean_without_words_uses_silences`, `whisper_full_json_gives_words`.

### Task 2: sound effects
Files: `scripts/make-sfx.sh`, `public/sfx/*.mp3` (embedded), `src/render.rs` (validate `sfx`, write embedded file to `<data>/sfx/` on use, `adelay`+`amix` into final audio before loudnorm), `src/ai.rs` prompt lists ids, `public/edit.html` picker + list, route `GET /api/sfx` → ids.
Tests: `sfx_validates_ids_and_times`, `sfx_past_end_rejected`, `render_with_sfx_has_audio` (real ffmpeg).

### Task 3: re-voice
Files: `src/render.rs` (validate `revoice`; mute ranges with `volume=enable='between(t,a,b)':volume=0`; speech clips via `ai::speech` cached in `<data>/revoice/<hash>.mp3`; `atempo` ≤1.25, `atrim`, `adelay`, `amix`), `src/ai.rs` prompt, `public/edit.html` list with remove.
Tests: `revoice_validates`, `revoice_needs_speech_api`, `revoice_filter_fits_range`, `render_with_revoice` (mock speech server).

### Task 4: docs, live check, release prep
Help + README sections, bump 0.2.9, Windows build, live check in a test copy (clean on the test clip, sfx render, Ask AI with Claude Code), full suite. Release only after the user says go.
