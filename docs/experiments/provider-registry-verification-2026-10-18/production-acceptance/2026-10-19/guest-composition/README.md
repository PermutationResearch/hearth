# Production guest composition acceptance

Status: in progress. The new production composition test compiles; it has not passed its live native turn/accounting/recovery acceptance. Commit, push, release and native production enablement remain blocked. Nix remains independently blocked on dedicated-builder access.

## Purpose and remaining sequence

| Step | Purpose | Result Hearth needs |
|---|---|---|
| Person certificate and fixed relay | Keep machine/person identity and execution authority in Hearth | Only the exact guest/person and fixed relay authenticate; no interactive commands or forwarding |
| Native approval and effect | Carry one exact authorized action through the production `Threads`/`NativeRuntime` path | Durable, starter-only approval and an independently observed guest effect |
| Gateway accounting | Exercise the signed root ingress, grant, proxy, meter and ledger together | Exact reservations/finalizations and matching public usage |
| Interrupted approval recovery | Restart the control runner after natural lease expiry | Signed cleanup, stale approval rejection, no model/prompt/effect replay and consistent journal suffixes |
| Client projections and packaging | Finish qualified consumer and platform installation checks after the runtime proof | Consistent browser/CLI progress and reproducible adapter installation |

## Evidence established so far

- The accepted native bundle remains manifest `46de6edcf3f1ef106d16f4d8c4ebc9802dfcca489de282749ad63390ee156e4b`, archive `4a657dbb02acb76429e9327e6c3a1cbaa4fb3bb31ebbe10d1f72f41a9dca1bb8`. Full archive transfer and guest manifest/entrypoint hashes matched before certificate issuance.
- In the completed `guest-compose-20261019T053448Z` attempt, the guest root service became ready. Its full-tree startup verification consumed roughly65 seconds of CPU; the earlier25-second fixture readiness wait was insufficient. The production25-second admission-read timeout and45-second signed lease have not been relaxed.
- That attempt passed all four certificate boundary probes: alternate command returned126; expired certificate, wrong-machine principal and wrong-login returned255. Effective sshd configuration forced the fixed guard, disabled forwarding/TTY/password/keyboard-interactive authentication and ignored authorized keys. Certificate duration was240 seconds.
- The live test then failed before native ingress because fixture name `m-native-proof` violated the database's `m-` plus12 lowercase-hex contract. The harness now uses `m-202610190001`; config validation checks the same format. This is a fixture correction, not a relaxed database constraint.
- Every completed attempt removed its guest, pool, stage, key material, VMM and TAP. One delete reported a transient busy dataset; the subsequent owned-pool destruction still removed it. Bounded retry was added. The outer UID25000 identity was never created for this guest composition.
- The inherited-stdin transfer bug has an explicit [RED/GREEN proof](hearth-guest-compose-stdin-regression.json): setup subprocesses previously consumed the archive header. Setup commands now receive closed stdin. Transfers have a header guard, byte progress, bounded diagnostic output and a joined300-second watchdog.

## Admission bottleneck investigation

- Revision7 failed waiting45 seconds for the native approval. Revision8 also failed: the durable journal reports `turn.failed` with `conflict: root receipt ended before newline`, preceded by uncertain authenticated root cleanup. No model calls or provider units started. These are failed end-to-end checks, not acceptance passes.
- A reusable1MiB inventory buffer reduced startup read calls from121,916 to18,587. It retained all full-file hashes and tree/inode/ownership/link/size checks. Guest crate ordinary tests passed43/43, with26 privileged tests ignored; six privileged bundle-tree tests were separately executed and passed6/6. The other20 privileged tests were not rerun for this buffer revision.
- A bounded3-second syscall profile during the live failure recorded62 reads accounting for all sampled syscall time. Root kernel CPU dominated user CPU. Low process `read_bytes` alone does not establish that every required page was cached.
- The first diagnostic guest read256MiB from `/dev/zero` in0.31s with64KiB blocks and0.28s with1MiB blocks, including the management round trip. It issued no certificate and ran no vendor code; cleanup completed with no errors.
- Direct bundle-file reads reproduced a slowdown: the257,816,200-byte Codex binary took12.86s to read with1MiB blocks; the following SHA256 took5.97s. The285,335,616-byte Claude binary took3.59s to read and5.33s to hash. Guest memory-reclaim/refault counters were zero. Same-file128MiB comparisons showed warming from3.98s initially to0.17–0.25s on later passes across8KiB–1MiB buffers, including `O_NONBLOCK`. This does not establish an intrinsic production buffer-size fix.
- File-backed memory mapping was considered but not implemented. Readonly root ownership does not prove the backing cannot be truncated; a mapped read could SIGBUS the root service. Artifact checks, admission timeout, signed lease duration and certificate limits remain unchanged.

