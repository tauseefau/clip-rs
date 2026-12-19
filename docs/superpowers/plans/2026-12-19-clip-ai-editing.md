# Clip AI editing Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** Make Clip safe to promote, give it a download page on diyyourdata.com, then add optional AI: settings,
transcripts and auto-captions, "Ask AI" edits, HyperFrames "Create video", and voiceover.

**Architecture:** Clip stays a local axum server on 127.0.0.1 with the browser UI embedded. New server modules
(`ai.rs`, `transcribe.rs`, `create.rs`) call an OpenAI-style provider (or Ollama, whisper.cpp, `npx hyperframes`)
from the server only; the browser never sees the key. AI output is always validated by Clip's existing edit
parser and shown as a preview; originals are never changed.

**Tech Stack:** Rust 2021, axum 0.8, tokio, rusqlite, ffmpeg/ffprobe; new: `reqwest` (rustls, json, multipart) for
provider calls; dev: `tower` (`ServiceExt::oneshot`) and `tempfile` for tests. Website: static HTML in
`~/work/diyyourdata-web`.

**Spec:** `docs/superpowers/specs/2026-12-19-clip-ai-editing-design.md`

## Global Constraints
- The API key never reaches the browser, a log line, a URL or the repo. `GET` settings returns `has_key: bool` only.
- Every AI feature is optional: with no AI set up, Clip works exactly as v0.1.0 and AI buttons explain what to set.
- An AI edit never renders without the user's click and never changes or deletes the original recording.
- Clip listens on 127.0.0.1 only. No shell for any subprocess (`Command` with args).
- The repo `tauseefau/clip-rs` is **public**: stage files by name (never `git add -A` / `.`), never commit keys,
  never push or tag without the user's say-so.
- Run `cargo test --release` before every commit (needs `PATH=$HOME/.cargo/bin:$PATH`).

## Review Focus
1. Provider unreachable, slow or returning 401 → a clear message within the time limit, never a hang (Task 5 test).
2. Model replies with fenced or chatty JSON, or JSON that fails the edit parser → extract the first JSON object or
   refuse with the parser's message; never render (Task 7 test).
3. A recording with no audio track → transcribe says "This recording has no audio" (Task 6 test).
4. A very long transcript → the prompt is capped at 60,000 characters of segments and the reply says it was cut
   (Task 7 test).
5. Switching to the Ollama preset with a key saved → no `Authorization` header is sent to Ollama (Task 5 test).

## Who does each batch
| Batch | Tasks | Tool | Claude's part |
|---|---|---|---|
| B1 | 1, 2 | Codex | review; then ask the user before tagging v0.1.1 (Task 3) |
| B2 | 4 | opencode | review; ask before deploying the site |
| B3 | 5 | Codex | review (security of key handling) |
| B4 | 6 | Codex | review |
| B5 | 7 | Codex | review |
| B6 | 8, 9 | Codex | review |
| B7 | 10 | opencode | review |
| — | 11 | Hermes | set up once after B2 deploys |

After each batch: report what it used (Codex `/status`, opencode refusals, OpenRouter balance for Hermes,
Claude `/usage`) and wait for the user's go. Telegram the user a one-line batch result.

---

### Task 1: Host and content-type checks, router testable

**Files:**
- Modify: `src/main.rs` (`security` ≈ line 335; router built ≈ 744-777), `Cargo.toml` (`[dev-dependencies]`)
- Test: `src/main.rs` `#[cfg(test)] mod tests`

**Interfaces:**
- Produces: `pub fn build_router(state: AppState) -> Router` (the router now built inline in `main`); the `security`
  middleware reads the bound port from `AppState` (add `pub port: u16` to `Inner`).

- [ ] **Step 1: Failing tests** (`oneshot` against `build_router` with a temp data dir):
  - `host_other_than_localhost_is_refused`: `GET /api/recordings` with `Host: evil.example:<port>` → 403.
  - `localhost_hosts_are_allowed`: `Host: 127.0.0.1:<port>` and `Host: localhost:<port>` → 200.
  - `post_without_json_is_415`: `POST /api/stitch`, `Content-Type: text/plain` → 415.
  - `uploads_keep_their_media_types`: `POST /api/recordings` with `video/webm`, `/api/brand/watermark` with
    `image/png`, `/api/brand/music` with `audio/mpeg` are not 415.
  - `cross_site_post_is_403` (existing behaviour) and `wrong_token_is_401` with `--token` set.
