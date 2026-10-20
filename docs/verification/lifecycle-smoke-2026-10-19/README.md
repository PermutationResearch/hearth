# Lifecycle smoke resource safety

Implemented and verified with nonprivileged command fixtures on macOS arm64.
This does **not** qualify a physical NixOS/KVM/ZFS host, real appliance, guest
boot, person identity, native provider, gateway, or recovery stack. Commits,
releases and native production enablement remain blocked; Nix remains blocked
on dedicated builder access.

## What changed

`scripts/smoke-slice1.sh` now claims fresh per-run state and backing files and a
fresh pool. It refuses collisions, symlinks and unknown pool inventory; it never
adopts an existing pool and no longer passes `zpool create -f`.
Cleanup checks state/backing ownership and inode identity, a private run token,
and the recorded pool GUID. It rechecks at the destructive boundary after guest
stop. Unknown creation, failed stop/destroy, changed identity, or an outstanding
`filesystem-incomplete.json` intent preserves disks/state for reconciliation.
Broken helper-intent symlinks also block deletion. This respects the production
host's durable appliance-ownership contract rather than deleting its evidence.

INT/TERM/HUP take the EXIT cleanup path. The TERM case is exercised; INT/HUP are
configured but not independently signal-tested. SIGKILL, host failure and races
with a hostile concurrent root actor are not claimed covered. Private signing
keys are removed even with `--keep`. A real OpenSSH test checks all three issued
certificates have a positive validity interval of at most 300 seconds. The
one-minute clock-skew allowance is included (`-1m:+4m`). This changes only this
legacy smoke, not the control-plane CA's separately documented validity policy.

Before allocation, both resource filesystems must report at least 16 GiB free:
the possible 8 GiB pool growth plus an 8 GiB image-work reserve. Missing, malformed
or insufficient measurements fail closed. This is an admission check, not a
capacity reservation or a complete peak-space estimate for every input image.
Operator coordination and runtime monitoring are still required.

The script remains a **legacy root-login lifecycle smoke**. It cannot substitute
for the per-person account, forced-relay fixture or physical architecture gate,
and this source change grants no authorization to run root-login guest fixtures.
No real pool, account, guest, certificate login or privileged fixture was used
in these tests. Sparse temporary backing files allocate no 8 GiB payload.

## Evidence and replay

The immutable source hashes and selected tests are in `manifest.json`; raw test
logs and counts are in the retained `run-*/` directory. Source snapshots ending
in `.txt` are fixtures, not operator scripts. Do not execute them directly.
The replay runner verifies every snapshot hash before invoking the CLI inside
disposable external-command fixtures, preserving the shared checkout.

```sh
python3 -B scripts/test_smoke_resources.py -v
python3 -B docs/verification/lifecycle-smoke-2026-10-19/replay.py
```

| Proof | Selected tests | Observed result |
|---|---:|---|
| Original exact HEAD baseline | 9 | 8 intended assertion failures, 0 errors |
| Remove incomplete-helper protection | 3 | 3 intended assertion failures |
| Restore six-minute certificate interval | 1 | All 3 certificate subcases fail |
| Remove post-stop ownership recheck | 1 | Pool-preservation assertion fails |
| Remove capacity admission | 3 | All 3 refusal assertions fail |
| Remove TERM cleanup trap | 1 | Signal-exit/cleanup assertion fails |
| Complete immutable candidate | 22 | 22 pass, 0 failures/errors/skips |

The latest direct current-source run also passed 22/22 before replay. Baseline
and single-guard mutations ran in copies; no shared fix was removed. `checks.json`
records syntax, whitespace and lint commands. Bash/Python syntax, diff whitespace
and ShellCheck at warning/error severity passed. Full ShellCheck still reports
7 pre-existing SC2015 informational findings in the legacy lifecycle assertions;
it is **not** recorded as passed. The original script additionally had SC2045
for parsing `ls` output, removed by the owned-directory glob cleanup.
