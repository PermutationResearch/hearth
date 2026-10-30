# One appliance session per cold start — 2026-10-30

Change: `1aae6dc` (`perf(host): write a new disk's identity in the first
start's appliance session`). Create and clone no longer boot the filesystem
appliance; the first start writes identity and accounts in one session
(`personalize_accounts`).

## Why

One cold start on `hearthtest` (nested KVM on an M4 Mac, before the change)
split as: `Personalize` appliance at create 6.8 s, `Accounts` appliance at
start 6.6 s, guest userspace to sshd 10.7 s (the guest kernel reaches init in
0.06 s), the rest about 1 s. Each appliance session's cost is the appliance's
own boot; the edits are tiny. Two sessions per cold start were 13.4 s of 25 s.

## Correctness on a real appliance (release binaries of `1aae6dc`)

- `smoke-person-commands.sh`: all 12 checks passed (first start with accounts
  goes through `personalize_accounts`).
- `smoke-visuals.sh`: 12/12, Playwright 4/4 phone and 4/4 desktop.
- Latency harness, every operation: 170 samples, 0 failed
  (`full-run-samples.csv`).
- `hearth-host` tests on Linux: every target passed; Python controller
  tests 12/12; strict clippy clean.
- Red proofs CAUGHT on Linux: the 6 new ones and the 3 whose patches were
  re-made (`scripts/regression-mutation-check.sh`, all 9 caught).

## Speed: same session, interleaved A/B

Old = slice-2 `c5a7547`, new = `1aae6dc`, each behind its own
`hearth-host-env-<old|new>` (binary, static worker, controller) on the same
VM, run old, new, old, new; `--ops 'cold_start wake' --iterations 10
--warmup 1` (`ab-*.csv`).

The Mac was under load during the A/B (load 6-9, swap 6-7 GB of 7-8 GB),
and end-to-end times drifted by 10-25 s between runs, more than the change:

| run | cold start median | create median | wake median |
|---|---|---|---|
| old-1 | 36.3 s | 11.2 s | 23.6 s |
| new-1 | 34.6 s | 0.30 s | 35.7 s |
| old-2 | 46.3 s | 14.5 s | 25.4 s |
| new-2 | 21.3 s | 0.25 s | 23.6 s |

So the effect is read from the appliance sessions themselves: each
`hearth-fs-*` unit's wall-clock time from the guest journal
(`appliance-sessions.txt`, 120 sessions, assigned to runs by time window and
to operations by position; warm-up iterations dropped), n = 20 per row:

| appliance time | old | new |
|---|---|---|
| per cold start | 23.6 s (two sessions; 14.5-34.9) | 9.5 s (one session; 7.5-14.4) |
| per wake (unchanged path) | 9.4 s (7.7-11.9) | 9.9 s (7.5-16.9) |

A cold start no longer pays one appliance boot: about 14 s under this load,
6.7 s on the quieter 10-30 morning baseline. Wake is unchanged, as it should
be (it was always one `accounts` session). Create went from 7-15 s to
0.25-0.30 s. No claim is made from a single end-to-end cold-start number.

Not production-verified: nested virtualization on a laptop. On a bare-metal
x86_64 host each appliance boot should be far shorter, so the absolute saving
shrinks there; the removed session is still pure overhead.