- [ ] **Step 2:** `cargo test --release` → the new tests fail.
- [ ] **Step 3:** In `security`: refuse (403 "Wrong host") when `Host` is not `127.0.0.1:<port>` or
  `localhost:<port>`; for `POST` only, require `application/json` except the three upload routes, which need
  `video/*`, `image/*`, `audio/*` respectively (415 otherwise). DELETE needs no body check.
- [ ] **Step 4:** `cargo test --release` → all pass. Also run the app and confirm the editor still saves and
  renders (check every `fetch` POST in `public/*.html` sets `application/json`).
- [ ] **Step 5:** commit `fix: refuse foreign Host headers and non-JSON posts`.

### Task 2: First tests for ids, colours and the render filter

**Files:** Test: `src/render.rs`, `src/util.rs` `#[cfg(test)]`.

- [ ] Tests: `valid_id` accepts `abc-123`, refuses `""`, `../x`, `A`; `is_color` accepts `#ffffff` and the names
  it accepts today, refuses `red:x`, `white,drawbox`; `drawtext` for a fixed `Overlay` contains `textfile=` and
  `expansion=none` and no raw overlay text; `validate_edit` refuses a cut outside the trim.
- [ ] These pin current behaviour (no RED expected); run, all pass; commit `test: pin ids, colours, filters`.

### Task 3: Release v0.1.1 (Claude, after the user says yes)
- [ ] Bump `Cargo.toml` to `0.1.1`, update README download names, commit, tag `v0.1.1`, push the tag (CI in
  `.github/workflows/release.yml` builds the assets). Check the release page lists all files and `SHA256SUMS.txt`.

### Task 4: `/clip` page on diyyourdata.com

**Files:** Create `~/work/diyyourdata-web/clip.html`; modify `sitemap.xml`, `llms.txt`, and the nav/footer in
`index.html` where `/security` and `/voice-agents` are linked; nginx only if `/security` needed a rule (copy it).

- [ ] Copy `security.html`'s layout, head tags (title, description, canonical, OG) and styles. Content from the
  spec §1: pitch, 3–4 screenshots (from the Clip README images, into `assets/clip/`), feature list, three download
  buttons for the Windows installer, Windows portable zip and Linux binary, linking to
  `https://github.com/tauseefau/clip-rs/releases/latest` (file names carry the version, so link the latest
  release page, or the exact v0.1.1 files if the user prefers direct downloads); SmartScreen note; checksums link;
  bug contact `tauseef@diyyourdata.com`; "AI editing coming soon" line.
- [ ] Check: open the page locally, every link resolves (HTTP 200/302), no console errors, mobile width 390 px.
- [ ] Commit in diyyourdata-web. Deploy only after the user says yes.

### Task 5: AI settings

**Files:** Create `src/ai.rs`, `public/ai.html`; modify `src/main.rs` (routes; `page_for_path` `/ai` →
`/ai.html`), `Cargo.toml` (`reqwest = { version = "0.12", default-features = false, features = ["json",
"multipart", "rustls-tls"] }`); add an "AI" link next to Library in each page's nav.

**Interfaces:**
- `pub struct AiSettings { preset, base_url, chat_model, stt_model, tts_model, voice, whisper_cli, whisper_model }`
  (all `String`), saved as `ai.json` in the data folder; the key saved separately in `ai-key` (mode 0600 on unix)
  or taken from env `CLIP_AI_KEY`.
- `pub fn load(st: &AppState) -> AiSettings`, `pub fn key(st: &AppState) -> Option<String>`,
  `pub async fn chat(st: &AppState, messages: Vec<Value>) -> AppResult<String>` (POST `{base_url}/chat/completions`,
  timeout 120 s, `Authorization: Bearer` only when a key exists and the preset is not `ollama`).
- Routes: `GET /api/ai/settings` → settings + `has_key`; `POST /api/ai/settings` (body may carry `key`; empty string
  clears it); `POST /api/ai/test` → `{ok, detail}`; `GET /api/ai/models` → model ids from `{base_url}/models`.
