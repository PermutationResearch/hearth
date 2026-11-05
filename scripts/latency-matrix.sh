#!/usr/bin/env bash
# Latency matrix: timings for the operations that differ between Hearth and a
# hosted dev-machine product, measured the same way each time, written as raw
# samples (samples.csv) plus a median/p95 table (latency_matrix.py).
#
#   scripts/latency-matrix.sh --kernel vmlinux --rootfs-squashfs ubuntu.squashfs \
#     --iterations 20 --out /tmp/latency --commit <sha>
#
# `--commit` is the source identity the table belongs to. It is required in
# practice for a synced VM copy, which has no .git: without it the recorded
# commit is `unknown`. `phases.csv` beside `samples.csv` holds the host's
# create/start phase stamps (appliance session, VMM spawn, SSH ready) and the
# guest's own uptime at the first command.
#
# Add --trace to see every command as it runs. A step that fails prints its
# line and command; a missing prerequisite exits 2 and names the file or tool.
#
# Run on the Linux host (or in fcnest via scripts/lima-dev.sh), because every
# operation here needs Firecracker, KVM and ZFS. It shares ports 8080 and 5556
# with the other smokes: never run it beside one. The guest image is disposable
# and the run deletes the machines it made.
#
# What is measured, and what is deliberately not:
#   cold_start, machine_create, machine_start   create + boot to an SSH answer
#   wake                                        a stopped machine, from connect
#   ssh_cert_first_command                      running machine: cert + command
#   tool_roundtrip                              user message -> tool.result journaled
#   checkpoint                                  host RPC, ZFS snapshot
#   restore                                     HTTP restore to a published checkpoint
#   thread_open_sse                             SSE connect -> first stored event
# Excluded: model inference (the scripted model answers in microseconds), a
# person's approval wait, and any path the source has not composed (native
# gateway, multi-host). `restore` is not run unless named in --ops: it keeps
# the replaced disk on purpose, and mixing it into another op's setup would
# change those numbers.
set -euo pipefail

ITER=20 WARMUP=2 OUT="" OPS="" KERNEL="" SQUASH="" DRY_RUN=no DOCTOR=no COMMIT=""
while [ $# -gt 0 ]; do
  case "$1" in
    --iterations) ITER="$2"; shift 2 ;;
    --warmup) WARMUP="$2"; shift 2 ;;
    --out) OUT="$2"; shift 2 ;;
    --ops) OPS="$2"; shift 2 ;;
    --commit) COMMIT="$2"; shift 2 ;;
    --dry-run) DRY_RUN=yes; shift ;;
    --doctor) DOCTOR=yes; shift ;;
    --trace) set -x; shift ;;
    --kernel) KERNEL="$2"; shift 2 ;;
    --rootfs-squashfs) SQUASH="$2"; shift 2 ;;
    --list-ops) printf '%s\n' \
      'cold_start               create + boot to an SSH answer' \
      'machine_create           the ZFS clone of the image (part of cold_start)' \
      'machine_start            Firecracker boot to SSH (part of cold_start)' \
      'wake                     a stopped machine, from connect' \
      'ssh_cert_first_command   running machine: certificate fetch + command' \
      'tool_roundtrip           person message -> tool.result journaled (scripted model)' \
      'checkpoint               host RPC: a ZFS snapshot of the disk' \
      'cache_fsync_4k           guest: median of 200 4 KiB write+fsync, ms' \
      'cache_fsync_1m           guest: median of 200 1 MiB write+fsync, ms' \
      'cache_write              guest: 128 MiB sequential write + fsync, ms' \
      'restore                  HTTP restore to a published checkpoint (runs alone)' \
      'thread_open_sse          SSE connect -> first stored event'; exit 0 ;;
    *) sed -n '2,9p' "$0"; exit 2 ;;
  esac
done
WANT_RESTORE=no
case " ${OPS} " in *" restore "*) WANT_RESTORE=yes ;; esac
if [ -z "$OPS" ]; then
  OPS="cold_start wake ssh_cert_first_command tool_roundtrip checkpoint thread_open_sse"
elif [ "$WANT_RESTORE" = yes ] && [ "$(printf '%s' "$OPS" | wc -w)" -gt 1 ]; then
  echo "restore runs alone: with checkpoints kept, every other number would include one" >&2
  exit 2
