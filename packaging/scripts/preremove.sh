#!/bin/sh
# Runs before LinuxTM is removed or upgraded. Only stop the network helper on a real removal:
# deb passes "upgrade", rpm passes 1 (a newer copy stays installed); Arch runs this only on removal.
case "${1:-}" in
    upgrade|failed-upgrade|1|2) exit 0 ;;
esac
if command -v systemctl >/dev/null 2>&1 && [ -d /run/systemd/system ]; then
    systemctl disable --now linuxtm-netd.service >/dev/null 2>&1 || true
fi
exit 0
