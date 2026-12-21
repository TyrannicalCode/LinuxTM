#!/bin/sh
# Add the packages in DIST to the signed apt, dnf/zypper and pacman repositories in SITE,
# the checked-out GitHub Pages branch of the public packages repo.
#
#   packaging/publish-repos.sh DIST SITE BASE_URL
#
# BASE_URL is where SITE is served, e.g. https://owner.github.io/linuxtm-packages
# Signs with the default secret key in gpg (the release workflow imports it from a secret);
# set GPG_KEY to pick another, and RELEASES_URL to link the download page.
# Needs apt-ftparchive (apt-utils), createrepo_c, and repo-add
# (or docker, to run it in an Arch container). Keeps the newest $KEEP versions (default 5).
set -eu
[ $# -eq 3 ] || { echo "usage: $0 DIST SITE BASE_URL" >&2; exit 2; }
DIST=$(readlink -f "$1")
SITE=$(readlink -f "$2")
BASE_URL=${3%/}
KEEP=${KEEP:-5}
HERE=$(readlink -f "$(dirname "$0")")
GPG="gpg --batch --yes --pinentry-mode loopback"
[ -n "${GPG_KEY:-}" ] && GPG="$GPG --local-user $GPG_KEY"
[ -n "${GPG_PASSPHRASE:-}" ] && GPG="$GPG --passphrase $GPG_PASSPHRASE"

# Keep only the newest $KEEP files matching a pattern in a directory.
prune() {
    ls -1 "$1" | grep -E "$2" | sort -V | head -n "-$KEEP" | while read -r f; do
        rm -f "$1/$f" "$1/$f.sig"
    done
}

# Public key, as apt wants it (binary) and as rpm and pacman want it (armored).
gpg --batch --yes --export ${GPG_KEY:-} > "$SITE/linuxtm.gpg"
gpg --batch --yes --armor --export ${GPG_KEY:-} > "$SITE/linuxtm.asc"
FPR=$(gpg --batch --with-colons --fingerprint ${GPG_KEY:-} | awk -F: '$1=="fpr"{print $10; exit}')

# apt: Debian, Ubuntu, Mint. One suite, "stable", with component "main".
A="$SITE/apt"
mkdir -p "$A/pool/main/l/linuxtm" "$A/dists/stable/main/binary-amd64"
cp "$DIST"/*.deb "$A/pool/main/l/linuxtm/"
prune "$A/pool/main/l/linuxtm" '\.deb$'
(
    cd "$A"
    apt-ftparchive packages pool > dists/stable/main/binary-amd64/Packages
    gzip -9nkf dists/stable/main/binary-amd64/Packages
    apt-ftparchive \
        -o APT::FTPArchive::Release::Origin=LinuxTM \
        -o APT::FTPArchive::Release::Label=LinuxTM \
        -o APT::FTPArchive::Release::Suite=stable \
        -o APT::FTPArchive::Release::Codename=stable \
        -o APT::FTPArchive::Release::Architectures=amd64 \
        -o APT::FTPArchive::Release::Components=main \
        -o APT::FTPArchive::Release::Description="LinuxTM packages" \
        release dists/stable > dists/stable/Release.new
    mv dists/stable/Release.new dists/stable/Release
    $GPG --clearsign -o dists/stable/InRelease dists/stable/Release
    $GPG --armor --detach-sign -o dists/stable/Release.gpg dists/stable/Release
)

# rpm: Fedora (dnf) and openSUSE (zypper). Signed repository metadata.
R="$SITE/rpm/x86_64"
mkdir -p "$R"
cp "$DIST"/*.rpm "$R/"
prune "$R" '\.rpm$'
createrepo_c --quiet --update "$R"
$GPG --armor --detach-sign -o "$R/repodata/repomd.xml.asc" "$R/repodata/repomd.xml"
cat > "$SITE/rpm/linuxtm.repo" <<EOR
[linuxtm]
name=LinuxTM
baseurl=$BASE_URL/rpm/x86_64
enabled=1
gpgcheck=0
repo_gpgcheck=1
gpgkey=$BASE_URL/linuxtm.asc
EOR

# pacman: Arch. Signed packages and database.
P="$SITE/arch/x86_64"
mkdir -p "$P"
for f in "$DIST"/*.pkg.tar.zst; do
    cp "$f" "$P/"
    $GPG --detach-sign -o "$P/$(basename "$f").sig" "$P/$(basename "$f")"
done
prune "$P" '\.pkg\.tar\.zst$'
rm -f "$P"/linuxtm.db* "$P"/linuxtm.files*
if command -v repo-add >/dev/null 2>&1; then
    (cd "$P" && repo-add -q linuxtm.db.tar.gz ./*.pkg.tar.zst)
elif command -v docker >/dev/null 2>&1 && docker info >/dev/null 2>&1; then
    docker run --rm -v "$P:/repo" -w /repo archlinux:latest \
        sh -c 'repo-add -q linuxtm.db.tar.gz ./*.pkg.tar.zst && chown -R '"$(id -u):$(id -g)"' /repo'
else
    echo "Neither repo-add nor a running docker: skipping the pacman database." >&2
fi
if [ -f "$P/linuxtm.db.tar.gz" ]; then
    # GitHub Pages does not serve symlinks, so the names pacman asks for are copies.
    for n in db files; do
        rm -f "$P/linuxtm.$n"
        cp "$P/linuxtm.$n.tar.gz" "$P/linuxtm.$n"
        for f in "linuxtm.$n" "linuxtm.$n.tar.gz"; do
            $GPG --detach-sign -o "$P/$f.sig" "$P/$f"
        done
    done
fi

# Setup instructions, served as the site's front page.
sed -e "s|@BASE_URL@|$BASE_URL|g" -e "s|@FPR@|$FPR|g" -e "s|@RELEASES_URL@|${RELEASES_URL:-$BASE_URL}|g" "$HERE/site-index.html" > "$SITE/index.html"
touch "$SITE/.nojekyll"
echo "Published to $SITE"
