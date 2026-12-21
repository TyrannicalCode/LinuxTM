#!/bin/sh
# Runs after LinuxTM is removed or upgraded.
case "${1:-}" in
    upgrade|failed-upgrade|1|2) exit 0 ;;
esac
# The link that the post-install step left for an earlier ./install.sh.
if [ -L /usr/local/bin/linuxtm ] && [ "$(readlink /usr/local/bin/linuxtm)" = /usr/bin/linuxtm ]; then
    rm -f /usr/local/bin/linuxtm
fi
rm -rf /run/linuxtm
if command -v systemctl >/dev/null 2>&1 && [ -d /run/systemd/system ]; then
    systemctl daemon-reload || true
fi
exit 0
