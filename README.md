# Clip (Rust)

A free, self-hosted screen recorder and video editor for creators — packaged as a single native
binary so it can be installed and run on a PC without Node.js, Docker or a separate ffmpeg install.

This is a Rust port of [Clip](https://github.com/tauseefau/clip): the original browser frontend
(recorder, library, watch/comments, editor, stitch) is embedded in the binary, and the Node/ffmpeg
backend is reimplemented in Rust. Recording and editing still happen in your browser; the app itself
is a local server on `127.0.0.1` that opens your default browser automatically.

Everything runs on your own computer: no account, no subscription, no cloud.

## Download and install

Prebuilt binaries are on the [Releases page](https://github.com/tauseefau/clip-rs/releases/latest):

| Platform | Download | Notes |
| --- | --- | --- |
| Windows x64 | [`clip-0.1.0-windows-x64-setup.exe`](https://github.com/tauseefau/clip-rs/releases/download/v0.1.0/clip-0.1.0-windows-x64-setup.exe) | Recommended. Per-user installer, no admin rights. |
| Windows x64 | [`clip-0.1.0-windows-x64-portable.zip`](https://github.com/tauseefau/clip-rs/releases/download/v0.1.0/clip-0.1.0-windows-x64-portable.zip) | Unzip and run `clip.exe`. |
| Linux x64 | [`clip-0.1.0-linux-x64`](https://github.com/tauseefau/clip-rs/releases/download/v0.1.0/clip-0.1.0-linux-x64) | Needs `ffmpeg` and `ffprobe` on `PATH`. |

Checksums: [`SHA256SUMS.txt`](https://github.com/tauseefau/clip-rs/releases/download/v0.1.0/SHA256SUMS.txt).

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

Not included in this build (the UI button and API jobs return a clear error):

- Automatic captions / speech-to-text (VoiceStudio).
- The `bin/clip` CLI and `bin/clip-mcp` MCP server.

## Run on Windows (prebuilt)

1. Download either the **installer** (`clip-0.1.0-windows-x64-setup.exe`) or the **portable zip**
   (`clip-0.1.0-windows-x64-portable.zip`).
2. Installer: run it (no admin rights needed, installs per-user). It is branded with the diyyourdata
   logo, shows the Clip version and [diyyourdata.com](https://diyyourdata.com), and includes bug-report
   contact details (`tauseef@diyyourdata.com`). Then launch **Clip** from the Start Menu or Desktop.
   Portable: unzip the folder anywhere and run `clip.exe`.
3. Your default browser opens `http://127.0.0.1:3001`. Keep the console window open while you use
   Clip; close it (or press Ctrl+C) to quit.

`ffmpeg.exe` and `ffprobe.exe` are bundled next to `clip.exe`; keep them together.

- Data lives in `%LOCALAPPDATA%\Clip` (recordings, brand assets and `clip.db`). Uninstalling does not
  delete your recordings.
- The build is not code-signed, so Windows SmartScreen may show a warning: choose **More info →
  Run anyway**.
- Recording uses the browser's screen-share picker (Chrome, Edge or Firefox on desktop).

### Command line options

```
clip [OPTIONS]

  --port <PORT>     Port to listen on (default: 3001; uses the next free port if busy)
  --data <DIR>      Folder for recordings, brand assets and the database
  --token <TOKEN>   Require a token to open the app (env: CLIP_TOKEN)
  --no-open         Do not open the browser automatically
  --ffmpeg <PATH>   Use a specific ffmpeg executable
  --ffprobe <PATH>  Use a specific ffprobe executable
  -h, --help        Show help
  -V, --version     Show the version
```

Environment variables: `CLIP_DATA`, `CLIP_TOKEN`, `PORT`, `FFMPEG`, `FFPROBE`.

Notes:

- Use `--port` if you want a specific port; without it Clip starts at 3001 and tries the next free
  ports when 3001 is taken (for example by another Clip instance).
- `--token` (or `CLIP_TOKEN`) protects the local server. The browser link opened by Clip includes
  the token once and stores it in a cookie/localStorage for later requests. Requests may also send
  `x-clip-token` or `?token=`.
- `ffmpeg`/`ffprobe` are resolved from `--ffmpeg`/`FFMPEG` (or `--ffprobe`/`FFPROBE`), then next to
  the executable, then from `PATH`. If they are missing, Clip still starts and shows a warning;
  recording works but importing/rendering fails.

## Build from source

Requirements: Rust stable (`rustup`), plus `ffmpeg` and `ffprobe` on `PATH` at runtime for Linux/macOS
development. Fonts (`fonts/`) and the web UI (`public/`) are compiled into the binary.

### Linux

```sh
./scripts/build-linux.sh
# binary: target/release/clip
```

### Windows cross-compile from Linux

The Windows build is compiled with `cargo-zigbuild` and Zig (no MSVC needed):

```sh
rustup target add x86_64-pc-windows-gnu
# Zig must be on PATH (e.g. https://ziglang.org/download or pip install ziglang)
cargo install cargo-zigbuild
./scripts/build-windows.sh
```

`build-windows.sh` compiles `clip.exe`, downloads the Windows ffmpeg essentials build if it is not
already cached, and produces in `dist/`:

- `clip-<version>-windows-x64-portable.zip` — unzip and run `clip.exe`
- `clip-<version>-windows-x64-setup.exe` — per-user NSIS installer (needs `makensis`; the script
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

Default data folders: `%LOCALAPPDATA%\Clip` (Windows), `~/Library/Application Support/Clip` (macOS),
`$XDG_DATA_HOME/clip` or `~/.local/share/clip` (Linux). Override with `--data` or `CLIP_DATA`.

## API

The HTTP API matches the original Clip server on `127.0.0.1` (default port 3001):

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
- Transcription endpoints return `503 {"error":"Auto-captions are not included in this build"}`.

## Differences from the original Node build

- Packaged as a single executable with the frontend and fonts embedded; data is stored in the OS
  app-data folder instead of the repo's `data/` folder.
- Opens the default browser on launch (disable with `--no-open`).
- Auto-captions/transcription, the CLI and the MCP server are not part of this build; the editor
  hides the auto-captions button.
- FFmpeg filter graphs, validation messages, JSON error bodies and status codes otherwise follow
  the Node server, including `trim/atrim` + `concat` cuts, two-pass `loudnorm` at −14 LUFS,
  sidechain ducking, and DejaVu fonts rendered from `data/fonts`.

## Website and bug reports

- Website: [diyyourdata.com](https://diyyourdata.com)
- Report a bug: [tauseef@diyyourdata.com](mailto:tauseef@diyyourdata.com?subject=Clip%20bug%20report)

The app footer, the Windows installer (welcome/finish pages, header, window title and shortcuts), and
the uninstall entry all show the Clip version and link back to diyyourdata.com. Installer artwork lives
in `packaging/windows/assets/` and can be regenerated with
`uv run --with pillow python3 packaging/windows/assets/make-brand-assets.py`.

## Licence

MIT (see `LICENSE`). Bundled DejaVu fonts are under their own licence (`fonts/LICENSE-DejaVu.txt`).
The Windows package bundles ffmpeg/ffprobe from the gyan.dev release essentials build (GPLv3); see
the included `LICENSE-ffmpeg.txt` in the package.
