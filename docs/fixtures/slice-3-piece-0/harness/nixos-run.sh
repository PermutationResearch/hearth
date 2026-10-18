set -eu
cd ~/spike-s3
hh() { sudo /usr/local/bin/hearth-host --root /var/lib/hearth-spike --pool hearthspike --boot-timeout-secs 300 "$@"; }
state=$(hh machine show nixspike)
if ! printf "%s" "$state" | grep -q '"state": "running"'; then hh machine start nixspike; fi
ready=0
for attempt in $(seq 1 20); do
 if hh machine ssh nixspike -- 'cat /etc/os-release; /usr/local/bin/claude --version; /usr/local/bin/codex --version; ls -l /dev/vsock; ip route' > nixos-versions.out; then ready=1; break; fi
 sleep 2
done
[ "$ready" = 1 ]
# CLI libraries may re-exec the executable, so this tests the wrapper beyond --version.
./probe.sh nixspike "$HOME/spike-s3/rec-ubuntu" nix-cx-plain 'PATH=/usr/local/bin:$PATH timeout 120 codex exec --skip-git-repo-check --json "NixOS plain probe" < /dev/null'
./probe.sh nixspike "$HOME/spike-s3/rec-ubuntu" nix-cc-tool-ttl 'PATH=/usr/local/bin:$PATH timeout 300 claude -p "SPIKE_TOOL NixOS cache refresh" --allowedTools Bash < /dev/null'
hh machine stop nixspike
