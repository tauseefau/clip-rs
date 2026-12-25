# Kinemara — free screen recorder & video editor

Record and edit in your browser. Kinemara runs a local server on `127.0.0.1` and opens your default browser automatically. Local recording requires no account or subscription.

## Download and install

Prebuilt binaries are on the [Releases page](https://github.com/tauseefau/kinemara/releases/latest):

| Platform | Download | Notes |
| --- | --- | --- |
| Windows x64 | [`kinemara-0.3.0-windows-x64-setup.exe`](https://github.com/tauseefau/kinemara/releases/latest/download/kinemara-0.3.0-windows-x64-setup.exe) | Recommended. Per-user installer, no admin rights. |
| Windows x64 | [`kinemara-0.3.0-windows-x64-portable.zip`](https://github.com/tauseefau/kinemara/releases/latest/download/kinemara-0.3.0-windows-x64-portable.zip) | Unzip and run `kinemara.exe`. |
| Linux x64 | [`kinemara-0.3.0-linux-x64`](https://github.com/tauseefau/kinemara/releases/latest/download/kinemara-0.3.0-linux-x64) | Needs `ffmpeg` and `ffprobe` on `PATH`. |

Checksums: [`SHA256SUMS.txt`](https://github.com/tauseefau/kinemara/releases/latest/download/SHA256SUMS.txt).

Windows builds are not code-signed, so SmartScreen may show a warning the first time: choose
**More info → Run anyway**.

## What is included

- **Record** — screen + camera + microphone in the browser, with live drawing, zoom, spotlight and
  numbering baked into the take.
- **Library** — every take with duration, size, comments and deletion.
- **Watch** — share a local link, add timestamped comments, download a thumbnail with an optional
  headline, copy metadata.
- **Edit & render** — trim, cuts / remove silence, text overlays, styled captions, zooms, format
  (16:9 / 9:16 / 1:1, pad or crop), speed, loudness normalization, denoise, watermark, background
  music with sidechain ducking.
- **Export** — MP4 download (cached H.264/AAC transcode), SRT captions, YouTube metadata
  (`metadata.json` / `metadata.txt`), and a one-click upload package zip.
- **Stitch** — join two or more recordings into one clip.
- **Brand assets** — one shared watermark and music library.

## Why Kinemara?

*Kinema* is Greek for motion, the word that gave us “cinema”. The ending echoes *camera*, and the camera’s story runs through Cairo a thousand years ago. There, Ibn al-Haytham sat in a darkened room and watched light through a tiny hole paint an upside-down picture of the world on the wall. He wrote it up in his *Book of Optics*, building on the Greek optics of Euclid and Ptolemy and testing every claim by experiment. That dark room, the camera obscura, is the ancestor of every camera, including the one in your laptop. **Kinemara: moving pictures, from the first camera to yours.**

## Update alerts

When Kinemara starts it asks GitHub (at most once a day) for the latest release. If a newer version exists, every
page shows a small banner with a Download link; Dismiss hides it until the next version. Nothing about you or your
recordings is sent. Set `KINEMARA_NO_UPDATE_CHECK=1` to turn the check off.

## Code signing policy

Free code signing provided by [SignPath.io](https://signpath.io), certificate by [SignPath Foundation](https://signpath.org). We have applied for it; until it is approved, Windows builds stay unsigned.

- **What is signed:** only files built from this repository by GitHub Actions: `kinemara.exe` and the Windows installer. The bundled open-source tools (ffmpeg, whisper.cpp) are included as published by their projects and are not signed by us.
- **Committers and reviewers:** [Tauseef (tauseefau)](https://github.com/tauseefau). Changes from other contributors are reviewed before they are merged.
- **Approvers:** [Tauseef (tauseefau)](https://github.com/tauseefau) approves every signing request by hand.
- **Privacy policy:** This program will not transfer any information to other networked systems unless specifically requested by the user or the person installing or operating it. Kinemara checks GitHub once a day for a new version (turn it off with `KINEMARA_NO_UPDATE_CHECK=1`), and AI features send data only to the AI provider you choose in AI settings.

## AI features (optional)

The editor can remove filler words (um, uh) and long pauses from the transcript's word timings, add built-in sound effects, and re-voice a part of a recording with your speech provider; Ask AI can do all of these. Create lets you choose the sound (none, voiceover, music or both) and how the cards change (fade, slide, zoom or cut). Stitch can join clips with a crossfade, fade through black, slide or wipe.

Open AI settings at `/ai` to choose Ollama (free and local), OpenAI, OpenRouter, a custom provider, or a coding-agent CLI you already sign in to (Claude Code, Codex or opencode; found on Windows or in WSL, run text only). Your key stays on your PC in a user-only file in the data folder. You can also set `KINEMARA_AI_KEY` to override the saved key.

- **Auto-captions** use whisper.cpp on your PC or a speech service (VoiceStudio, ElevenLabs or any OpenAI-compatible API). The Windows installer and portable zip include whisper.cpp with the English `base.en` model, so local captions work with no setup. On Linux, see Help → Captions with whisper.cpp.
- **Voiceover** uses VoiceStudio, ElevenLabs or an OpenAI-compatible speech API.
- **Ask AI** in the editor previews an edit before you render.
- **Create video** at `/create` needs Node.js and internet access while rendering with `npx hyperframes`. Voiceover requires an API provider. Ollama does not support voiceover.

## Run on Windows (prebuilt)

1. Download either the **installer** (`kinemara-0.3.0-windows-x64-setup.exe`) or the **portable zip**
   (`kinemara-0.3.0-windows-x64-portable.zip`).
2. Installer: run it (no admin rights needed, installs per-user). It is branded with the Kinemara
   logo, shows the Kinemara version and [diyyourdata.com](https://diyyourdata.com), and includes bug-report
   contact details (`tauseef@diyyourdata.com`). Then launch **Kinemara** from the Start Menu or Desktop.
   Portable: unzip the folder anywhere and run `kinemara.exe`.
3. Your default browser opens `http://127.0.0.1:3001`. Keep the console window open while you use
   Kinemara; close it (or press Ctrl+C) to quit.

`ffmpeg.exe` and `ffprobe.exe` are bundled next to `kinemara.exe`; keep them together.

- Existing users keep `%LOCALAPPDATA%\Clip`. New data lives in `%LOCALAPPDATA%\Kinemara` (recordings, brand assets and `clip.db`). Uninstalling does not
  delete your recordings.
- The build is not code-signed, so Windows SmartScreen may show a warning: choose **More info →
  Run anyway**.
- Recording uses the browser's screen-share picker (Chrome, Edge or Firefox on desktop).

### Command line options

```
kinemara [OPTIONS]

  --port <PORT>     Port to listen on (default: 3001; uses the next free port if busy)
  --data <DIR>      Folder for recordings, brand assets and the database
  --token <TOKEN>   Require a token to open the app (env: KINEMARA_TOKEN)
  --no-open         Do not open the browser automatically
  --ffmpeg <PATH>   Use a specific ffmpeg executable
  --ffprobe <PATH>  Use a specific ffprobe executable
  -h, --help        Show help
  -V, --version     Show the version
```

Environment variables: `KINEMARA_DATA`, `KINEMARA_TOKEN`, `PORT`, `FFMPEG`, `FFPROBE`.

Notes:

- Use `--port` if you want a specific port; without it Kinemara starts at 3001 and tries the next free
  ports when 3001 is taken (for example by another Kinemara instance).
- `--token` (or `KINEMARA_TOKEN`) protects the local server. The browser link opened by Kinemara includes
  the token once and stores it in a cookie/localStorage for later requests. Requests may also send
  `x-clip-token` or `?token=`.
- `ffmpeg`/`ffprobe` are resolved from `--ffmpeg`/`FFMPEG` (or `--ffprobe`/`FFPROBE`), then next to
  the executable, then from `PATH`. If they are missing, Kinemara still starts and shows a warning;
  recording works but importing/rendering fails.

## Build from source

Requirements: Rust stable (`rustup`), plus `ffmpeg` and `ffprobe` on `PATH` at runtime for Linux/macOS
development. Fonts (`fonts/`) and the web UI (`public/`) are compiled into the binary.

### Linux

```sh
./scripts/build-linux.sh
# binary: target/release/kinemara
```

### Windows cross-compile from Linux

The Windows build is compiled with `cargo-zigbuild` and Zig (no MSVC needed):

```sh
rustup target add x86_64-pc-windows-gnu
# Zig must be on PATH (e.g. https://ziglang.org/download or pip install ziglang)
cargo install cargo-zigbuild
./scripts/build-windows.sh
```

`build-windows.sh` compiles `kinemara.exe`, downloads the Windows ffmpeg essentials build if it is not
already cached, and produces in `dist/`:

- `kinemara-<version>-windows-x64-portable.zip` — unzip and run `kinemara.exe`
- `kinemara-<version>-windows-x64-setup.exe` — per-user NSIS installer (needs `makensis`; the script
  fetches an unpacked NSIS into `.tools/` when one is not installed)

## Data folder

```
<data>/
  clip.db              SQLite database (recordings, comments, music)
  media/               recordings and renders (<id>.webm, cached <id>.mp4 / <id>.jpg)
  tmp/                 temporary render/thumbnail files
  brand/watermark.png  optional shared watermark
  brand/music/         uploaded music tracks
  fonts/               DejaVu fonts extracted from the binary
```

Kinemara keeps using an existing `Clip` folder on Windows or macOS, or `clip` on Linux, even if both folders exist. The legacy variables `CLIP_DATA`, `CLIP_TOKEN` and `CLIP_AI_KEY` work as fallbacks for their `KINEMARA_` equivalents.

Default data folders: `%LOCALAPPDATA%\Kinemara` (Windows), `~/Library/Application Support/Kinemara` (macOS),
`$XDG_DATA_HOME/kinemara` or `~/.local/share/kinemara` (Linux). Override with `--data` or `KINEMARA_DATA`.

## API

The HTTP API matches the local Kinemara server on `127.0.0.1` (default port 3001):

- `GET /api/health`
- `GET|POST /api/recordings`; `GET|PATCH|DELETE /api/recordings/{id}`
- `POST /api/recordings/{id}/comments`
- `POST /api/recordings/{id}/render`; `GET|DELETE /api/renders/{jobId}`
- `GET /api/recordings/{id}/silence`
- `GET /api/recordings/{id}/captions.srt`
- `GET /api/recordings/{id}/thumbnail.jpg` (`?t=&text=&aspect=`)
- `GET /api/recordings/{id}/metadata.json` / `metadata.txt`
- `GET /api/recordings/{id}/package.zip`
- `POST /api/stitch`
- `GET|POST|DELETE /api/brand/watermark`
- `GET|POST /api/brand/music`; `GET|DELETE /api/brand/music/{id}`
- `GET /media/{id}.webm|.mp4|.jpg`

## Differences from the original Node build

- Packaged as a single executable with the frontend and fonts embedded; data is stored in the OS
  app-data folder instead of the repo's `data/` folder.
- Opens the default browser on launch (disable with `--no-open`).
- FFmpeg filter graphs, validation messages, JSON error bodies and status codes otherwise follow
  the Node server, including `trim/atrim` + `concat` cuts, two-pass `loudnorm` at −14 LUFS,
  sidechain ducking, and DejaVu fonts rendered from `data/fonts`.

## Contributing

Kinemara is open source and contributions are welcome: bug reports, ideas, fixes and new features.
Fork the repo, make a branch, run `cargo test`, and open a pull request. See
[CONTRIBUTING.md](CONTRIBUTING.md) for the step-by-step guide, and look for issues labelled
[good first issue](https://github.com/tauseefau/kinemara/labels/good%20first%20issue) to get started.
Questions and ideas go in [Discussions](https://github.com/tauseefau/kinemara/discussions).

## Support Kinemara

Kinemara is free, with no ads and no account. If it saves you time, you can chip in any amount:
[♥ Support Kinemara](https://buy.stripe.com/cNi14n2ARaWrgnR0t77EQ01) (payment by Stripe; not a
tax-deductible donation).

## Website and bug reports

- Website: [diyyourdata.com](https://diyyourdata.com)
- Report a bug: [tauseef@diyyourdata.com](mailto:tauseef@diyyourdata.com?subject=Kinemara%20bug%20report)

The app footer, the Windows installer (welcome/finish pages, header, window title and shortcuts), and
the uninstall entry all show the Kinemara version and link back to diyyourdata.com. Installer artwork lives
in `packaging/windows/assets/` and can be regenerated with
`uv run --with pillow python3 packaging/windows/assets/make-brand-assets.py`.

## Licence

MIT (see `LICENSE`). Bundled DejaVu fonts are under their own licence (`fonts/LICENSE-DejaVu.txt`).
The Windows package bundles ffmpeg/ffprobe from the gyan.dev release essentials build (GPLv3); see
the included `LICENSE-ffmpeg.txt` in the package.
