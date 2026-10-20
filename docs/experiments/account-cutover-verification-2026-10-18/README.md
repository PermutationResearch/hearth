# Account-cutover verification — 2026-10-18

**The Linux/PostgreSQL/Firecracker account-cutover functional acceptance gate passed for the tested Ubuntu/NixOS fixtures.** The disconnect fixture now produces a real SSH transport failure without changing guest permissions. Thread, teammate and console smokes completed sequentially; the coordinator independently reviewed the final logs, source/binary continuity and cleanup.

**No commit, push or release is authorized or performed.** Passing this prerequisite is not production release approval or completion of slice 3. Nix remains blocked on an authorized dedicated remote-builder destination and scoped identity; fcnest is not a builder fallback.

## Results and scope

| Check | Observed result |
|---|---|
| Linux workspace binaries and embedded console | Built successfully; resource-bounded profile below |
| Selected PostgreSQL suites | **79 passed, 0 failed**: AHP 7, console API 12, console telemetry 6, migrations 7, people/accounts 10, routines 8, teammates 10, thread tools 19 |
| Ubuntu + NixOS SSH/account smoke | **27 passed, 1 explicit skip**, `SMOKE PASSED` |
| Repaired thread smoke | **50 passed, 0 failed**, including the retained SSH papercut assertion |
| Strengthened teammate smoke | **31 passed, 0 failed**; browser **3 passed, 1 deliberate skip** |
| Final console smoke | **4 passed, 26 skipped, 0 failed**, `CONSOLE SMOKE PASSED` |
| Final console application/E2E TypeScript | Passed after the test-only console correction |
| Machines UI local checks | Production build and TypeScript passed; **27 focused tests passed** |
| Smoke shell syntax | Passed for threads, teammates and console; coordinator also checked scoped diff whitespace |
| Commit/push hooks | Not run: no commit or push attempted |

The SSH smoke proves personal logins and machine-scoped certificates, refusal of root login, private homes, grant/revocation behavior, account locking with retained homes, certificate/audit records, and actual NixOS sudo grant/revoke and stop/start activation. **Ubuntu sudo execution is skipped because that fixture has no sudo binary**; it is not counted as passing execution coverage. The teammate phone flow deliberately omits the browser ask so only desktop consumes that scripted reply. The console's 26 skips are other scenario-gated browser tests, not 26 additional passes; both done-means and starter-only approval flows passed on desktop and phone.

R2 remains starter-only steering, with other authorized editors able to read/cancel but not approve another person's commands. R3 remains owner-equivalent authority for shared verification commands and legacy-command review. The fixes did not grant sudo to thread people or remove account/authority assertions.

This is **Ubuntu/NixOS account-cutover evidence**, not account support across all seven reported guest operating systems. Existing `/root` threads still require explicit workspace/data/ownership migration; this run does not certify an arbitrary user's legacy file migration. It does not prove a backup subsystem, native provider recovery, gateway grants/budgets, remote Nix builds, fully optimized packaging or market readiness.

## Red evidence and minimal repairs

### Thread disconnect

The earlier thread run passed 37 checks and failed the SSH papercut assertion. Its fixture attempted to stop sshd from the now-unprivileged thread account, so it did not disconnect SSH. A nonzero shell command would not prove a transport failure, and request counts alone could hide a scripted expectation refusal recorded as `reply:null`.

The repaired fixture waits for the starter's pending approval, identifies the owned machine's top-level `.tap`, temporarily extends the machine idle limit to avoid the two-second sweeper replacing the connection, and takes that TAP down before approving the `true` probe. It verifies the same interface index remains down through the SSH attempt and that the probe failed before guest execution. The original SSH papercut check remains and observed exactly one event. TAP restoration runs on the success path and in the EXIT trap **before** ordinary smoke cleanup; signal handlers exit through that trap.

The passing run also requires exact non-null scripted reply indices **0–21**, all 22 model ledger rows settled successfully, and all eight expected final answers. The teammate run now requires exact indices **0–5**, settled successful model outcomes and the routine answer `the routine ran`; routine idle state alone is not success evidence.

### Console controlled checkbox

Console attempt 1 produced **2 failed, 2 passed, 26 skipped**. Both done-means flows failed at Playwright's immediate `sudo.check()` postcondition, while both starter-only approval flows passed. Private traces showed the sudo PATCH returned HTTP 200; the checkbox is controlled by the server-refreshed account record and can remain unchecked while that mutation settles.

The only correction was test-side: click once, then retain `await expect(sudo).toBeChecked()` to wait for the authoritative state. All later account, role, lifecycle, revocation and audit assertions remain. No production account code or frozen binary changed. TypeScript and the console rerun passed. Threads and teammates were **not rerun** after this unrelated E2E-only amendment, as requested. Both red attempts and traces remain private and were not overwritten.

## Source and binary continuity

Current guest candidate: `/home/cno.guest/hearth-account-cutover-20261018-RwslHdXf`. Frozen binaries: its `frozen/release` directory. The final full source archive before the console-only amendment has SHA-256 `6bd6859f2ac1574479ccbd07b0dd10f5ab05dc664c1d67f079ecaa06b918ba99`; its 487-file snapshot manifest is retained privately. That archive alone is **not** the final amended test input.

