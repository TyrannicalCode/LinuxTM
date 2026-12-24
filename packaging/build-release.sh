#!/bin/sh
# Build every LinuxTM release file into dist/ from an existing release build.
#
#   cargo build --release --bins
#   packaging/build-release.sh 0.4.0
#
# Needs nfpm on PATH (deb, rpm, Arch). Builds the AppImage too when APPIMAGETOOL points at appimagetool.
set -eu
[ $# -eq 1 ] || { echo "usage: $0 VERSION" >&2; exit 2; }
VERSION=$1
ARCH=x86_64
cd "$(dirname "$0")/.."
BIN=target/release
# The packages promise glibc 2.35 (Ubuntu 22.04, Debian 12, Mint 21 and newer); build on Ubuntu 22.04.
NEED=$(objdump -T "$BIN/linuxtm" "$BIN/linuxtm-netd" | grep -oE 'GLIBC_[0-9.]+' | sed 's/GLIBC_//' | sort -V | tail -1)
if [ "$(printf '%s\n2.35\n' "$NEED" | sort -V | tail -1)" != 2.35 ]; then
    [ -n "${ALLOW_NEW_GLIBC:-}" ] || { echo "The build needs glibc $NEED, newer than 2.35. Build on Ubuntu 22.04 (or set ALLOW_NEW_GLIBC=1 for a local test)." >&2; exit 1; }
fi
rm -rf dist build/stage build/AppDir build/tarball
mkdir -p dist

# deb (Debian, Ubuntu, Mint), rpm (Fedora, openSUSE), pkg.tar.zst (Arch).
packaging/stage.sh "$BIN" build/stage
for p in deb rpm archlinux; do
    VERSION=$VERSION nfpm package -f packaging/nfpm.yaml -p "$p" -t dist/
done

# Tarball for any distribution: unpack and run ./install.sh (it uses the ready-built programs).
T="linuxtm-$VERSION-$ARCH-linux"
mkdir -p "build/tarball/$T/bin"
install -m 0755 "$BIN/linuxtm" "$BIN/linuxtm-netd" "build/tarball/$T/bin/"
cp -r assets install.sh uninstall.sh README.md LICENSE "build/tarball/$T/"
tar -C build/tarball --owner=0 --group=0 -czf "dist/$T.tar.gz" "$T"

# AppImage: runs anywhere without installing, but without the extra permissions or network helper.
if [ -n "${APPIMAGETOOL:-}" ]; then
    A=build/AppDir
    install -D -m 0755 "$BIN/linuxtm" "$A/usr/bin/linuxtm"
    install -D -m 0644 assets/linuxtm.svg "$A/usr/share/icons/hicolor/scalable/apps/linuxtm.svg"
    install -D -m 0644 assets/linuxtm.desktop "$A/usr/share/applications/linuxtm.desktop"
    cp assets/linuxtm.desktop assets/linuxtm.svg "$A/"
    cp assets/linuxtm.svg "$A/.DirIcon"
    install -D -m 0644 LICENSE "$A/usr/share/doc/linuxtm/copyright"
    cat > "$A/AppRun" <<'EOR'
#!/bin/sh
HERE="$(dirname "$(readlink -f "$0")")"
exec "$HERE/usr/bin/linuxtm" "$@"
EOR
    chmod 0755 "$A/AppRun"
    ARCH=$ARCH "$APPIMAGETOOL" --appimage-extract-and-run --no-appstream "$A" "dist/LinuxTM-$VERSION-$ARCH.AppImage"
fi

(cd dist && sha256sum -- * > SHA256SUMS)
ls -l dist
