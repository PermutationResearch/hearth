#!/usr/bin/env bash
# Proof P1 of docs/plans/html-render-static-snapshots.md: a page drawn by
# hearth-render@.service reaches nothing on the network.
#
# Runs as root on a Linux host with systemd (tested in fcnest). It installs
# the committed deploy/systemd units as runtime units under
# /run/systemd/system (nothing persists), changing only paths, the socket's
# group and, per VARIANT, which no-network settings are kept:
#
#   green                  all three, as committed
#   none                   none of them (the red run: egress must appear)
#   only-private-network   PrivateNetwork=yes alone
#   only-address-families  RestrictAddressFamilies=AF_UNIX alone
#   only-ip-deny           IPAddressDeny=any alone
#
# A listener on this host's own address logs every TCP connection and UDP
# datagram on PORT, and tcpdump records that port and DNS on every
# interface. hostile.html tries fetch, XHR, WebSocket, EventSource, a
# beacon, an image, CSS, preconnect, DNS and WebRTC towards it.
#
# Usage: proof.sh VARIANT CHROMIUM_ROOT BINARY OUT
#   CHROMIUM_ROOT  a directory holding usr/lib/chromium/chromium-headless-shell
#                  and the libraries and fonts it needs, under usr/
#   BINARY         hearth-render-page for this host
#   OUT            where the logs, capture and reply go
# Environment:
#   NO_SANDBOX=1      runs Chromium with --no-sandbox.
#   APPARMOR_USERNS=1 loads, for this run only, an AppArmor profile from /run
#                     that lets the staged Chromium create user namespaces
#                     (Ubuntu 24.04 and later restrict them), so Chromium's own
#                     sandbox can start inside the unit; it is removed at the end.
set -euo pipefail

variant=$1 chromium_root=$2 binary=$3 out=$4
here=$(cd "$(dirname "$0")" && pwd)
repo=$(cd "$here/../.." && pwd)
port=47811
probe="hearth-render-proof-$(date +%s)"
ip=$(ip -4 -o route get 1.1.1.1 | sed -n 's/.* src \([0-9.]*\).*/\1/p')
run=/run/hearth-render-proof
units=/run/systemd/system
mkdir -p "$out"

case $variant in
  green) drop=() ;;
  none) drop=(PrivateNetwork RestrictAddressFamilies IPAddressDeny) ;;
  only-private-network) drop=(RestrictAddressFamilies IPAddressDeny) ;;
  only-address-families) drop=(PrivateNetwork IPAddressDeny) ;;
  only-ip-deny) drop=(PrivateNetwork RestrictAddressFamilies) ;;
  *) echo "unknown variant: $variant" >&2; exit 2 ;;
esac

# The unit has ProtectHome and a private /tmp: stage everything under /run.
mkdir -p "$run"
mkdir -p "$run/root"
cp -a "$chromium_root/." "$run/root/"
install -m 755 "$binary" "$run/hearth-render-page"
cat > "$run/fonts.conf" <<EOF
<?xml version="1.0"?>
<fontconfig><dir>$run/root/usr/share/fonts</dir><cachedir>/tmp/fontconfig</cachedir></fontconfig>
EOF
lib=$run/root/usr/lib/aarch64-linux-gnu
profile=""
if [ "${APPARMOR_USERNS:-}" = 1 ]; then
  profile=$run/apparmor-chromium
  cat > "$profile" <<EOF
abi <abi/4.0>,
include <tunables/global>
profile hearth-render-chromium $run/root/usr/lib/chromium/chromium-headless-shell flags=(unconfined) {
  userns,
}
EOF
  apparmor_parser -r "$profile"
fi

sed -e "s|^ListenStream=.*|ListenStream=$run/render.sock|" \
    -e "s|^SocketGroup=.*|SocketGroup=root|" \
    "$repo/deploy/systemd/hearth-render.socket" > "$units/hearth-render-proof.socket"
service=$units/hearth-render-proof@.service
sed -e "s|^ExecStart=.*|ExecStart=$run/hearth-render-page|" \
    -e "s|^Environment=HEARTH_RENDER_CHROMIUM=.*|Environment=HEARTH_RENDER_CHROMIUM=$run/root/usr/lib/chromium/chromium-headless-shell\nEnvironment=LD_LIBRARY_PATH=$lib:$lib/pulseaudio\nEnvironment=FONTCONFIG_FILE=$run/fonts.conf|" \
    "$repo/deploy/systemd/hearth-render@.service" > "$service"
if [ "${NO_SANDBOX:-}" = 1 ]; then
  sed -i "s|^Environment=FONTCONFIG_FILE=.*|&\nEnvironment=HEARTH_RENDER_NO_SANDBOX=1|" "$service"
fi
for setting in "${drop[@]}"; do sed -i "/^$setting=/d" "$service"; done
cp "$service" "$out/unit.service"
systemctl daemon-reload
systemctl start hearth-render-proof.socket

: > "$out/listener.log"
python3 "$here/listener.py" "$ip" "$port" "$out/listener.log" &
listener=$!
tcpdump -i any -n -U -w "$out/capture.pcap" "port $port or port 53" 2> "$out/tcpdump.err" &
capture=$!
since=$(date '+%Y-%m-%d %H:%M:%S')
sleep 2

status=0
python3 "$here/client.py" "$run/render.sock" "$here/hostile.html" "$ip" "$port" "$probe" light > "$out/hostile.json" || status=$?
python3 "$here/client.py" "$run/render.sock" "$here/scheme.html" "$ip" "$port" "$probe" light,dark > "$out/scheme.json" || status=$?
sleep 3

kill "$capture" "$listener" 2>/dev/null || true
wait "$capture" "$listener" 2>/dev/null || true
journalctl --since "$since" -u 'hearth-render-proof@*' --no-pager > "$out/journal.txt" 2>&1 || true
systemctl stop hearth-render-proof.socket
rm -f "$units/hearth-render-proof.socket" "$service"
systemctl daemon-reload
if [ -n "$profile" ]; then apparmor_parser -R "$profile"; fi

hits=$(wc -l < "$out/listener.log")
packets=$(tcpdump -r "$out/capture.pcap" -n "port $port" 2>/dev/null | wc -l)
dns=$(tcpdump -r "$out/capture.pcap" -n -A "port 53" 2>/dev/null | grep -c "$probe" || true)
python3 - "$out" <<'EOF' > "$out/page-log.txt"
import json, re, sys, html
out = sys.argv[1]
reply = json.load(open(f"{out}/hostile.json"))
if "drawn" in reply:
    dom = reply["drawn"][0]["dom"]
    m = re.search(r'<pre id="log">(.*?)</pre>', dom, re.S)
    print(html.unescape(m.group(1)).strip() if m else "(no log in the DOM)")
else:
    print("renderer error:", reply.get("error"))
scheme = json.load(open(f"{out}/scheme.json"))
for d in scheme.get("drawn", []):
    seen = re.search(r'<p id="scheme">(\w*)</p>', d["dom"])
    print(f"scheme {d['scheme']}: page saw {seen.group(1) if seen else '?'}, height {d['height']}")
if "error" in scheme:
    print("scheme renderer error:", scheme["error"])
EOF
{
  echo "variant: $variant"
  echo "listener hits: $hits"
  echo "packets on port $port: $packets"
  echo "DNS packets naming $probe: $dns"
  echo "client status: $status"
  echo "--- what the page saw"
  cat "$out/page-log.txt"
} | tee "$out/summary.txt"