fi
doctor() { # what this machine actually has; no arguments needed
  local tool where
  echo "host: $(uname -n)  $(uname -s) $(uname -m)"
  echo "kernel: $(uname -r)"
  if [ -e /dev/kvm ]; then echo "kvm: yes"; else echo "kvm: NO"; fi
  for tool in zfs zpool firecracker psql python3 jq curl ssh sudo; do
    where=$(command -v "$tool" 2>/dev/null || true)
    if [ -z "$where" ]; then
      for where in /usr/local/sbin /usr/sbin /sbin /usr/local/bin; do
        [ -x "$where/$tool" ] && break
        where=""
      done
    fi
    printf '%-15s %s\n' "$tool:" "${where:-NOT FOUND}"
  done
  if command -v lsmod >/dev/null 2>&1; then
    lsmod 2>/dev/null | awk '$1=="zfs"{print "zfs module:     loaded"; found=1}
      END{if(!found) print "zfs module:     not loaded"}'
  fi
  if sudo -n true 2>/dev/null; then echo "sudo auth:      passwordless (ok)"
  else echo "sudo auth:      needs a password; the run needs NOPASSWD or root"; fi
  echo "release build:  ${TARGET:-?}/release"
  echo "images:         ${HOME}/fc"
  if [ -d "$HOME/fc" ]; then ls -1 "$HOME/fc" | sed 's/^/  /'; else echo "  no ~/fc directory"; fi
  [ -n "$KERNEL" ] && printf 'kernel arg:     %s %s\n' "$KERNEL" "$([ -e "$KERNEL" ] && echo '(exists)' || echo '(MISSING)')"
  [ -n "$SQUASH" ] && printf 'rootfs arg:     %s %s\n' "$SQUASH" "$([ -e "$SQUASH" ] && echo '(exists)' || echo '(MISSING)')"
}
if [ "$DOCTOR" = yes ]; then
  source "$(dirname "$0")/lib/e2e.sh"
  doctor
  exit 0