[Final source continuity](final-source-continuity.json) records **351 source/build/test files with zero candidate mismatches**, aggregate SHA-256 `8dd2113d82af6e87767edd332178544ebc4a638995a3a988eabfb516372a16ca`. Only `web/console/e2e/console.spec.ts` changed since the pre-console review. OMP also checked the final manifest against the local files with zero mismatches. Report/plan outputs are outside this execution manifest. [Rust continuity](rust-source-continuity.json) records 230 Rust/Cargo files unchanged from the previous live-data verification.

The earlier PostgreSQL/SSH candidate is preserved at `/home/cno.guest/hearth-account-proof-9cBUIYsl`. OMP compared 215 Rust/SQL/Cargo inputs between it and the current candidate with zero mismatches; CLI, host and testmodel hashes also match exactly. The newer control binary embeds the current console, including Machines presentation. Thus the earlier database and Ubuntu/NixOS SSH results are retained with explicit continuity evidence rather than represented as reruns.

| Frozen binary | SHA-256 |
|---|---|
| `hearth-control` | `0ec998029d8924888c7d49c6dcb16a318a91e395b9022bd59381b3fa68807b8f` |
| `hearth` | `0cf4c79c0673e17bc80c2d8c7d761e1ba3a85ecb361a8ef23ef863b0b0fbbad1` |
| `hearth-host` | `457916027848df8fcb9af89d1344a5b982758bebb87c6e7c1a3511a06ba28bd4` |
| `hearth-testmodel` | `e0f696ff10534b90a159240bcfac57fa7e09de6b90140a779f882354ac3a9e72` |

Binaries were frozen from Cargo compiler-artifact events while its target lock was held. The coordinator independently rehashed all four after the final run. [Coordinator review](coordinator-review.json) contains red/green log hashes, exact counts, continuity and cleanup findings. These are derived records; no raw authenticated trace is published here.

## Environment and reproduction

Linux aarch64 fcnest, Ubuntu 24.04 host, PostgreSQL 16.15, Firecracker 1.17.0, Node 24.21.0. Rust verification used `--release --locked -j1 --config 'profile.release.package.hearth-control.opt-level=0'`. **This proves functional behavior of these binaries, not a fully optimized final control-plane package or performance.** Models were loopback scripted fixtures; no paid provider requests or production credentials were used.

The eight PostgreSQL suites ran serially against the actual database, not a mock:

```bash
export HEARTH_TEST_DATABASE_URL='host=/var/run/postgresql dbname=postgres'
cargo test --release --locked -j1 \
  --config 'profile.release.package.hearth-control.opt-level=0' \
  -p hearth-control --test people_accounts --test migrations \
  --test thread_tools --test teammates --test routines --test ahp \
  --test console_api --test console_telemetry -- --test-threads=1
```

Run smokes only with coordinated exclusive ownership of pool `hearthe2e` and ports 8080/5556/9177/9178. The original SSH run used the earlier candidate's matching frozen CLI/host/testmodel and these image arguments:

```bash
bash scripts/smoke-ssh.sh \
  --kernel "$HOME/fc/vmlinux" \
  --rootfs-squashfs "$HOME/fc/rootfs.squashfs" \
  --nixos-kernel /nix/store/hp2bwh7pw3v2f02gr48r06i9hxarcybd-vmlinux-6.1.188 \
  --nixos-rootfs-ext4 /nix/store/zal6i4vriplhz8x351ydzdc9kipvwg8d-ext4-fs.img
```

The repaired sequence used the current candidate and isolated frozen binaries, without replacing the global host installation or shared checkouts. Refuse pre-existing test state or occupied reserved ports before starting; use fresh private output directories to preserve previous attempts:

```bash
umask 077
cd "$HOME/hearth-account-cutover-20261018-RwslHdXf"
export PATH="$HOME/.nix-profile/bin:$PATH"
export CARGO_TARGET_DIR="$PWD/frozen"
export HEARTH_E2E_HOST_BIN="$CARGO_TARGET_DIR/release/hearth-host"
EVIDENCE="$HOME/hearth-account-cutover-evidence-20261018"
bash scripts/smoke-threads.sh --kernel "$HOME/fc/vmlinux" \
  --rootfs-squashfs "$HOME/fc/rootfs.squashfs"
bash scripts/smoke-teammates.sh --kernel "$HOME/fc/vmlinux" \
  --rootfs-squashfs "$HOME/fc/rootfs.squashfs" --out "$EVIDENCE/teammates-browser"
bash scripts/smoke-console.sh --kernel "$HOME/fc/vmlinux" \
  --rootfs-squashfs "$HOME/fc/rootfs.squashfs" --out "$EVIDENCE/console-browser-after-fix"
```

## Cleanup and handoff

At **15:11:45 UTC**, the coordinator verified all four reserved ports clear, no `hearthe2e` pool, no test state/image, no smoke databases or `hth` TAPs, and no active smokes. The TAP fault was restored before cleanup. No more guest smokes are queued by this task. The coordination note is `/home/cno.guest/hearth-verification-coordination-20261018.txt`.

Raw logs, red test inputs and authenticated Playwright traces remain in `/home/cno.guest/hearth-account-cutover-evidence-20261018` (private, mode 0700). Source candidates, both chats' frozen binaries and earlier evidence are preserved. fcnest remains running at its temporary **2.5 GiB** memory setting; coordinate restoration to the original 4 GiB once shared work is idle, not during an active session.

The separate [live-data report](../live-data-verification-2026-10-18/README.md) remains the evidence for `/usage`, context/compaction and streamed tasks. This gate removes the account-proof prerequisite only. Slice 3's unimplemented gateway/grant/budget/provider work is not implicitly enabled, and no further feature work, commit, push or release is authorized by this handoff.
