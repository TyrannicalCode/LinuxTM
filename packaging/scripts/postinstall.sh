#!/bin/sh
# Runs after LinuxTM is installed or upgraded (deb, rpm and Arch packages).
# Does what ./install.sh does for its system parts.

# Only a tiny helper process of LinuxTM keeps these, to read other users' disk usage and to set
# High/Realtime priority for the user's own programs without a password.
if command -v setcap >/dev/null 2>&1; then
    setcap cap_dac_read_search,cap_sys_ptrace,cap_sys_nice+p /usr/bin/linuxtm || echo "linuxtm: setcap failed; disk usage of other users and raising priority will be unavailable." >&2
else
    echo "linuxtm: setcap not found; install libcap (or libcap2-bin) and reinstall LinuxTM for the extra permissions." >&2
fi

# Replace the system parts of an earlier ./install.sh, so they don't shadow the packaged ones.
if [ -f /etc/systemd/system/linuxtm-netd.service ] && grep -q /usr/local/libexec/linuxtm-netd /etc/systemd/system/linuxtm-netd.service; then
    rm -f /etc/systemd/system/linuxtm-netd.service /usr/local/libexec/linuxtm-netd
    rm -rf /usr/local/share/doc/linuxtm
    echo "linuxtm: removed the network helper that ./install.sh had installed; the packaged one replaces it."
fi
if [ -f /usr/local/bin/linuxtm ] && [ ! -L /usr/local/bin/linuxtm ]; then
    # Keep the old path working (desktop and autostart entries may point at it) by linking it here.
    ln -sf /usr/bin/linuxtm /usr/local/bin/linuxtm
    echo "linuxtm: /usr/local/bin/linuxtm from ./install.sh now points at the packaged /usr/bin/linuxtm."
fi

if command -v systemctl >/dev/null 2>&1 && [ -d /run/systemd/system ]; then
    systemctl daemon-reload || true
    systemctl enable linuxtm-netd.service >/dev/null 2>&1 || true
    systemctl restart linuxtm-netd.service || echo "linuxtm: the network helper did not start. See: systemctl status linuxtm-netd" >&2
fi
command -v update-desktop-database >/dev/null 2>&1 && update-desktop-database -q /usr/share/applications || true
command -v gtk-update-icon-cache >/dev/null 2>&1 && gtk-update-icon-cache -q -t /usr/share/icons/hicolor || true
exit 0
