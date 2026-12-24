#!/bin/sh
# Build and install LinuxTM.
#
#   ./install.sh            user install + extra permissions (asks for your password once)
#   ./install.sh --no-root  user install only, nothing needs root
#
# Extra permissions (default):
#   * /usr/local/bin/linuxtm gets the file capabilities cap_dac_read_search,cap_sys_ptrace,cap_sys_nice. Only
#     a tiny helper process keeps them, to read other users' disk usage and to set High/Realtime
#     priority for your own programs without a password prompt. The window has no extra rights.
#   * linuxtm-netd, a small root service, reads the processor's energy meter, and counts network bytes
#     and disk time per process with eBPF. It writes them to /run/linuxtm for the
#     Network and Power columns and disk percentages.
set -e
cd "$(dirname "$0")"

ROOT=1
for a in "$@"; do
    case "$a" in
        --no-root) ROOT=0 ;;
        -h|--help) sed -n '2,13p' "$0"; exit 0 ;;
        *) echo "Unknown option: $a" >&2; exit 2 ;;
    esac
done

# A release tarball ships ready-built programs in bin/; a source checkout builds them.
if [ -x bin/linuxtm ] && [ -x bin/linuxtm-netd ]; then
    OUT=bin
else
    cargo build --release --bins
    OUT=target/release
fi

BIN="${XDG_BIN_HOME:-$HOME/.local/bin}"
DATA="${XDG_DATA_HOME:-$HOME/.local/share}"
AUTOSTART="${XDG_CONFIG_HOME:-$HOME/.config}/autostart"

# Background recorder: starts at each sign-in, measures startup apps for 60 s, then keeps App history
# while the LinuxTM window is closed.
install_recorder() {
    mkdir -p "$AUTOSTART"
    cat > "$AUTOSTART/linuxtm-startup-recorder.desktop" <<EOD
[Desktop Entry]
Type=Application
Name=LinuxTM background recorder
Comment=Measures startup impact and keeps App history while LinuxTM is closed
Exec=$1 --record-startup
NoDisplay=true
Terminal=false
X-GNOME-Autostart-enabled=true
EOD
}
mkdir -p "$DATA/applications" "$DATA/icons/hicolor/scalable/apps"
install -m 644 assets/linuxtm.svg "$DATA/icons/hicolor/scalable/apps/linuxtm.svg"

if [ "$ROOT" = 0 ]; then
    mkdir -p "$BIN"
    install -m 755 $OUT/linuxtm "$BIN/linuxtm"
    sed "s|^Exec=linuxtm|Exec=$BIN/linuxtm|" assets/linuxtm.desktop > "$DATA/applications/linuxtm.desktop"
    install_recorder "$BIN/linuxtm"
    command -v update-desktop-database >/dev/null && update-desktop-database "$DATA/applications" || true
    echo "Installed to $BIN/linuxtm (no extra permissions)."
    case ":$PATH:" in *":$BIN:"*) ;; *) echo "Note: $BIN is not on your PATH." ;; esac
    exit 0
fi

SUDO=""
[ "$(id -u)" = 0 ] || SUDO="sudo"
command -v setcap >/dev/null || { echo "setcap not found. Install it with: sudo apt install libcap2-bin   (or run ./install.sh --no-root)" >&2; exit 1; }
echo "Installing system parts (you may be asked for your password)..."

# The app: root-owned so nobody can swap the capable binary, caps permitted only.
$SUDO install -o root -g root -m 0755 $OUT/linuxtm /usr/local/bin/linuxtm
$SUDO setcap cap_dac_read_search,cap_sys_ptrace,cap_sys_nice+p /usr/local/bin/linuxtm
# A copy in ~/.local/bin would shadow the capable one on PATH.
rm -f "$BIN/linuxtm"

# The network helper.
$SUDO install -o root -g root -m 0755 -D $OUT/linuxtm-netd /usr/local/libexec/linuxtm-netd
$SUDO install -o root -g root -m 0644 -D README.md /usr/local/share/doc/linuxtm/README.md
$SUDO install -o root -g root -m 0644 assets/linuxtm-netd.service /etc/systemd/system/linuxtm-netd.service
if command -v systemctl >/dev/null && [ -d /run/systemd/system ]; then
    $SUDO systemctl daemon-reload
    $SUDO systemctl enable --now linuxtm-netd.service
    $SUDO systemctl restart linuxtm-netd.service
    sleep 2
    if [ -s /run/linuxtm/netstats ]; then
        echo "Network helper running."
    else
        echo "Warning: the network helper did not start. See: systemctl status linuxtm-netd" >&2
    fi
else
    echo "systemd not found: start /usr/local/libexec/linuxtm-netd as root yourself for the Network column." >&2
fi

sed "s|^Exec=linuxtm|Exec=/usr/local/bin/linuxtm|" assets/linuxtm.desktop > "$DATA/applications/linuxtm.desktop"
install_recorder /usr/local/bin/linuxtm
command -v update-desktop-database >/dev/null && update-desktop-database "$DATA/applications" || true
echo "Installed /usr/local/bin/linuxtm with extra permissions. Launch it from your app menu or run: linuxtm"
echo "To remove everything: ./uninstall.sh"
