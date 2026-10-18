set -eu
hh() { sudo /usr/local/bin/hearth-host --root /var/lib/hearth-spike --pool hearthspike "$@"; }
hh machine list
if pgrep -x firecracker; then echo 'Refusing pool cleanup: Firecracker is still running'; exit 1; fi
sudo zpool status -P hearthspike
sudo zpool destroy hearthspike
sudo rm -rf -- /var/lib/hearth-spike /var/lib/hearthspike.img
rm -f -- "$HOME/spike-s3/bin/claude" "$HOME/spike-s3/bin/codex"
sudo fstrim -v /
if sudo zpool list hearthspike >/dev/null 2>&1; then echo 'Pool still exists'; exit 1; fi
test ! -e /var/lib/hearth-spike
test ! -e /var/lib/hearthspike.img
test -s "$HOME/spike-s3/rec-ubuntu/probes.jsonl"
echo 'PASS: spike pool/state/backing file and CLI copies removed; recordings retained'
df -h /
