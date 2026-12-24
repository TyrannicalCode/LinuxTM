# Releases and packages

A version tag builds every package and publishes it. The workflow is
[.github/workflows/release.yml](../.github/workflows/release.yml).

| File | For | Updates with |
|---|---|---|
| `linuxtm_VERSION-1_amd64.deb` | Debian 12+, Ubuntu 22.04+, Linux Mint 21+ | `apt upgrade` |
| `linuxtm-VERSION-1.x86_64.rpm` | Fedora, openSUSE Tumbleweed / Leap 16 | `dnf upgrade`, `zypper update` |
| `linuxtm-VERSION-1-x86_64.pkg.tar.zst` | Arch Linux and derivatives | `pacman -Syu` |
| `linuxtm-VERSION-x86_64-linux.tar.gz` | any distribution: unpack, run `./install.sh` | by hand |
| `LinuxTM-VERSION-x86_64.AppImage` | any distribution, nothing to install | by hand |

All are x86-64 and need glibc 2.35 or newer (the build runs on Ubuntu 22.04 for that reason).

## What the packages install

The same system parts as `./install.sh`, in the standard system paths:

- `/usr/bin/linuxtm`, with `cap_dac_read_search,cap_sys_ptrace,cap_sys_nice+p` set by the post-install step (needs `setcap`).
- `/usr/lib/linuxtm/linuxtm-netd` and the `linuxtm-netd.service` systemd unit, enabled and started.
- The desktop entry, icon, and the background recorder (startup impact, App history) in `/etc/xdg/autostart` for every user.

If an earlier `./install.sh` put LinuxTM in `/usr/local`, the package removes its network helper and
turns `/usr/local/bin/linuxtm` into a link to the packaged program, so old menu entries keep working.

The AppImage cannot set capabilities or install a service, so it runs like `./install.sh --no-root`.

## Making a release

1. Set `version` in `Cargo.toml` and commit.
2. `git tag v0.4.1 && git push origin v0.4.1`

The workflow checks that the tag matches `Cargo.toml`, runs the tests, builds, installs each package
on Debian, Ubuntu, Fedora, openSUSE and Arch, attaches the files to a GitHub Release, and adds them
to the package repositories.

## Package repositories (one-time setup)

The signed apt, dnf/zypper and pacman repositories live on this repo's `gh-pages` branch and are
served by GitHub Pages at `https://tyrannicalcode.github.io/LinuxTM/`, whose front page has the setup
commands for each distribution. The repo must be public for Pages to be free and for apt to reach it.

1. Make the signing key on your own computer: `packaging/make-signing-key.sh`. Keep a safe copy of
   `linuxtm-signing-private.asc`; if it is lost, every user has to trust a new key.
2. In Settings > Secrets and variables > Actions, add the secret `PKG_SIGNING_KEY` with the contents
   of `linuxtm-signing-private.asc`, then delete that file from the computer's working folder.
3. Push the first version tag. It creates the `gh-pages` branch.
4. In Settings > Pages, set the source to "Deploy from a branch", branch `gh-pages`, folder `/ (root)`.

Later tags update the repositories by themselves. They keep the newest 5 versions.

## Building locally

```sh
cargo build --release --bins
packaging/build-release.sh 0.4.0     # needs nfpm; set APPIMAGETOOL=/path/to/appimagetool for the AppImage
```

On a system newer than Ubuntu 22.04 the build needs a newer glibc than the packages promise; set
`ALLOW_NEW_GLIBC=1` for a local test build. On Arch, `cd packaging/arch && makepkg -si` builds from
this checkout.
