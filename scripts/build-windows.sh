#!/usr/bin/env bash
# Cross-compiles Kinemara for Windows x64 from Linux and assembles:
#   dist/kinemara-<version>-windows-x64-portable.zip
#   dist/kinemara-<version>-windows-x64-setup.exe   (when NSIS is available)
#
# Requirements:
#   rustup target add x86_64-pc-windows-gnu
#   cargo install cargo-zigbuild
#   zig on PATH (https://ziglang.org/download or `pip install ziglang`)
#   curl, python3 (for zip handling and extracting the Windows ffmpeg build)
#   NSIS (`makensis`); if missing, the script tries `apt-get download nsis nsis-common`
#   into .tools/nsis without root.
set -euo pipefail

ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
cd "$ROOT"

if [ -f "$HOME/.cargo/env" ]; then
  # shellcheck disable=SC1091
  . "$HOME/.cargo/env"
fi

VERSION="$(sed -n 's/^version = "\(.*\)"/\1/p' Cargo.toml | head -1)"
DIST="$ROOT/dist"
CACHE="$ROOT/.cache"
FFDIR="$CACHE/ffmpeg-win"
FFMPEG_URL="https://www.gyan.dev/ffmpeg/builds/ffmpeg-release-essentials.zip"
STAGE="$DIST/windows/Kinemara"
# whisper.cpp for local captions: pinned build and model, checked by sha256
WHDIR="$CACHE/whisper-win"
WHISPER_URL="https://github.com/ggml-org/whisper.cpp/releases/download/b5907/whisper-bin-x64.zip"
WHISPER_SHA="ecca07b277d943e9b9f4712856a144b857271a6b333104e511e1988e80db582b"
WHISPER_MODEL_URL="https://huggingface.co/ggerganov/whisper.cpp/resolve/main/ggml-base.en.bin"
WHISPER_MODEL_SHA="a03779c86df3323075f5e796cb2ce5029f00ec8869eee3fdfb897afe36c6d002"
PORTABLE="$DIST/kinemara-${VERSION}-windows-x64-portable.zip"
INSTALLER="$DIST/kinemara-${VERSION}-windows-x64-setup.exe"

die() { echo "error: $*" >&2; exit 1; }

command -v cargo >/dev/null 2>&1 || die "cargo not found (install Rust from https://rustup.rs)"
command -v zig >/dev/null 2>&1 || die "zig not found on PATH (install Zig or run: pip install ziglang)"
command -v python3 >/dev/null 2>&1 || die "python3 not found"
command -v cargo-zigbuild >/dev/null 2>&1 || die "cargo-zigbuild not found (run: cargo install cargo-zigbuild)"
if command -v rustup >/dev/null 2>&1; then
  rustup target list --installed 2>/dev/null | grep -qx 'x86_64-pc-windows-gnu' \
    || die "Rust target x86_64-pc-windows-gnu is not installed (run: rustup target add x86_64-pc-windows-gnu)"
fi

echo "==> Building kinemara.exe (release, x86_64-pc-windows-gnu)"
cargo zigbuild --release --target x86_64-pc-windows-gnu
KINEMARA_EXE="$ROOT/target/x86_64-pc-windows-gnu/release/kinemara.exe"
[ -f "$KINEMARA_EXE" ] || die "build finished without $KINEMARA_EXE"

# --- Windows ffmpeg/ffprobe -------------------------------------------------
if [ ! -f "$FFDIR/ffmpeg.exe" ] || [ ! -f "$FFDIR/ffprobe.exe" ]; then
  echo "==> Downloading Windows ffmpeg (gyan.dev release essentials)"
  mkdir -p "$FFDIR"
  TMP="$(mktemp -d)"
  trap 'rm -rf "$TMP"' EXIT
  curl -fL --retry 3 -o "$TMP/ffmpeg.zip" "$FFMPEG_URL"
  python3 - "$TMP/ffmpeg.zip" "$TMP/unpacked" "$FFDIR" <<'PY'