- Presets: `ollama` `http://127.0.0.1:11434/v1`; `openai` `https://api.openai.com/v1`; `openrouter`
  `https://openrouter.ai/api/v1`; `custom`.

- [ ] Tests (a tiny axum mock provider on a random port): `settings_never_return_the_key`;
  `key_file_is_user_only` (unix 0600); `ollama_preset_sends_no_authorization` (Review Focus 5);
  `unreachable_provider_is_a_clear_error` (closed port → 502 "Could not reach …"); `provider_401_says_check_key`.
- [ ] RED, implement, GREEN; check `ai.html` by hand: save, then test connection against local Ollama if running.
- [ ] Commit `feat: AI provider settings`.

### Task 6: Transcripts and auto-captions

**Files:** Create `src/transcribe.rs`; modify `src/state.rs` (add a `transcript TEXT` column if missing, as the
Node app did), `src/main.rs` (replace the three `transcribe_stub` routes), `public/edit.html` (an "Auto captions"
button in the Captions panel).

**Interfaces:**
- Same contract as the Node app (`~/clip/server.js` ≈ 915-1200): `POST /api/recordings/{id}/transcribe`
  (`{force?}`) → `{segments, cached:true}` when stored, else `{job}`; `GET /api/transcribe/{job}` → job status with
  `segments` when done; `GET /api/recordings/{id}/transcript` → `{segments}` or 404.
- Segments: `[{ "start": f64, "end": f64, "text": String }]`, stored as JSON on the recording.
- API backend: `POST {base_url}/audio/transcriptions` multipart (`file`, `model` = stt_model,
  `response_format=verbose_json`); audio from ffmpeg `-vn -ac 1 -ar 16000 -c:a libopus -b:a 16k` (.ogg).
- whisper.cpp backend: 16 kHz mono WAV, `whisper-cli -m <model> -f <wav> -oj -of <out>`; segments from
  `transcription[].offsets.from/to` (ms) and `.text`.
- Choice: API when a key is set and the preset is not `ollama` (Ollama has no transcription); else whisper.cpp
  when both paths exist; else 503 "Set up speech-to-text in AI settings".

- [ ] Tests: `no_audio_track_says_so` (Review Focus 3; video-only fixture from ffmpeg `lavfi`);
  `stored_transcript_is_returned_without_a_job`; `api_backend_parses_verbose_json` (mock provider);
  `whisper_json_parses_offsets` (unit test on a sample JSON string); `no_backend_is_503_with_help`.
- [ ] Editor: the button transcribes, polls the job, and fills caption rows from the segments, mapped onto the
  edited timeline the way manual captions already are.
- [ ] Commit `feat: transcripts and auto-captions`.

### Task 7: Ask AI edits

**Files:** Modify `src/render.rs` (expose `pub fn check_edit(st: &AppState, payload: &Value) -> AppResult<Value>`
wrapping `validate_edit` and returning the normalised edit JSON it already builds ≈ line 463), `src/ai.rs`
(`ai_edit` handler), `src/main.rs` (route), `public/edit.html` ("Ask AI" box above the panels).

**Interfaces:**
- `POST /api/recordings/{id}/ai-edit` `{instruction: String, edit: Value}` → `{edit: Value, note: String}`.
- Prompt: system text describes the edit JSON fields (from `check_edit`'s output shape) and says "reply with one
  JSON object only"; user content = instruction, duration, current edit, transcript segments (capped at 60,000
  characters; `note` says "transcript cut to fit" when capped).
