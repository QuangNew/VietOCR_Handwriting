#!/bin/sh
# Existing desk service stays on 8080. Change only its broker input after
# checking a real frame. "sudo sh install.sh raw" reverses the switch.
set -eu
cd "$(dirname "$0")"
test "$(id -u)" = 0 || { echo 'Run with sudo' >&2; exit 1; }
mode=${1:-a4}
case "$mode" in a4|raw) ;; *) echo 'Expected a4 or raw' >&2; exit 1;; esac
config=/etc/vietocr/gateway.json
profile=/etc/vietocr/a4-desk.json
dest=/opt/vietocr/a4
umask 077
stage=$(mktemp -d /etc/vietocr/.a4.XXXXXXXX)
trap 'rm -f "$stage/next" "$stage/previous"; rmdir "$stage"' EXIT
python3 -I - "$config" "$stage/next" "$mode" <<'PY'
import json, sys
from pathlib import Path
src, dst, mode = sys.argv[1:]
config = json.loads(Path(src).read_text())
desk = [c for c in config["cameras"] if c["id"] == "desk"]
urls = {"a4": "http://127.0.0.1:18080", "raw": "http://127.0.0.1:8080"}
if len(desk) != 1 or desk[0]["upstream"] not in urls.values():
    sys.exit("Expected the local desk camera on port 8080 or 18080")
if desk[0]["upstream"] != urls[mode]:
    desk[0]["upstream"] = urls[mode]
    Path(dst).write_text(json.dumps(config, ensure_ascii=False, indent=2) + "\n")
PY
if [ -f "$stage/next" ]; then
    /opt/vietocr/vietocr-gateway "$stage/next" --check-config
fi
if [ "$mode" = a4 ]; then
    install -d -o root -g vietocr -m 750 "$dest"
    if [ ! -e "$profile" ]; then
        install -o root -g vietocr -m 640 desk.json "$profile"
    fi
    for file in scan.py rectify.so; do
        install -o root -g root -m 644 "$file" "$dest/$file.next"
        mv -f "$dest/$file.next" "$dest/$file"
    done
    runuser -u vietocr -- python3 -IB "$dest/scan.py" "$profile" --check
    install -o root -g root -m 644 vietocr-a4.service /etc/systemd/system/vietocr-a4.service
    systemctl daemon-reload
    systemctl enable vietocr-a4.service
    systemctl restart vietocr-a4.service
    curl -fs --retry 5 --retry-connrefused --retry-delay 1 --max-time 3 http://127.0.0.1:18080/state |
        python3 -I -c 'import json,sys; sys.exit(json.load(sys.stdin)["result"]["source"]["online"] is not True)'
    systemctl is-active --quiet vietocr-a4.service
fi
if [ -f "$stage/next" ]; then
    cp -p "$config" "$stage/previous"
    chown root:vietocr "$stage/next"
    chmod 640 "$stage/next"
    mv -f "$stage/next" "$config"
    if ! systemctl restart vietocr-gateway.service ||
       ! curl -fs --retry 5 --retry-connrefused --retry-delay 1 --max-time 3 http://127.0.0.1:5082/health/live; then
        mv -f "$stage/previous" "$config"
        systemctl restart vietocr-gateway.service
        echo 'Gateway check failed, restored original settings' >&2
        exit 1
    fi
fi
if [ "$mode" = raw ]; then
    systemctl disable --now vietocr-a4.service
fi
echo "Camera desk: $mode"
