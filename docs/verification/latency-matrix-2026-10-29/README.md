# Latency matrix: the operations that differ

Status 2026-10-29: **no cell is filled.** The harness and the method exist; the
timings do not. A comparison is not ready until the numbers below are measured
on the host named in `environment.txt`, with the raw samples kept beside them.

## Why there are no numbers yet

**Update 2026-10-30:** fcnest now has ZFS, Firecracker and passwordless
sudo, but it still cannot run this harness: its systemd 255 refuses the
filesystem helper's `PrivatePIDs=` (systemd 257), so `image import` fails.
The table below is the 10-29 state.

Every operation in this matrix needs Firecracker, KVM and ZFS. This review ran on
the macOS workstation, where none of the three exists, and the two available
Linux candidates were not usable:

| Candidate | State when checked | Why it could not be measured |
|---|---|---|
| `fcnest` (Lima, aarch64, nested virt) | Doctor run 2026-10-29 inside the guest: `lima-fcnest`, kernel `6.8.0-134-generic`, KVM yes, Postgres present, but **no `zfs`, no `zpool`, `zfs` module not loaded, no `firecracker`** | Nothing can boot without them, so the matrix cannot run there; a nested aarch64 boot is also a different hardware class from the x86_64 host a Codespaces/Gitpod/Coder comparison runs on. This contradicts `docs/BRIEFING.md` §6, which lists Firecracker and ZFS in that VM |
| `hbfleet01a16` (Lima, 2 vCPU) | `Stopped` | Docker fleet worker, not a KVM/ZFS Firecracker host |
| macOS workstation | running | no `/dev/kvm`, no ZFS |

The documented gate host (x86_64, KVM, ZFS, journald 257+) has never been
supplied; `docs/operations/real-stack-host.md` describes it. So the honest
state is: **not measured**, not "fast" and not "slow".

## What is measured

Raw rows go to `samples.csv` as `system,operation,iteration,ms,ok,note`. Failed
samples are kept in the file and excluded from the statistics, and the count is
printed, so a run that half-failed cannot look clean.

| Operation | Ends when | What it includes |
|---|---|---|
| `cold_start` | a command answers over SSH | ZFS clone of the image, Firecracker boot, guest sshd |
| `machine_create` / `machine_start` | the halves of the above | disclosure only; not a separate headline |
| `wake` | a command answers over SSH | the control plane starting a stopped machine (boot, since Hearth has no memory snapshots) |
| `ssh_cert_first_command` | a command answers over SSH | five-minute certificate fetch, then the connection |
| `tool_roundtrip` | `tool.result` is in the journal | control plane → guest → journal, with a scripted model |
| `checkpoint` | the host RPC returns | one ZFS snapshot of the machine's disk |
| `restore` | the HTTP restore returns | disk swap to a checkpoint; the replaced disk is kept |
| `thread_open_sse` | the first stored event arrives | console attach over SSE |

`restore` runs alone: it keeps the replaced disk, and the run needs a published
checkpoint, which means checkpoints on for its turns. Mixing it into another
operation's setup would change that operation's numbers.

## What is excluded, and says so

- **Model inference.** A scripted model answers in microseconds; no provider is
  timed. A real provider's time is a different chart.
- **A person's approval wait.** That is a human process, not a platform latency.
- **Paths the source has not composed.** The keyless native gateway and
  multi-host placement are not in this matrix because they do not run yet.
- **Fleet scale.** Every number here is one host and one machine. No claim about
  a hundred parallel workers follows from it.

## Method

- Same host for every Hearth sample, named and dated in `environment.txt`
  (CPU model, cores, RAM, kernel, ZFS and Firecracker versions, guest image
  size, commit).
- `--iterations 20`, two warm-up iterations discarded per operation.
- Median and nearest-rank p95, with the sample count in every cell. A number
  without `n` is not accepted.
- `samples.csv` and `environment.txt` are published with the table; the table is
  generated from them by `scripts/latency_matrix.py`, never typed by hand.
- A chart is refused with fewer than two systems that measured the same
  operation. One system is a table, not a comparison.

## Competitors: named, versioned, same measurement points

The harness writes `system` per row, so the same CSV format fills the other
columns. Each competitor needs the same host class (the self-hosted box's CPU,
RAM and disk), the same region as that box, the same guest image content, and
the same endpoints. Versions are recorded per run; pin them before starting.

| System | Cold start | Wake | SSH/exec + first command | Tool round-trip | Checkpoint | Restore | Thread open |
|---|---|---|---|---|---|---|---|
| Hearth | create + start to SSH | connect to a stopped machine | certificate + command | journaled `tool.result` | host RPC | HTTP restore | SSE first event |
| GitHub Codespaces | create from a prebuild, to the first exec | resume a stopped codespace | not applicable: no certificate flow; record `not measured` | first agent tool result in the task log | not exposed; `not measured` | not exposed; `not measured` | session open to the first event |
| Gitpod | workspace start from a snapshot, to the first exec | restart a stopped workspace | plain SSH if enabled, else `not measured` | first agent tool result | not exposed; `not measured` | not exposed; `not measured` | workspace open to the first event |
| Coder (self-hosted, same host class) | template create + start, to SSH | stop/start a workspace | SSH + first command | agent tool result in the workspace | `workspace stop` if snapshots are enabled | not exposed by default; `not measured` | workspace connect to the first event |
| Plain Firecracker/ZFS box (control) | `firecracker` + `zfs clone` by hand, to SSH | poweroff + boot | raw SSH | `ssh <guest> true` | `zfs snapshot` | `zfs clone` swap | not applicable |

A `not measured` cell is not a zero and not a win. Codespaces and Gitpod do not
expose a checkpoint or restore operation, so those cells stay empty and the
comparison states that rather than implying an advantage.

## Running it

On the host, from the repository root:

```sh
scripts/latency-matrix.sh --kernel vmlinux --rootfs-squashfs ubuntu-24.04.squashfs \
  --iterations 20 --out /tmp/latency
```

From the Mac, through the Lima wrapper (the VM's own `~`, not the Mac's):

```sh
cd /Users/cno/hearth                       # the repo root, not docs/
scripts/lima-dev.sh install
scripts/lima-dev.sh shell bash scripts/latency-matrix.sh \
  --kernel ~/fc/vmlinux --rootfs-squashfs ~/fc/ubuntu-24.04.squashfs \
  --iterations 20 --out /tmp/latency
limactl copy fcnest:/tmp/latency ./latency
```

Do not write `--out ~/latency` there: the Mac shell expands `~` before the
guest sees it, so the guest tries to create `/Users/...`. The harness refuses
a `/Users/` path and names the cause. A `nix.sh: No such file` line from the
guest's login shell is harmless.

The nested aarch64 VM is a Hearth baseline, not the competition comparison:
it is a different hardware class from the x86_64 host the other columns need.

Then, with a competitor's samples in the same format:

```sh
scripts/latency_matrix.py --compare /tmp/latency/samples.csv /tmp/codespaces/samples.csv
```

The self-check runs anywhere, with no host and no temp directory:

```sh
scripts/latency_matrix.py --self-check
```

## What would make this acceptable

1. One table, operation × system, median / p95 / n, generated from the CSVs.
2. One small chart for the four largest differences, with counts visible.
3. A caption naming the commit, the host, the date, and the words
   "not production-verified".
4. Raw samples published beside both, so a reader can recompute the table.

Until items 1–4 exist, the comparison is not shown.
