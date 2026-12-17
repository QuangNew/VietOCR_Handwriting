#!/bin/sh
# Reuse installed runtime/configuration. No token copies, downloads or reboot.
# Usage: sudo sh enable-autostart.sh
set -eu
[ "$(id -u)" -eq 0 ] || { echo 'Run with sudo' >&2; exit 1; }
systemctl daemon-reload
set -- vietocr-camera@desk.service vietocr-gateway.service vietocr-tunnel.service
# Only include the scanner on a Pi configured to use the local A4 adapter.
if grep -q 'http://127\.0\.0\.1:18080"' /etc/vietocr/gateway.json; then
    set -- "$@" vietocr-a4.service
fi
for unit in "$@"; do
    systemctl cat "$unit" >/dev/null
done
if systemctl cat NetworkManager.service >/dev/null 2>&1; then
    systemctl enable NetworkManager.service NetworkManager-wait-online.service
    # Only touch active Wi-Fi profiles, never print saved passwords or replace DNS.
    nmcli -t -f UUID,TYPE connection show --active | while IFS=: read -r profile kind; do
        [ "$kind" != '802-11-wireless' ] || nmcli connection modify uuid "$profile" connection.autoconnect yes
    done
fi
systemctl daemon-reload
systemctl reset-failed "$@"
systemctl enable --now "$@"
systemctl is-enabled "$@"
systemctl is-active "$@"