## Latest controlled attempt and next runnable checks

The warm-conditioned attempt `guest-compose-20261019T141600Z` aborted during artifact transfer when the Mac watchdog observed4,194,811,904 available bytes, below the4GiB floor. It never issued a certificate, performed its planned conditioning passes, started the native adapter or called the model gateway. The audit records no cleanup errors and removed the entire stage/key material, guest, pool, VMM and TAP. Independent post-run checks confirmed those resources absent and unrelated PID9740 preserved. No outer UID25000 was created.

After teardown, fcnest `fstrim -v /` returned3,868,299,264 already-free bytes to the sparse backing layer. Mac availability was still only about4.6GB afterward, below the watchdog's4GiB+800MiB admission requirement. No preserved target or unrelated application data was deleted. The native composition remains unqualified; restore storage headroom before retrying. Cold-start/resource qualification remains open regardless of a future warm functional result.

The user-required architecture validation order is now recorded in the [main plan](../../../../../plans/provider-registry-acp.md): real NixOS/Firecracker/ZFS host; supervisor lifecycle; identity; AHP/vsock durability with PostgreSQL OptChat and ZFS pi-durable; attributed keyless gateway; recovery/audit/restore/resource benchmarks. Current Ubuntu/SSH development fixtures cannot satisfy the NixOS-host or vsock architecture gates. Commit/push/release/native enablement and the separate Nix-builder restriction remain in force.

## Current inputs and controls

- Isolated Linux candidate: `/home/cno.guest/hearth-native-guest-compose-20261019T052000Z`. Its original source archive is preserved; numbered test-only overlays record each correction. Epoch archive mtimes are explicitly invalidated before Cargo verification. Final production sources were also rebuilt after advancing only isolated source mtimes.
- Revision8 production launcher SHA256: `a4cb73cca2418d20bebecb2ecb798514111b17a890ff539255f72d32469d0264`. The reusable1MiB inventory buffer reduced read calls but did not make live admission pass.
- Optimized trusted fixture/bridge SHA256: `bdc665013a9f55ce33d6ede6287575f44078dab2db573502c3cb2ad3f2644cb8`.
- Revision8 acceptance executable SHA256: `5c5134c8d3733024f73cfa1908b1b06e9aa359b97f74137abffece359fe5d5c9`. This is a compiled input, not a passing runtime result.
- One disposable Ubuntu guest,2 vCPUs/1100MiB RAM, sparse3GiB disk, separately owned700MiB pool cap. A Mac watchdog preserves the4GiB backing floor; fcnest's filesystem floor is1GiB. Shared targets, history, source, VM disks and unrelated PID9740 are preserved.
- Before each native run the harness parses the actual SSH certificate fields and checks the exact principal,240-second validity, serial, CA key, forced-command/source-address critical options and empty forwarding/TTY extensions. sshd separately enforces the same forced guard. Certificate/key/guest cleanup remains mandatory on success and failure.
- Control temporary keys and SSH scratch files use the stage's private `TMPDIR`. The test records its unique disposable database so teardown can verify removal, including after a killed test process. No existing database is dropped.
- The external scripted model endpoint is a test-only wire seam. Production authorization, root receipts, native runtime, gateway/grants/accounting and durable stores are exercised; no provider subscription or paid API is used. No positive owner verification through an arbitrary SSH command is claimed: this fixture permits only the fixed relay.

The source test is [`native_guest_acceptance.rs`](/Users/cno/hearth/crates/hearth-control/tests/native_guest_acceptance.rs), with [support](/Users/cno/hearth/crates/hearth-control/tests/native_guest_acceptance/support.rs). The audited [guest harness](hearth-native-guest-compose.py) and [Mac watchdog](hearth-run-guest-compose.py) are retained for review. Later attempts and final cleanup evidence must be added before marking this gate passed.

## Assessment 2026-10-20 (no new attempt)

No guest was started. The recorded measurements put the admission failure in
the environment, not the admission logic: inside nested virtualization on
`fcnest`, reading the 257,816,200-byte Codex binary took 12.86 s and hashing it
5.97 s, and the root service's full-tree startup verification used about 65 s of
CPU against a 25-second admission read and a 45-second lease. Both providers'
binaries are verified for every open (`bundle_verify::open` walks and hashes the
whole manifest).

Two ways forward, both owner decisions because they change what is verified
when, not how strictly:

1. Measure on the physical host (C02) first. If verification fits the existing
   bounds there, nothing changes.
2. If it does not: package one provider per bundle (C10) so an admission hashes
   only what it will run; or verify once per root-service lifetime and recheck
   each entry's inode, size and ctime on later opens. The second relies on the
   bundle staying root-owned and not writable by agent UIDs (already checked
   per entry) and must be reviewed against the guest threat model before use.

The admission timeout, lease and certificate bounds stay as they are.
