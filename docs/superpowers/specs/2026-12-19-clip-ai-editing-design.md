# Clip: AI editing, speech-to-text, HyperFrames videos, and a website page — design

Date: 2026-12-19. Status: draft for the user's approval.

## Why
Clip (Rust, `~/clip-rs`, v0.1.0 released, public repo `tauseefau/clip-rs`) is a free, local screen recorder and
editor. The user wants more people to find and download it (a page on diyyourdata.com), and wants the app to do
more with AI: tidy a recording from one sentence, add captions automatically, and make short videos from scratch
with HyperFrames. It must stay free and local by default: no account, no diyyourdata server in the loop.

## Goals
1. Safe to promote: fix the review's security findings first, with tests.
2. A `/clip` page on diyyourdata.com with download buttons.
3. "Ask AI" in the editor: a sentence becomes an edit the user previews before rendering.
4. Auto-captions and transcripts: OpenAI-style speech-to-text API, or local whisper.cpp.
5. "Create video": the AI writes a HyperFrames composition, HyperFrames renders it, the MP4 joins the library.
6. Optional AI voiceover (text to speech) for created videos, through the same API.

## Non-goals
- A hosted diyyourdata AI service or accounts (a later paid tier, if ever).
- Bundling Node.js or Chromium in the download (option H2 was not chosen).
- A macOS build, code signing (both later).
- Rendering an AI edit without the user seeing a preview first.

## Anti-goals (a failure even if it works)
- The API key reaches the browser, a log, a URL or the repo.
- An AI edit changes or deletes the original recording (every edit is a new render; originals are untouched).
- Clip stops working for someone with no AI set up (every AI feature is optional and hidden or greyed out).

## Approaches considered
| Approach | Trade-off | Chosen |
|---|---|---|
| A. Bring your own model key (any OpenAI-style endpoint; Ollama free and local) | Small build, no cost to diyyourdata; quality depends on the model | **Yes** |
| B. Expose Clip as an MCP server for outside agents | No AI inside the app; users need their own agent | Later, cheap add-on |
| C. Hosted AI from diyyourdata | Easiest for users; diyyourdata pays and polices abuse | No |
| H1. Use HyperFrames only if installed (`npx hyperframes`, needs Node) | Small download; one-time Node install | **Yes** |
| H2. Bundle Node + Chromium | One click; +150–300 MB | No |
| H3. HyperFrames cloud render | Nothing to install; HeyGen account, may cost | No |
| Speech-to-text by API (OpenAI-style `/v1/audio/transcriptions`) | Easiest, same key; costs a little per minute | **Default when a key is set** |
| Speech-to-text by local whisper.cpp | Free and private; user installs `whisper-cli` and a model | **Fallback** |

## Design

### 0. Security fixes (before anything is promoted)
- Refuse any request whose `Host` is not `127.0.0.1:<port>` or `localhost:<port>` (stops DNS rebinding; confirmed
  in review: a request with `Host: evil.example` got the recordings list).
- Every non-GET request must have `Content-Type: application/json` (or the upload's real media type for the
  recording and music upload routes); otherwise 415. Keeps the existing `Sec-Fetch-Site` check.
- Add Rust tests: the security middleware (host, content type, token, cross-site), `valid_id`, colour checks,
  and building the ffmpeg filter for a known edit. There are none today.

### 1. Website page (diyyourdata-web, `~/work/diyyourdata-web`)
- New `/clip` page in the site's existing style (as `/voice-agents` and `/security` were added).
- Content: one-line pitch (free, runs on your PC, no account); screenshots (from the Clip README); feature list;
  download buttons for the Windows installer, Windows portable zip and Linux binary, linking to
  `https://github.com/tauseefau/clip-rs/releases/latest` (so the page never needs a version bump);
  the SmartScreen "More info → Run anyway" note; checksums link; bug-report contact; "AI features coming" line
  until phase 2 ships.
- Goes live only after a release that includes the security fixes (v0.1.1).

### 2. AI settings
- One "AI" settings panel: provider preset (Ollama local, OpenAI, OpenRouter, Custom), base URL, chat model,
  speech-to-text model, voice model, API key.
- Ollama preset: `http://127.0.0.1:11434/v1`, no key. Clip lists models from `/v1/models` when it can.
- The key is stored in a settings file in Clip's data folder, readable by the user only (0600 on Linux; the
  per-user AppData folder on Windows), or taken from `CLIP_AI_KEY` if set. After saving, the browser only ever sees
  "key saved"; the server calls the provider itself. "Test connection" button.
- whisper.cpp: Clip looks for `whisper-cli` on `PATH` (or a path in settings) and a model file path in settings.

### 3. Transcripts and auto-captions
- Clip extracts the audio with ffmpeg (mono, 16 kHz, compressed so an hour stays well under the API's 25 MB limit),
  then transcribes with the API if a key is set, else whisper.cpp if found, else the button explains what to set up.
- The transcript (segments with start/end times) is stored on the recording, so later edits don't re-transcribe.
- The existing stubbed "auto-captions" button and `/api/recordings/{id}/transcribe` routes start working:
  captions come from the transcript segments, mapped onto the edited timeline as manual captions are today.

### 4. Ask AI (editing by sentence)
- An "Ask AI" box in the editor. Clip sends the model: the instruction, the recording's duration, the transcript
  segments (if there is one), and the current edit as JSON; it asks for one edit back in the same JSON shape the
  renderer already takes (trim, cuts, overlays, captions, zooms, format, speed, music…).
- The server validates the reply with the renderer's existing edit parser; anything invalid is refused with a
  message, never rendered. A valid edit loads into the editor as a preview; the user can change it, undo it, or
  render it. Without a transcript, the AI still works on what it can see (duration, current edit) and says so.

### 5. Create video (HyperFrames, H1)
- Shown when Node is on `PATH` and `npx hyperframes` works; otherwise a short "install Node to enable" note.
- The user describes the video (e.g. "a 20-second intro card for my channel"). The model writes a HyperFrames
  composition into a new project folder in Clip's data folder; Clip runs the HyperFrames render with a time limit,
  no shell, and imports the MP4 into the library, where it can be stitched with recordings.
- If voiceover is on (6), the narration audio is generated first and added to the composition.

### 6. Voiceover (text to speech, optional)
- OpenAI-style `/v1/audio/speech` with the saved key. Ollama has no speech endpoint, so this needs an API key.
- Used by Create video, and as an optional narration track in the editor.

## Left to the builder
- Prompt wording; the panel and button layout; time limits; which Rust HTTP client to add for provider calls
  (the app has none today); whether a long transcript is trimmed or summarised to fit the model's context.

## Calls I made (the user can change them)
- Key in a user-only settings file, not the OS keychain (simpler, works the same on Windows and Linux).
- API first for speech-to-text, whisper.cpp as fallback (the user asked for the easiest).
- Voiceover included as optional, since "text to audio" can mean either direction.
- Website page waits for the v0.1.1 security release.
