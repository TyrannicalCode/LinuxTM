#!/bin/sh
# Lay out the files every LinuxTM package installs, in the standard system paths.
#
#   packaging/stage.sh BINDIR DESTDIR
#
# BINDIR holds the release builds of linuxtm and linuxtm-netd (usually target/release).
# The deb, rpm and Arch packages are all built from DESTDIR by nfpm (packaging/nfpm.yaml).
set -eu
[ $# -eq 2 ] || { echo "usage: $0 BINDIR DESTDIR" >&2; exit 2; }
BINDIR=$1
DEST=$2
cd "$(dirname "$0")/.."

rm -rf "$DEST"
install -D -m 0755 "$BINDIR/linuxtm"      "$DEST/usr/bin/linuxtm"
install -D -m 0755 "$BINDIR/linuxtm-netd" "$DEST/usr/lib/linuxtm/linuxtm-netd"
install -D -m 0644 assets/linuxtm.desktop "$DEST/usr/share/applications/linuxtm.desktop"
install -D -m 0644 assets/linuxtm.svg     "$DEST/usr/share/icons/hicolor/scalable/apps/linuxtm.svg"
install -D -m 0644 README.md              "$DEST/usr/share/doc/linuxtm/README.md"
# Debian keeps licenses in the first place, Fedora, openSUSE and Arch in the second.
install -D -m 0644 LICENSE                "$DEST/usr/share/doc/linuxtm/copyright"
install -D -m 0644 LICENSE                "$DEST/usr/share/licenses/linuxtm/LICENSE"

# The network helper service, pointed at the packaged paths.
mkdir -p "$DEST/usr/lib/systemd/system"
sed -e 's|/usr/local/libexec/linuxtm-netd|/usr/lib/linuxtm/linuxtm-netd|' \
    -e 's|/usr/local/share/doc/linuxtm|/usr/share/doc/linuxtm|' \
    assets/linuxtm-netd.service > "$DEST/usr/lib/systemd/system/linuxtm-netd.service"

# The background recorder (startup impact, then App history), for every user (install.sh puts the same
# file in ~/.config/autostart).
install -d "$DEST/etc/xdg/autostart"
cat > "$DEST/etc/xdg/autostart/linuxtm-startup-recorder.desktop" <<EOD
[Desktop Entry]
Type=Application
Name=LinuxTM background recorder
Comment=Measures startup impact and keeps App history while LinuxTM is closed
Exec=/usr/bin/linuxtm --record-startup
NoDisplay=true
Terminal=false
X-GNOME-Autostart-enabled=true
EOD
chmod 0644 "$DEST/etc/xdg/autostart/linuxtm-startup-recorder.desktop"
