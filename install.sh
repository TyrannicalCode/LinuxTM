#!/bin/sh
# Build LinuxTM and install it for the current user (no root needed).
set -e
cd "$(dirname "$0")"
cargo build --release
BIN="${XDG_BIN_HOME:-$HOME/.local/bin}"
DATA="${XDG_DATA_HOME:-$HOME/.local/share}"
mkdir -p "$BIN" "$DATA/applications" "$DATA/icons/hicolor/scalable/apps"
install -m 755 target/release/linuxtm "$BIN/linuxtm"
install -m 644 assets/linuxtm.desktop "$DATA/applications/linuxtm.desktop"
install -m 644 assets/linuxtm.svg "$DATA/icons/hicolor/scalable/apps/linuxtm.svg"
command -v update-desktop-database >/dev/null && update-desktop-database "$DATA/applications" || true
echo "Installed to $BIN/linuxtm. Launch it from your app menu or run: linuxtm"
case ":$PATH:" in *":$BIN:"*) ;; *) echo "Note: $BIN is not on your PATH." ;; esac