fi
[ -n "$KERNEL" ] && [ -n "$SQUASH" ] || { sed -n '2,9p' "$0"; exit 2; }
[ "$ITER" -ge 1 ] || { echo "--iterations must be at least 1" >&2; exit 2; }
OUT="${OUT:-latency-$(date +%Y%m%dT%H%M%S)}"
case "$OUT" in
  /Users/*) echo "latency-matrix: $OUT is a Mac path, expanded before the VM saw it." >&2
            echo "  Inside the VM pass a guest path, such as --out /tmp/latency." >&2
            exit 2 ;;
esac
plan() { # what the selected operations would run; no host needed
  echo "kernel: $KERNEL"
  echo "rootfs: $SQUASH"
  echo "iterations: $ITER (warm-up $WARMUP discarded)"
  case " $OPS " in *" cold_start "*|*" machine_create "*|*" machine_start "*)
    echo "cold_start:       POST .../teams/acme/machines (in a browser session) --image ubuntu --mem-mib 512"
    echo "                  hearth machine start acme/lat-cold-N   (waits for SSH)"
    echo "                  hearth machine stop + delete            (untimed cleanup)" ;; esac
  case " $OPS " in *" wake "*|*" ssh_cert_first_command "*)
    echo "wake:             POST .../machines/lat/stop (in a browser session)"
    echo "                  ssh -F \$ALICE/hearth/ssh_config lat.acme.hearth true" ;; esac
  case " $OPS " in *" tool_roundtrip "*|*" thread_open_sse "*)
    echo "tool_roundtrip:   hearth thread new acme/lat \"call N\" --attach   (scripted model)"
    echo "                  psql -tAc \"SELECT round(extract(epoch FROM"
    echo "                    (max(at) FILTER (WHERE kind='tool.result') - min(at))) * 1000, 3)"
    echo "                    FROM thread_events WHERE thread_id='<id>'\"" ;; esac
  case " $OPS " in *" checkpoint "*)
    echo "checkpoint:       printf '{\"op\":\"checkpoint\",\"name\":\"lat\",\"id\":\"<32 hex>\"}' | sudo hearth-host rpc"
    echo "                  then release_checkpoint, so the snapshots stay bounded" ;; esac
  case " $OPS " in *" restore "*)
    echo "restore:          curl -X POST .../teams/acme/machines/lat/restore -d '{\"checkpoint\":\"<uuid>\"}'"
    echo "                  (needs a published checkpoint, so its turn keeps checkpoints)" ;; esac
  case " $OPS " in *" thread_open_sse "*)
    echo "thread_open_sse:  curl -sN -H 'Authorization: Bearer <token>' .../threads/<id>/events?after=0"
    echo "                  until the first 'id:' line" ;; esac
}
if [ "$DRY_RUN" = yes ]; then plan; exit 0; fi
case "$(uname -s)" in
  Linux) ;;
  *) echo "latency-matrix: this is $(uname -s), not the measurement host." >&2
     echo "  The matrix needs Linux with /dev/kvm and ZFS. Use --dry-run here," >&2
     echo "  or run the script on the host that has them." >&2
     exit 2 ;;
esac
[ -e /dev/kvm ] || { echo "latency-matrix: /dev/kvm is missing; Firecracker cannot boot a machine here" >&2; exit 2; }
mkdir -p "$OUT" || {
  echo "latency-matrix: cannot create the output directory: $OUT" >&2; exit 2; }

WORK=$(mktemp -d)
source "$(dirname "$0")/lib/e2e.sh"
trap 'status=$?; echo "latency-matrix: failed at line $LINENO: $BASH_COMMAND (exit $status)" >&2' ERR
trap 'e2e_on_exit $?' EXIT
TESTMODEL="$TARGET/release/hearth-testmodel"
need() { # need <what> <path...>; a missing prerequisite is named, not a bare exit 1
  local what="$1"; shift
  for path in "$@"; do
    [ -e "$path" ] || { echo "latency-matrix: missing $what: $path" >&2; exit 2; }
  done
}
have() { # have <command>: PATH, plus the sbin directories a non-root login shell lacks
  command -v "$1" >/dev/null && return 0
  local dir
  for dir in /usr/local/sbin /usr/sbin /sbin /usr/local/bin; do
    [ -x "$dir/$1" ] && return 0
  done
  return 1
}
for item in python3 jq psql curl ssh sudo zfs; do
  have "$item" || {
    echo "latency-matrix: $item is not installed here (PATH and /usr/sbin, /sbin); this needs the KVM/ZFS host" >&2
    exit 2; }
done
ZFS_BIN="$(command -v zfs || true)"
[ -n "$ZFS_BIN" ] || for dir in /usr/local/sbin /usr/sbin /sbin; do
  if [ -x "$dir/zfs" ]; then ZFS_BIN="$dir/zfs"; break; fi
done
FC="${HEARTH_FIRECRACKER:-/usr/bin/firecracker}"
[ -x "$FC" ] || have firecracker || {
  echo "latency-matrix: no firecracker binary at $FC or on PATH (set HEARTH_FIRECRACKER)" >&2; exit 2; }
sudo -n true 2>/dev/null || {
  echo "latency-matrix: sudo needs a password here, and this run calls it unattended." >&2
  echo "  Run inside an interactive VM shell with passwordless sudo, or as root." >&2
  exit 2; }
need "kernel" "$KERNEL"
need "rootfs" "$SQUASH"
need "release build" "$HEARTH" "$TARGET/release/hearth-control" "$TESTMODEL"
SYSTEM="hearth"
SAMPLES="$OUT/samples.csv"
printf 'system,operation,iteration,ms,ok,note\n' > "$SAMPLES"
ALICE_ID=08a8684b-db88-4b73-90a9-3cd1661f5466
MACHINE="lat"

# Bash's clock, not date(1): uutils date (Ubuntu 26.04) ignores %6N's width.
now_us() { local t=$EPOCHREALTIME; echo "${t//[.,]/}"; }
elapsed_ms() { awk -v a="$1" -v b="$2" 'BEGIN{ printf "%.3f", (b - a) / 1000 }'; }
record() { # record <op> <iteration> <ms> <ok> <note>
  local note="${5//\"/}"; note="${note//,/;}"
  printf '%s,%s,%s,%s,%s,"%s"\n' "$SYSTEM" "$1" "$2" "$3" "$4" "$note" >> "$SAMPLES"
}
# Phase stamps from the host's own `create`/`start` timeline
# (`host/timings.rs`, read with the read-only `timings` RPC op). One row per
# iteration, empty cells where a phase did not happen (a start without an
# appliance session) and `ok=false` where the start failed.
PHASES="$OUT/phases.csv"
printf 'system,kind,iteration,request_ms,appliance_start_ms,appliance_end_ms,vmm_spawned_ms,ssh_ready_ms,ok,guest_uptime_ms\n' > "$PHASES"
host_timings() { # host_timings <host machine name>
  printf '{"op":"timings","name":"%s"}' "$1" | sudo $E2E_HH rpc 2>/dev/null || true
}
guest_uptime_ms() { # guest_uptime_ms <machine>: the guest's own boot time at the command
  local value
  value=$(XDG_CONFIG_HOME="$ALICE" ssh -F "$CFG" -o BatchMode=yes -o ConnectTimeout=20 \
    "$1.acme.hearth" "cut -d' ' -f1 /proc/uptime" 2>/dev/null) || return 0
  awk -v s="$value" 'BEGIN{ if (s=="") exit; printf "%.0f", s*1000 }'
}
record_phases() { # record_phases <cold|wake> <iteration> <rpc json> [guest uptime ms]
  local kind=$1 iteration=$2 json=$3 uptime=${4:-}
  if [ -n "$json" ] && jq -e '.ok == true and (.result.start != null)' >/dev/null 2>&1 <<<"$json"; then
    jq -r --arg kind "$kind" --argjson i "$iteration" --arg up "$uptime" '
      .result.start as $s | ($s.marks_ms // {}) as $m |
      ["hearth", $kind, ($i|tostring),
       ($m.request // "" | tostring),
       ($m.appliance_start // "" | tostring),
       ($m.appliance_end // "" | tostring),
       ($m.vmm_spawned // "" | tostring),
       ($m.ssh_ready // "" | tostring),
       (($s.ok // false) | tostring), $up] | @csv
    ' <<<"$json" >> "$PHASES" 2>/dev/null && return
  fi
  printf 'hearth,%s,%s,,,,,,,false,%s\n' "$kind" "$iteration" "$uptime" >> "$PHASES"
}
until_true() { # until_true <seconds> <command...>
  local deadline=$((SECONDS + $1)); shift
  until "$@"; do
    [ "$SECONDS" -ge "$deadline" ] && return 1
    sleep 0.5
  done
}
wanted() { case " $OPS " in *" $1 "*) return 0 ;; *) return 1 ;; esac; }

# --- the environment this matrix belongs to ----------------------------------
disclose() {
  local model kernel zfs fc commit dirty harness part impl
  model=$(awk -F: '/model name/{gsub(/^ +/,"",$2); print $2; exit}' /proc/cpuinfo 2>/dev/null)
  # aarch64's /proc/cpuinfo has no model name: record the vendor and part
  # numbers instead of the architecture alone.
  [ -n "$model" ] || model=$(lscpu 2>/dev/null | awk -F: '/Model name/{gsub(/^ +/,"",$2); print $2; exit}')
  if [ -z "$model" ] || [ "$model" = "-" ]; then
    impl=$(awk -F: '/CPU implementer/{gsub(/^ +/,"",$2); print $2; exit}' /proc/cpuinfo 2>/dev/null)
    part=$(awk -F: '/CPU part/{gsub(/^ +/,"",$2); print $2; exit}' /proc/cpuinfo 2>/dev/null)
    model="$(lscpu 2>/dev/null | awk -F: '/Vendor ID/{gsub(/^ +/,"",$2); print $2; exit}') ${impl:+implementer=$impl }${part:+part=$part }($(uname -m))"
  fi
  kernel=$(uname -r)
  zfs=$("$ZFS_BIN" version 2>/dev/null | head -1 || echo "zfs: unknown")
  fc=$(firecracker --version 2>/dev/null | head -1 || echo "firecracker: unknown")
  # The VM copy of this tree has no .git (scripts/lima-dev.sh sync does not
  # send it), so the measured source must be named by the runner; --commit
  # is that name. Falling back to git is for a run in a real checkout.
  commit="$COMMIT"
  if git -C "$(dirname "$0")/.." rev-parse --git-dir >/dev/null 2>&1; then
    [ -n "$commit" ] || commit=$(git -C "$(dirname "$0")/.." rev-parse --short HEAD)
    dirty="$(git -C "$(dirname "$0")/.." status --porcelain | wc -l | tr -d ' ') changed file(s)"
  else
    # scripts/lima-dev.sh sync does not copy .git: a synced tree must name
    # its source through --commit, and cannot claim a clean working tree.
    [ -n "$commit" ] || commit="${HEARTH_COMMIT:-unknown}"
    dirty="unknown (no .git in this copy; --commit names the source)"
  fi
  harness=$(sha256sum "$0" 2>/dev/null | cut -d' ' -f1 || shasum -a 256 "$0" 2>/dev/null | cut -d' ' -f1 || echo unknown)
  cat > "$OUT/environment.txt" <<EOF
commit: $commit
dirty: $dirty
harness: $harness
date: $(date -Is)
cpu: $model
cpus: $(nproc)  memory: $(awk '/MemTotal/{printf "%.0f", $2/1024}' /proc/meminfo) MiB
kernel: $kernel
$zfs
$fc
guest image: ubuntu 512 MiB, $(stat -c %s "$SQUASH" 2>/dev/null || echo '?') bytes squashfs
network: loopback (control plane) and host TAP
iterations: $ITER, warm-up discarded: $WARMUP
EOF
  cat "$OUT/environment.txt"
}

# --- one scripted model, one control plane, one login -------------------------
# `restore` needs a published checkpoint, which only a turn with [checkpoints]
# keep makes; every other op runs with checkpoints off so their numbers are not
# polluted by a snapshot at the start of each turn.
KEY="sk-hearth-latency-$(head -c 12 /dev/urandom | od -An -tx1 | tr -d ' \n')"
install -m 600 /dev/null "$WORK/model.key"
printf '%s' "$KEY" > "$WORK/model.key"
tool() { jq -nc --arg id "$1" --arg name "$2" --argjson args "$3" '{id:$id,name:$name,arguments:$args}'; }
reply() { # reply <text> [expect] [tool json ...]
  local text="$1" expect="${2:-}"; shift; [ $# -gt 0 ] && shift
  local calls="[]"
  for t in "$@"; do calls=$(jq -c --argjson t "$t" '. + [$t]' <<<"$calls"); done
  jq -nc --arg text "$text" --arg expect "$expect" --argjson calls "$calls" \
    '{text:$text,tool_calls:$calls} + (if $expect=="" then {} else {expect:$expect} end)'
}
{
  # Two replies per measured turn: one bash call, one final answer.
  for i in $(seq 1 $((ITER + WARMUP))); do
    reply "" "" "$(tool "c$i" bash '{"command":"true"}')"
    reply "done"
  done
  if [ "$WANT_RESTORE" = yes ]; then reply "checkpoint turn"; fi
} | jq -s . > "$WORK/script.json"
"$TESTMODEL" --script "$WORK/script.json" --listen 127.0.0.1:9177 --record "$WORK/requests.jsonl" \
  > "$WORK/testmodel.log" 2>&1 &
E2E_PIDS+=($!)
until_true 10 grep -q listening "$WORK/testmodel.log"

e2e_setup_host "$KERNEL" "$SQUASH"
e2e_start_dex "alice:$ALICE_ID"
E2E_EXTRA_CONFIG="default_model = \"chat\"
$([ "$WANT_RESTORE" = yes ] && printf '[checkpoints]\nkeep = 3\n')
[[models]]
name = \"chat\"
kind = \"openai-compatible\"
base_url = \"http://127.0.0.1:9177/v1\"
model = \"scripted\"
key_file = \"$WORK/model.key\"
input_usd_per_mtok = 3.0
output_usd_per_mtok = 15.0" e2e_start_control "$ALICE_ID" "$E2E_HH"
e2e_enroll_host

ALICE="$WORK/alice"
as_alice() { XDG_CONFIG_HOME="$ALICE" "$HEARTH" "$@"; }
sql() { psql -h /var/run/postgresql -d "$E2E_DB" -tAc "$1"; }
machine_state() { as_alice machine show "acme/$MACHINE" | jq -r .state; }
e2e_login "$ALICE" alice@example.test >/dev/null
as_alice team create acme Acme >/dev/null
as_alice config ssh >/dev/null
CFG="$ALICE/hearth/ssh_config"
TOKEN=$(jq -r .token "$ALICE/hearth/session.json")

disclose

# --- cold start: create, boot, answer SSH, then clean up ----------------------
if wanted cold_start || wanted machine_create || wanted machine_start; then
  for i in $(seq 1 $((ITER + WARMUP))); do
    name="lat-cold-$i"
    a=$(now_us)
    e2e_in_browser "$ALICE" machine create "acme/$name" --image ubuntu --mem-mib 512 >/dev/null
    b=$(now_us)
    as_alice machine start "acme/$name" >/dev/null
    c=$(now_us)
    if [ "$i" -gt "$WARMUP" ]; then
      record machine_create "$i" "$(elapsed_ms "$a" "$b")" 1 "ZFS clone of the image"
      record machine_start "$i" "$(elapsed_ms "$b" "$c")" 1 "Firecracker boot to SSH"
      record cold_start "$i" "$(elapsed_ms "$a" "$c")" 1 "create + start"
      host_id=$(as_alice machine show "acme/$name" | jq -r .id | tr -d - | cut -c1-12)
      record_phases cold "$i" "$(host_timings "m-$host_id")" "$(guest_uptime_ms "$name")"
    fi
    e2e_in_browser "$ALICE" machine stop "acme/$name" >/dev/null 2>&1 || true
    e2e_in_browser "$ALICE" machine delete "acme/$name" >/dev/null 2>&1 || true
  done
fi

# --- the long-lived machine for the remaining operations ----------------------
e2e_in_browser "$ALICE" machine create "acme/$MACHINE" --image ubuntu --mem-mib 512 >/dev/null
as_alice machine start "acme/$MACHINE" >/dev/null
# The host knows it as m-<first 12 hex of its id> (hearth-control host_machine_name).
HOST_MACHINE="m-$(as_alice machine show "acme/$MACHINE" | jq -r .id | tr -d - | cut -c1-12)"

# The config's ProxyCommand and cert hook are `hearth` itself: they need alice's session.
ssh_once() { XDG_CONFIG_HOME="$ALICE" ssh -F "$CFG" -o BatchMode=yes -o ConnectTimeout=180 \
  -o StrictHostKeyChecking=accept-new "$MACHINE.acme.hearth" true; }

# --- drive-cache measurements (Unsafe vs Writeback) ---------------------------
# Taken in the guest, so the host's block cache mode is the only variable. A
# row is the guest's own median over 200 flushes (or one 128 MiB write), not
# an SSH round trip.
guest_metric() { # guest_metric <script> [args...]
  local script=$1; shift
  XDG_CONFIG_HOME="$ALICE" ssh -F "$CFG" -o BatchMode=yes -o ConnectTimeout=60 \
    "$MACHINE.acme.hearth" python3 - "$@" <<<"$script" 2>/dev/null
}
fsync_script='import os, statistics, sys, time
size=int(sys.argv[1]); n=int(sys.argv[2]); samples=[]
for _ in range(n):
    fd=os.open("/tmp/hearth-fsync", os.O_WRONLY|os.O_CREAT|os.O_TRUNC, 0o600)
    os.write(fd, b"x"*size)
    t=time.perf_counter(); os.fsync(fd); samples.append((time.perf_counter()-t)*1000)
    os.close(fd)
os.unlink("/tmp/hearth-fsync")
print("%.3f" % statistics.median(samples))'
write_script='import os, sys, time
size=int(sys.argv[1]); chunk=b"x"*(1<<20)
fd=os.open("/tmp/hearth-write", os.O_WRONLY|os.O_CREAT|os.O_TRUNC, 0o600)
t=time.perf_counter()
for _ in range(size//len(chunk)): os.write(fd, chunk)
os.fsync(fd); ms=(time.perf_counter()-t)*1000
os.close(fd); os.unlink("/tmp/hearth-write")
print("%.3f" % ms)'
if wanted cache_fsync_4k || wanted cache_fsync_1m || wanted cache_write; then
  for i in $(seq 1 $((ITER + WARMUP))); do
    if wanted cache_fsync_4k; then
      v=$(guest_metric "$fsync_script" 4096 200) || v=""
      if [ "$i" -gt "$WARMUP" ]; then
        if [ -n "$v" ]; then record cache_fsync_4k "$i" "$v" 1 "median of 200 write+fsync, 4 KiB"
        else record cache_fsync_4k "$i" 0 0 "the guest did not answer"; fi
      fi
    fi
    if wanted cache_fsync_1m; then
      v=$(guest_metric "$fsync_script" 1048576 200) || v=""
      if [ "$i" -gt "$WARMUP" ]; then
        if [ -n "$v" ]; then record cache_fsync_1m "$i" "$v" 1 "median of 200 write+fsync, 1 MiB"
        else record cache_fsync_1m "$i" 0 0 "the guest did not answer"; fi
      fi
    fi
    if wanted cache_write; then
      v=$(guest_metric "$write_script" 134217728) || v=""
      if [ "$i" -gt "$WARMUP" ]; then
        if [ -n "$v" ]; then record cache_write "$i" "$v" 1 "134217728 bytes written and fsynced"
        else record cache_write "$i" 0 0 "the guest did not answer"; fi
      fi
    fi
  done
fi

if wanted wake; then
  for i in $(seq 1 $((ITER + WARMUP))); do
    e2e_in_browser "$ALICE" machine stop "acme/$MACHINE" >/dev/null 2>&1 || true
    until_true 120 test "$(machine_state)" = stopped || {
      record wake "$i" 0 0 "the machine did not stop"; continue; }
    a=$(now_us)
    if ssh_once 2>"$WORK/ssh.err"; then b=$(now_us); ok=1 note="wake on connect"
    else b=$(now_us); ok=0 note=$(tail -1 "$WORK/ssh.err"); fi
    if [ "$i" -gt "$WARMUP" ]; then
      record wake "$i" "$(elapsed_ms "$a" "$b")" "$ok" "$note"
      record_phases wake "$i" "$(host_timings "$HOST_MACHINE")" "$(guest_uptime_ms "$MACHINE")"
    fi
  done
  [ "$(machine_state)" = running ] || as_alice machine start "acme/$MACHINE" >/dev/null
fi

if wanted ssh_cert_first_command; then
  for i in $(seq 1 $((ITER + WARMUP))); do
    a=$(now_us)
    if ssh_once 2>"$WORK/ssh.err"; then b=$(now_us); ok=1 note="certificate fetch + command"
    else b=$(now_us); ok=0 note=$(tail -1 "$WORK/ssh.err"); fi
    [ "$i" -gt "$WARMUP" ] && record ssh_cert_first_command "$i" "$(elapsed_ms "$a" "$b")" "$ok" "$note"
  done
fi

# --- the agent tool path ------------------------------------------------------
# The journal holds the two ends: the thread's first event (the person's
# message) and the tool.result written after the guest answered. The delta is
# the control-plane -> guest -> journal round trip with a scripted model.
THREADS=()
if wanted tool_roundtrip || wanted thread_open_sse; then
  for i in $(seq 1 $((ITER + WARMUP))); do
    as_alice thread new "acme/$MACHINE" "call $i" --attach \
      > "$WORK/t.out" 2> "$WORK/t.err" || true
    T=$(sed -n 's/^thread //p' "$WORK/t.err")
    [ -n "$T" ] || { record tool_roundtrip "$i" 0 0 "thread did not start: $(tail -1 "$WORK/t.err")"; continue; }
    raw=$(sql "SELECT round(extract(epoch FROM (max(at) FILTER (WHERE kind='tool.result') - min(at))) * 1000, 3) FROM thread_events WHERE thread_id='$T'")
    if [ -z "$raw" ]; then
      record tool_roundtrip "$i" 0 0 "no tool.result was journaled"
    elif [ "$i" -gt "$WARMUP" ]; then
      record tool_roundtrip "$i" "$raw" 1 "scripted model; journal at both ends"
    fi
    THREADS+=("$T")
  done
fi

if wanted thread_open_sse; then
  i=0
  for T in "${THREADS[@]}"; do
    i=$((i + 1))
    a=$(now_us)
    first=""
    while IFS= read -r line; do
      case "$line" in id:*) first="$line"; break ;; esac
    done < <(curl -sN --max-time 15 -H "Authorization: Bearer $TOKEN" \
      "$E2E_SERVER/api/v1/threads/$T/events?after=0")
    b=$(now_us)
    if [ -n "$first" ]; then ok=1 note="SSE connect to first stored event"
    else ok=0 note="no SSE event within 15 s"; fi
    if [ "$i" -gt "$WARMUP" ]; then
      record thread_open_sse "$i" "$(elapsed_ms "$a" "$b")" "$ok" "$note"
    fi
  done
fi

# --- host RPC: the ZFS snapshot itself ---------------------------------------
if wanted checkpoint; then
  for i in $(seq 1 $((ITER + WARMUP))); do
    id=$(head -c 16 /dev/urandom | od -An -tx1 | tr -d ' \n')
    a=$(now_us)
    out=$(printf '{"op":"checkpoint","name":"%s","id":"%s"}' "$HOST_MACHINE" "$id" | sudo $E2E_HH rpc 2>&1 || true)
    b=$(now_us)
    ok=$(printf '%s' "$out" | jq -r '.ok // false')
    if [ "$i" -gt "$WARMUP" ]; then
      record checkpoint "$i" "$(elapsed_ms "$a" "$b")" \
        "$([ "$ok" = true ] && echo 1 || echo 0)" \
        "running disk, host RPC: $(printf '%s' "$out" | jq -r '.error // .result.consistency // ""')"
    fi
    guid=$(printf '%s' "$out" | jq -r '.result.guid // empty')
    if [ -n "$guid" ]; then
      printf '{"op":"release_checkpoint","name":"%s","id":"%s","guid":"%s"}' "$HOST_MACHINE" "$id" "$guid" \
        | sudo $E2E_HH rpc >/dev/null 2>&1 || true
    fi
  done
fi

# --- restore: a published checkpoint, swapped back N times -------------------
# Each restore keeps the disk it replaced, by design. That is real disk growth:
# look at the note and clean up afterwards; the run does not hide it.
if [ "$WANT_RESTORE" = yes ]; then
  if [ "$ITER" -gt 10 ]; then
    echo "warning: $ITER restores keep $ITER replaced disks; check the pool afterwards" >&2
  fi
  as_alice thread new "acme/$MACHINE" "make a restore point" --attach >/dev/null 2>&1 || true
  CP=$(curl -sS -H "Authorization: Bearer $TOKEN" \
    "$E2E_SERVER/api/v1/teams/acme/machines/$MACHINE/checkpoints" \
    | jq -r '[.[] | select(.standing=="live")][0].id // empty')
  if [ -z "$CP" ]; then
    record restore 0 0 0 "no published checkpoint: the turn did not publish one"
  else
    e2e_in_browser "$ALICE" machine stop "acme/$MACHINE" >/dev/null 2>&1 || true
    for i in $(seq 1 "$ITER"); do
      a=$(now_us)
      body=$(curl -sS -o "$WORK/restore.json" -w '%{http_code}' -X POST \
        -b "$ALICE/browser-cookies" -H "Origin: $E2E_SERVER" -H "X-Hearth-CSRF: $(cat "$ALICE/browser-csrf")" \
        -H 'Content-Type: application/json' \
        --data "{\"checkpoint\":\"$CP\"}" \
        "$E2E_SERVER/api/v1/teams/acme/machines/$MACHINE/restore" || true)
      b=$(now_us)
      [ "$body" = 200 ] && ok=1 || ok=0
      record restore "$i" "$(elapsed_ms "$a" "$b")" "$ok" "replaced disk kept: $(head -c 200 "$WORK/restore.json")"
    done
  fi
fi

python3 "$(dirname "$0")/latency_matrix.py" --summarize "$OUT" > "$OUT/matrix.md"
echo
cat "$OUT/matrix.md"
echo
echo "raw samples: $SAMPLES"
echo "environment: $OUT/environment.txt"
