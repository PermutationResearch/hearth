#!/usr/bin/env bash
# Chromium's own sandbox under hearth-render@.service, installed as a host
# installs it (deploy/systemd/README.md), not as runtime units under /run:
# Chromium at a fixed path, the committed units in /etc/systemd/system with
# a drop-in naming that path, and the AppArmor profile in /etc/apparmor.d.
# Three draws of tests/render-egress/hostile.html and scheme.html:
#
#   no-profile   profile not loaded: Chromium must refuse ("No usable sandbox!")
#   profile      profile loaded: drawn with the sandbox on, and nothing reaches
#                the listener, the port or DNS
#   profile-net  profile loaded, the unit's three no-network settings reset
#                by a drop-in: the proof must see the egress (red)
#
# Everything it installs is removed at the end, also on failure.
#
# Usage (root, on the host): host-path.sh CHROMIUM_ROOT BINARY OUT [PREFIX]
#   CHROMIUM_ROOT  a directory holding usr/lib/chromium/chromium-headless-shell
#                  and the libraries and fonts it needs, under usr/
#   BINARY         hearth-render-page for this host
#   PREFIX         where Chromium is installed (default /opt/hearth-render)
set -euo pipefail

chromium_root=$1 binary=$2 out=$3 prefix=${4:-/opt/hearth-render}
here=$(cd "$(dirname "$0")" && pwd)
repo=$(cd "$here/../.." && pwd)
port=47811
ip=$(ip -4 -o route get 1.1.1.1 | sed -n 's/.* src \([0-9.]*\).*/\1/p')
chrome=$prefix/chromium/usr/lib/chromium/chromium-headless-shell
lib=$prefix/chromium/usr/lib/aarch64-linux-gnu
profile=/etc/apparmor.d/hearth-render-chromium
units=/etc/systemd/system
socket=/run/hearth-render/render.sock
mkdir -p "$out"

for path in "$prefix" /usr/local/bin/hearth-render-page "$profile" \
  "$units/hearth-render.socket" "$units/hearth-render@.service" "$units/hearth-render@.service.d"; do
  [ ! -e "$path" ] || { echo "refusing: $path already exists" >&2; exit 2; }
done
# The socket's group; made for this run if the host has none.
made_group=""
getent group hearth > /dev/null || { groupadd --system hearth; made_group=1; }

cleanup() {
  systemctl stop hearth-render.socket 2>/dev/null || true
  rm -rf "$units/hearth-render@.service.d"
  rm -f "$units/hearth-render.socket" "$units/hearth-render@.service" /usr/local/bin/hearth-render-page
  systemctl daemon-reload
  if [ -e "$profile" ]; then apparmor_parser -R "$profile" 2>/dev/null || true; rm -f "$profile"; fi
  rm -rf "$prefix"
  if [ -n "$made_group" ]; then groupdel hearth; fi
  {
    echo "--- after cleanup"
    echo "hearth-render profiles loaded: $(aa-status 2>/dev/null | grep -c hearth-render || true)"
    getent group hearth > /dev/null && echo "group hearth: present" || echo "group hearth: absent"
    ls -d "$prefix" "$profile" "$units"/hearth-render* /usr/local/bin/hearth-render-page 2>&1 || true
  } | tee -a "$out/summary.txt"
}
trap cleanup EXIT

# Installed as the README says, with Chromium where this host keeps it.
mkdir -p "$prefix/chromium"
# Hard links where the staged root shares the filesystem: no second copy of
# 600 MB on a slow disk.
cp -al "$chromium_root/." "$prefix/chromium/" 2>/dev/null || cp -a "$chromium_root/." "$prefix/chromium/"
cat > "$prefix/fonts.conf" <<EOF
<?xml version="1.0"?>
<fontconfig><dir>$prefix/chromium/usr/share/fonts</dir><cachedir>/tmp/fontconfig</cachedir></fontconfig>
EOF
install -m 755 "$binary" /usr/local/bin/hearth-render-page
install -m 644 "$repo/deploy/systemd/hearth-render.socket" "$repo/deploy/systemd/hearth-render@.service" "$units/"
mkdir -p "$units/hearth-render@.service.d"
cat > "$units/hearth-render@.service.d/chromium.conf" <<EOF
[Service]
Environment=HEARTH_RENDER_CHROMIUM=$chrome
Environment=LD_LIBRARY_PATH=$lib:$lib/pulseaudio
Environment=FONTCONFIG_FILE=$prefix/fonts.conf
EOF
cat > "$profile.pending" <<EOF
abi <abi/4.0>,
include <tunables/global>
profile hearth-render-chromium $chrome flags=(unconfined) {
  userns,
}
EOF
systemctl daemon-reload
systemctl start hearth-render.socket
sysctl kernel.apparmor_restrict_unprivileged_userns | tee "$out/sysctl.txt"
cp "$profile.pending" "$out/apparmor-profile"
cp -r "$units/hearth-render@.service.d" "$out/drop-in"

draw() { # name
  local dir=$out/$1 probe="hearth-render-host-$1-$(date +%s)"
  mkdir -p "$dir"
  : > "$dir/listener.log"
  python3 "$here/listener.py" "$ip" "$port" "$dir/listener.log" &
  local listener=$!
  tcpdump -i any -n -U -w "$dir/capture.pcap" "port $port or port 53" 2> "$dir/tcpdump.err" &
  local capture=$!
  local since status=0
  since=$(date '+%Y-%m-%d %H:%M:%S')
  sleep 2
  python3 "$here/client.py" "$socket" "$here/hostile.html" "$ip" "$port" "$probe" light > "$dir/hostile.json" || status=$?
  python3 "$here/client.py" "$socket" "$here/scheme.html" "$ip" "$port" "$probe" light,dark > "$dir/scheme.json" || status=$?
  sleep 3
  kill "$capture" "$listener" 2>/dev/null || true
  wait "$capture" "$listener" 2>/dev/null || true
  journalctl --since "$since" -u 'hearth-render@*' --no-pager > "$dir/journal.txt" 2>&1 || true
  local drawn
  drawn=$(python3 -c 'import json,sys; r=json.load(open(sys.argv[1])); print(len(r.get("drawn", [])), "|", r.get("error", ""))' "$dir/scheme.json")
  {
    echo "== $1"
    echo "drawn (scheme page, light+dark) | error: $drawn"
    echo "listener hits: $(wc -l < "$dir/listener.log")"
    echo "packets on port $port: $(tcpdump -r "$dir/capture.pcap" -n "port $port" 2>/dev/null | wc -l)"
    echo "DNS packets naming the probe: $(tcpdump -r "$dir/capture.pcap" -n -A "port 53" 2>/dev/null | grep -c "$probe" || true)"
    echo "'No usable sandbox' in the journal: $(grep -c 'No usable sandbox' "$dir/journal.txt" || true)"
    echo "client status: $status"
  } | tee -a "$out/summary.txt"
}

draw no-profile
mv "$profile.pending" "$profile"
apparmor_parser -r "$profile"
aa-status 2>/dev/null | grep hearth-render | sed 's/^ */loaded: /' | tee -a "$out/summary.txt"
draw profile
cat > "$units/hearth-render@.service.d/zz-network.conf" <<EOF
[Service]
PrivateNetwork=no
RestrictAddressFamilies=
IPAddressDeny=
EOF
systemctl daemon-reload
draw profile-net
