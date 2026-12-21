#!/bin/sh
# Remove LinuxTM: the user install, and the system parts if they are present.
BIN="${XDG_BIN_HOME:-$HOME/.local/bin}"
DATA="${XDG_DATA_HOME:-$HOME/.local/share}"
rm -f "${XDG_CONFIG_HOME:-$HOME/.config}/autostart/linuxtm-startup-recorder.desktop"
rm -f "$BIN/linuxtm" "$DATA/applications/linuxtm.desktop" "$DATA/icons/hicolor/scalable/apps/linuxtm.svg"

if [ -e /usr/local/bin/linuxtm ] || [ -e /usr/local/libexec/linuxtm-netd ] || [ -e /etc/systemd/system/linuxtm-netd.service ]; then
    SUDO=""
    [ "$(id -u)" = 0 ] || SUDO="sudo"
    echo "Removing system parts (you may be asked for your password)..."
    if command -v systemctl >/dev/null && [ -d /run/systemd/system ]; then
        $SUDO systemctl disable --now linuxtm-netd.service 2>/dev/null || true
    fi
    $SUDO rm -f /etc/systemd/system/linuxtm-netd.service /usr/local/libexec/linuxtm-netd /usr/local/bin/linuxtm
    $SUDO rm -rf /usr/local/share/doc/linuxtm /run/linuxtm
    if command -v systemctl >/dev/null && [ -d /run/systemd/system ]; then
        $SUDO systemctl daemon-reload
    fi
fi
echo "LinuxTM removed. Settings stay in ~/.config/linuxtm and history in ~/.local/share/linuxtm."