import os, shutil, sys, zipfile
archive, out, dest = sys.argv[1], sys.argv[2], sys.argv[3]
with zipfile.ZipFile(archive) as z:
    z.extractall(out)
found = {}
license_file = None
for base, _dirs, files in os.walk(out):
    for name in files:
        low = name.lower()
        path = os.path.join(base, name)
        if low == "ffmpeg.exe":
            found["ffmpeg.exe"] = path
        elif low == "ffprobe.exe":
            found["ffprobe.exe"] = path
        elif low in ("license", "license.txt") and license_file is None:
            license_file = path
for name in ("ffmpeg.exe", "ffprobe.exe"):
    if name not in found:
        sys.exit(f"{name} missing in the downloaded archive")
    shutil.copyfile(found[name], os.path.join(dest, name))
if license_file:
    shutil.copyfile(license_file, os.path.join(dest, "LICENSE-ffmpeg.txt"))
PY
  rm -rf "$TMP"
  trap - EXIT
fi
[ -f "$FFDIR/ffmpeg.exe" ] && [ -f "$FFDIR/ffprobe.exe" ] || die "ffmpeg.exe/ffprobe.exe missing in $FFDIR"

# --- Windows whisper.cpp ------------------------------------------------------
fetch_checked() { # url sha256 dest
  [ -f "$3" ] && echo "$2  $3" | sha256sum -c --status && return 0
  curl -fL --retry 3 -o "$3.part" "$1"
  echo "$2  $3.part" | sha256sum -c --status || die "checksum mismatch for $1"
  mv "$3.part" "$3"
}
mkdir -p "$WHDIR"
echo "==> Fetching whisper.cpp (Windows CPU build) and the base.en model"
fetch_checked "$WHISPER_URL" "$WHISPER_SHA" "$WHDIR/whisper-bin-x64.zip"
fetch_checked "$WHISPER_MODEL_URL" "$WHISPER_MODEL_SHA" "$WHDIR/ggml-base.en.bin"

# --- Stage the package folder ----------------------------------------------
echo "==> Staging $STAGE"
rm -rf "$STAGE"
mkdir -p "$STAGE"
cp "$KINEMARA_EXE" "$STAGE/kinemara.exe"
cp "$FFDIR/ffmpeg.exe" "$FFDIR/ffprobe.exe" "$STAGE/"
cp "$ROOT/packaging/windows/README.txt" "$STAGE/README.txt"
sed -i "s/{{VERSION}}/$VERSION/g" "$STAGE/README.txt"
cp "$ROOT/packaging/windows/assets/kinemara.ico" "$STAGE/kinemara.ico"
cp "$ROOT/LICENSE" "$STAGE/LICENSE"
# whisper-cli.exe plus the DLLs it loads; the demo and test programs are left out
mkdir -p "$STAGE/whisper"
python3 - "$WHDIR/whisper-bin-x64.zip" "$STAGE/whisper" <<'PY'
import fnmatch, os, sys, zipfile
keep = ["whisper-cli.exe", "whisper.dll", "ggml.dll", "ggml-base.dll", "ggml-cpu-*.dll"]
with zipfile.ZipFile(sys.argv[1]) as z:
    for info in z.infolist():
        name = os.path.basename(info.filename)
        if any(fnmatch.fnmatch(name, k) for k in keep):
            with open(os.path.join(sys.argv[2], name), "wb") as out:
                out.write(z.read(info))
for need in ("whisper-cli.exe", "whisper.dll", "ggml.dll", "ggml-base.dll"):
    if not os.path.isfile(os.path.join(sys.argv[2], need)):
        sys.exit(f"{need} missing in the whisper.cpp archive")
