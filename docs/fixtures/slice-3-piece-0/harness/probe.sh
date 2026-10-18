#!/usr/bin/env bash
# Spike probe driver, run in fcnest: probe.sh <machine> <rec dir> <name> <guest shell command>
# Runs the command in the guest as root, times it, saves its output, and records which
# gateway and OTLP rows it produced (by line numbers), after waiting for telemetry to flush.
set -u
m=$1 rec=$2 name=$3 cmd=$4
HH="/usr/local/bin/hearth-host --root /var/lib/hearth-spike --pool hearthspike"
mkdir -p "$rec/probes"
g0=$(cat "$rec/gateway.jsonl" 2>/dev/null | wc -l); o0=$(cat "$rec/otlp.jsonl" 2>/dev/null | wc -l)
sudo $HH machine ssh "$m" -- "rm -f /tmp/hearth-token.log"
t0=$(date +%s.%N)
sudo $HH machine ssh "$m" -- "cd /root/work 2>/dev/null || mkdir -p /root/work && cd /root/work; $cmd" > "$rec/probes/$name.out" 2>&1
rc=$?
t1=$(date +%s.%N)
sleep "${FLUSH:-7}"
g1=$(cat "$rec/gateway.jsonl" 2>/dev/null | wc -l); o1=$(cat "$rec/otlp.jsonl" 2>/dev/null | wc -l)
helper=$(sudo $HH machine ssh "$m" -- "cat /tmp/hearth-token.log 2>/dev/null | wc -l")
python3 - "$rec" "$name" "$rc" "$t0" "$t1" "$g0" "$g1" "$o0" "$o1" "$helper" "$cmd" <<'EOF'
import json, sys
rec, name, rc, t0, t1, g0, g1, o0, o1, helper, cmd = sys.argv[1:]
row = {"probe": name, "cmd": cmd, "exit": int(rc), "seconds": round(float(t1) - float(t0), 2),
       "gateway_rows": [int(g0) + 1, int(g1)], "otlp_rows": [int(o0) + 1, int(o1)], "helper_runs": int(helper)}
open(f"{rec}/probes.jsonl", "a").write(json.dumps(row) + "\n")
print(json.dumps(row))
EOF
tail -c 600 "$rec/probes/$name.out"; echo
