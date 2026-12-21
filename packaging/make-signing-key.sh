#!/bin/sh
# Make the key that signs the LinuxTM package repositories. Run it once, on your own computer.
#
#   packaging/make-signing-key.sh
#
# Writes linuxtm-signing-private.asc and linuxtm-signing-public.asc to the current folder.
# Put the private one in the GitHub secret PKG_SIGNING_KEY of the source repo, keep a copy
# somewhere safe (losing it means every user has to trust a new key), then delete the file.
# The key is RSA 4096 so older rpm (openSUSE Leap) can check it too.
set -eu
umask 077
G=$(mktemp -d)
trap 'rm -rf "$G"' EXIT
gpg --homedir "$G" --batch --quiet --passphrase '' --quick-generate-key \
    "LinuxTM packages <linuxtm@noreply.invalid>" rsa4096 sign never
gpg --homedir "$G" --batch --armor --export-secret-keys > linuxtm-signing-private.asc
gpg --homedir "$G" --batch --armor --export > linuxtm-signing-public.asc
gpg --homedir "$G" --batch --fingerprint
echo "Wrote linuxtm-signing-private.asc (secret) and linuxtm-signing-public.asc."