- Reply: take the first top-level JSON object (strip ``` fences); run `check_edit`; on failure 422 with the
  parser's message.

- [ ] Tests (mock provider): `fenced_json_reply_is_accepted`; `invalid_edit_reply_is_422_with_reason`
  (Review Focus 2); `long_transcript_is_capped_and_noted` (Review Focus 4); `no_ai_set_up_is_503_with_help`.
- [ ] Editor: the returned edit loads into the form as unsaved changes (reuse the code that restores a saved edit),
  with an "Undo AI edit" button; nothing renders until the user clicks Render.
- [ ] Commit `feat: Ask AI edits`.

### Task 8: Create video with HyperFrames (H1)

**Files:** Create `src/create.rs`, `public/create.html` (page `/create`); modify `src/main.rs`, `src/media.rs`
(`pub async fn import_mp4(st: &AppState, path: &Path, title: &str) -> AppResult<Recording>`).

**Interfaces:**
- `GET /api/create/available` → `{available: bool, detail}`: true when `node --version` and
  `npx --yes hyperframes --version` both succeed (cached for the run).
- `POST /api/create` `{prompt, seconds (5..=120), aspect ("16:9"|"9:16"|"1:1"), voiceover: bool}` → `{job}`;
  `GET /api/create/{job}` → status, then `{recording_id}`.
- The model returns one HyperFrames composition HTML (≤ 200 KB), written to `<data>/projects/<job>/index.html`;
  rendered with `npx --yes hyperframes render` (exact flags from `npx hyperframes --help`), time limit 10 min;
  the MP4 is imported with `import_mp4`.

- [ ] Tests: `unavailable_without_node_explains` (PATH without node); `oversized_composition_is_refused`;
  `render_timeout_reports_failure` (a fake `npx` script on PATH that sleeps).
- [ ] Manual check on this PC: create a 10-second 16:9 title card; it appears in the Library and plays.
- [ ] Commit `feat: create videos with HyperFrames`.

### Task 9: Voiceover

**Files:** Modify `src/ai.rs` (`speech`), `src/main.rs`, `src/create.rs` (narration when `voiceover`),
`public/edit.html` ("Add voiceover" in the Music panel).

**Interfaces:** `POST /api/ai/speech` `{text (≤ 4,000 chars), voice?}` → saves an MP3 into the music library and
returns its item (same shape as `GET /api/brand/music`). Uses `{base_url}/audio/speech` with `tts_model`; preset
`ollama` → 503 "Voiceover needs an API provider".

- [ ] Tests: `ollama_has_no_voiceover`; `speech_saved_to_music_library` (mock returns bytes); `text_too_long_400`.
- [ ] Commit `feat: AI voiceover`.

### Task 10: Docs and site update for AI
- [ ] README: AI section (presets, where the key is kept, whisper.cpp setup, HyperFrames needs Node).
- [ ] `clip.html`: replace "coming soon" with the AI features. Commit both; release v0.2.0 only after the user says
  yes (as in Task 3).

### Task 11: Hermes watcher (after the site is live)
- [ ] One Hermes cron, daily: HEAD each download link on `https://diyyourdata.com/clip` and the GitHub latest
  release; Telegram only when one fails. The check itself needs no LLM call.

---

## Phase 2 (2026-12-19, approved): speech provider, VoiceStudio, whisper.cpp download, help page, video templates

Batches: S1 = Tasks 12 + 13, S2 = Task 14, S3 = Task 15, each by Codex, reviewed by Claude, released together as v0.3.0.

### Task 12: Separate speech provider (VoiceStudio preset)
- AI settings get a "Speech" section: `speech_preset` = `same` (default, today's behaviour) | `voicestudio` |
  `whisper` | `custom`; `speech_base_url`; `speech_stt_model` (default `whisper-1`); `speech_tts_model` (default
  `tts-1`); `speech_voice` (default `alloy`). VoiceStudio default URL `http://127.0.0.1:3000/v1`.
- Its key lives in `<data>/ai-speech-key` (0600 on unix) or env `KINEMARA_SPEECH_KEY`; never returned (`has_speech_key`).
- Transcription and voiceover use the speech provider when it is not `same`; chat (Ask AI, Create) keeps the chat
  provider. `whisper` = local whisper.cpp for captions; voiceover then says it needs a speech API.
- `POST /api/ai/speech-test` → `{ok, detail}`: lists `/models` and, if `speech_tts_model` is set, nothing else
  (no audio is generated on test).
- Verified against real VoiceStudio 0.5.7: `/v1/audio/transcriptions` with `response_format=verbose_json` returns
  `segments[{start,end,text}]`; `/v1/audio/speech` `{model:"tts-1",input,voice:"alloy"}` returns `audio/mpeg`.
- Tests (mock provider): speech key never returned; transcription goes to the speech provider and chat to the chat
  provider; `whisper` preset blocks voiceover with a clear 503; Ollama chat + VoiceStudio speech works together.

### Task 13: Help page `/help`
- `public/help.html`, nav link "Help" (last). Sections: Getting started; AI settings (Ollama free/local, cloud keys
  and what is sent); Captions with VoiceStudio; Captions with whisper.cpp; Voiceover; Create video (needs Node.js +
  internet while rendering); Updates; Troubleshooting (port in use → Kinemara picks the next port; SmartScreen).
- VoiceStudio setup (Docker, NVIDIA GPU optional — drop `--gpus all` for CPU):
  `docker run -d --name voicestudio --restart unless-stopped --gpus all -p 3000:3900 -e OMNIVOICE_API_KEY=<a long
  random key you choose> -v <a folder for its data>:/app/data ghcr.io/debpalash/voicestudio:latest`
  then in Kinemara → AI → Speech: VoiceStudio, URL `http://127.0.0.1:3000/v1`, API key = the same key, Test speech.
  (Health check without a key: `http://127.0.0.1:3000/health`.)

### Task 14: One-click whisper.cpp (Windows)
- `POST /api/ai/whisper/install` → job: download the latest official Windows x64 build from
  `https://github.com/ggml-org/whisper.cpp/releases/latest` (asset name containing `bin-x64` .zip), unzip into
  `<data>/whisper/`, download `ggml-base.en.bin` from
  `https://huggingface.co/ggerganov/whisper.cpp/resolve/main/ggml-base.en.bin` into `<data>/whisper/models/`,
  then set `whisper_cli` (the `whisper-cli.exe` found in the unzipped tree) and `whisper_model`. Progress via
  `GET /api/ai/whisper/install/{job}`. Downloads only over https, size limits (zip ≤ 200 MB, model ≤ 400 MB), temp
  file then rename. On Linux/macOS the button is replaced by install instructions.
- Tests: picks the right asset from a sample GitHub release JSON; refuses oversized/http URLs; settings updated after
  a mocked install.

### Task 15: Create video templates
- The user picks a template on `/create` from cards with a preview image; the model still returns the same scene JSON.
- Templates (id: look): `clean` (today's centred title + subtitle, fades); `bold` (huge heavy text on an animated
  accent gradient, scale-in); `kinetic` (words pop in one by one); `lowerthird` (news-style bar bottom-left with title
  and subtitle, subtle background); `quote` (large quotation mark, serif italic text, subtitle as attribution);
  `light` (white background, dark text, slide-up — ignores the model's dark colours); `list` (numbered "1. / 2. /
  3." points, one scene per point).
- All text HTML-escaped; colours hex-validated; same aspect sizes; same render path. Preview images: render each
  template once with sample scenes and ship `public/templates/<id>.png` (16:9, small JPEG/PNG ≤ 80 KB each).
- Tests: every template id builds valid HTML containing each scene's escaped text; unknown template → 400.

### Task 16: ElevenLabs speech provider (batch S4, after S3; added 2026-12-19)
- New `speech_preset` value `elevenlabs` (base `https://api.elevenlabs.io/v1`, key header `xi-api-key`, stored like the
  other speech key). Not OpenAI-compatible, so add a small adapter in the speech module; confirm each call against
  https://elevenlabs.io/docs/api-reference before coding:
  - Voiceover: `POST {base}/text-to-speech/{voice_id}` JSON `{text, model_id}` (default model `eleven_multilingual_v2`)
    → `audio/mpeg`. `speech_voice` holds the ElevenLabs voice id.
  - Captions: `POST {base}/speech-to-text` multipart `file`, `model_id=scribe_v1` → `words[{text,start,end,type}]`;
    keep `type == "word"`, group into caption segments (break at sentence end, a gap > 0.8 s, or ~42 characters).
  - Voices: `GET {base}/voices` → `voices[{voice_id,name}]`; the AI page shows a voice dropdown when ElevenLabs is chosen.
  - Speech test: `GET {base}/voices` with the key (no audio generated); 401 → "Check your ElevenLabs API key".
- Help page: an "ElevenLabs" section (paid service, free tier with monthly limits; get a key at
  elevenlabs.io → Profile → API keys; what is sent: the audio for captions, the text for voiceover).
- Tests (mock server): words grouped into segments correctly; `xi-api-key` sent, never returned; voice list parsed;
  voiceover saved to the music library.