PY
cp "$WHDIR/ggml-base.en.bin" "$STAGE/whisper/"
cat > "$STAGE/whisper/LICENSE-whisper.txt" <<'EOF'
whisper-cli.exe and the DLLs in this folder are from whisper.cpp build b5907
(https://github.com/ggml-org/whisper.cpp), MIT License, Copyright (c) 2023-2026 The ggml authors.
ggml-base.en.bin is the OpenAI Whisper base.en model converted by the whisper.cpp project
(https://huggingface.co/ggerganov/whisper.cpp), MIT License, Copyright (c) 2022 OpenAI.
EOF
if [ -f "$FFDIR/LICENSE-ffmpeg.txt" ]; then
  cp "$FFDIR/LICENSE-ffmpeg.txt" "$STAGE/LICENSE-ffmpeg.txt"
  cat >> "$STAGE/LICENSE-ffmpeg.txt" <<'EOF'

---
ffmpeg.exe and ffprobe.exe in this folder are from the gyan.dev "release essentials" Windows build
(https://www.gyan.dev/ffmpeg/builds/), licensed under the GNU General Public License v3 (or later).
Corresponding source: https://github.com/GyanD/codexffmpeg and https://ffmpeg.org/download.html
EOF
else
  cat > "$STAGE/LICENSE-ffmpeg.txt" <<'EOF'
ffmpeg.exe and ffprobe.exe are from the gyan.dev "release essentials" Windows build of FFmpeg
(https://www.gyan.dev/ffmpeg/builds/), licensed under the GNU General Public License v3 (or later).
Corresponding source: https://github.com/GyanD/codexffmpeg and https://ffmpeg.org/download.html
EOF
fi

# --- Portable zip -----------------------------------------------------------
echo "==> Creating portable zip"
rm -f "$PORTABLE"
python3 - "$STAGE" "$PORTABLE" <<'PY'
import os, sys, zipfile
stage, out = sys.argv[1], sys.argv[2]
parent = os.path.dirname(stage)
root = os.path.basename(stage)
with zipfile.ZipFile(out, "w", zipfile.ZIP_DEFLATED, compresslevel=6) as z:
    for base, _dirs, files in os.walk(stage):
        for name in sorted(files):
            path = os.path.join(base, name)
            arc = os.path.join("Kinemara", os.path.relpath(path, stage))
            z.write(path, arc)
PY
echo "    $PORTABLE"

# --- NSIS installer ---------------------------------------------------------
find_makensis() {
  if command -v makensis >/dev/null 2>&1; then
    command -v makensis
    return 0
  fi
  if [ -x "$ROOT/.tools/nsis/usr/bin/makensis" ]; then
    echo "$ROOT/.tools/nsis/usr/bin/makensis"
    return 0
  fi
  return 1
}

if ! MAKENSIS="$(find_makensis)"; then
  if command -v apt-get >/dev/null 2>&1 && command -v dpkg-deb >/dev/null 2>&1; then
    echo "==> Fetching NSIS into .tools/nsis (no root needed)"
    TOOLS="$ROOT/.tools/nsis"
    mkdir -p "$ROOT/.tools/debs" "$TOOLS"
    (
      cd "$ROOT/.tools/debs"
      apt-get download nsis nsis-common >/dev/null 2>&1 || exit 1
      for deb in nsis_*.deb nsis-common_*.deb; do
        [ -f "$deb" ] || continue
        dpkg-deb -x "$deb" "$TOOLS"
      done
    ) || true
    MAKENSIS="$(find_makensis || true)"
  fi
fi

if [ -n "${MAKENSIS:-}" ] && [ -x "$MAKENSIS" ]; then
  echo "==> Building Windows installer"
  if [ -d "$ROOT/.tools/nsis/usr/share/nsis" ]; then
    NSISDIR="$ROOT/.tools/nsis/usr/share/nsis"
    export NSISDIR
  fi
  rm -f "$INSTALLER"
  "$MAKENSIS" -V2 -DVERSION="$VERSION" -DSOURCE_DIR="$STAGE" -DOUT_FILE="$INSTALLER" \
    -DASSETS_DIR="$ROOT/packaging/windows/assets" \
    "$ROOT/packaging/windows/installer.nsi"
  echo "    $INSTALLER"
else
  echo "warning: makensis not available; skipped the installer." >&2
  echo "         Install NSIS (e.g. apt install nsis) or run this script where apt-get download works." >&2
fi

echo
echo "Windows artifacts are in $DIST/"
ls -lh "$DIST" | sed 's/^/    /'
