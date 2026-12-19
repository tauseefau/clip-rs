#!/usr/bin/env bash
# Builds the Linux release binary. Requires Rust (rustup) and, at runtime, ffmpeg/ffprobe on PATH.
set -euo pipefail

ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
cd "$ROOT"

if ! command -v cargo >/dev/null 2>&1 && [ -f "$HOME/.cargo/env" ]; then
  # shellcheck disable=SC1091
  . "$HOME/.cargo/env"
fi

VERSION="$(sed -n 's/^version = "\(.*\)"/\1/p' Cargo.toml | head -1)"
cargo build --release

DIST="$ROOT/dist"
mkdir -p "$DIST"
cp "$ROOT/target/release/kinemara" "$DIST/kinemara-$VERSION-linux-x64"
echo
echo "Built: $DIST/kinemara-$VERSION-linux-x64"
echo "Run with: $DIST/kinemara-$VERSION-linux-x64"
echo "Runtime needs ffmpeg and ffprobe on PATH (or pass --ffmpeg/--ffprobe)."
