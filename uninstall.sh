#!/bin/sh
BIN="${XDG_BIN_HOME:-$HOME/.local/bin}"
DATA="${XDG_DATA_HOME:-$HOME/.local/share}"
rm -f "$BIN/linuxtm" "$DATA/applications/linuxtm.desktop" "$DATA/icons/hicolor/scalable/apps/linuxtm.svg"
echo "LinuxTM removed. Settings stay in ~/.config/linuxtm and history in ~/.local/share/linuxtm."
