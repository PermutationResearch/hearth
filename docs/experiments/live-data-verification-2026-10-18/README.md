# Live-data verification — 2026-10-18

Live-data functional acceptance passed. **The separate account-cutover smoke gate subsequently passed for the tested Ubuntu/NixOS fixtures; no commit, push or release is authorized. Nix remains blocked on authorized dedicated remote-builder access, without a fcnest fallback.** No commit, push or release was performed. See the [account-cutover report](../account-cutover-verification-2026-10-18/README.md) for the later independently reviewed proof and its limits.

## Verified behavior

The final smoke used actual Dex login, PostgreSQL, the running Hearth HTTP/SSE service, its embedded console and loopback scripted model/compressor servers. It used the existing Firecracker host/image fixture without rebuilding any guest image. The telemetry scenario itself uses control-plane tools; it does not establish guest boot, remote Nix builds or production provider compatibility.

Both desktop/light (1280×800) and phone/dark (375×812) passed, including axe WCAG A/AA checks and no sideways scroll:

- Local `/usage` navigation sends no model message. Personal/team authorization, explicit unknown costs/capacity, request-local provider measurement, configured budgets, and a scope-preserving refresh reach the actual UI.
- Reported task progress preserves IDs and blockers through browser offline, cursor reconnect and reload. A reported completion never becomes verified completion or bypasses approval.
- Separate memory threads produce installed summaries and fallbacks after deliberately failing compression. Both lifecycle outcomes reach the UI and survive reload; no whole-window token reduction is claimed.
- Every scripted response was consumed exactly once: **14 turn calls + 22 compression calls = 36 settled ledger rows**, with 14 request-context events, 2 task updates and 46 compaction events (22 started, 20 failed, 2 installed, 2 fallback). The 20 compression failures are intentional test inputs, not unhandled failures.

Final command exited 0 and printed `LIVE DATA SMOKE PASSED`; Playwright passed **2/2**, in 1.1 minutes.

## Checks and limits

| Check | Result |
|---|---|
| Selected control tests | **99 passed**: lib 4; AHP 7; console API 12; telemetry 6; migrations 7; people/accounts 10; routines 8; subagents 6; teammates 10; thread tools 19; threads 10 |
| Host integration suites | **64 passed**: accounts 17; recovery 8; certificates/RPC 8; creation failure 12; lifecycle 16; network/config 3. Empty unit/doc targets are not counted. |
| Console full suite before the last browser fixes | **150 passed** |
| Focused console checks after offline/context fixes | **53 passed**; the **49 affected tests passed again** after the timeline accessibility fix; the other four are unchanged route tests |
| Application + E2E TypeScript | Passed on the final source |
| Console production build | Passed; existing large-chunk Vite warning remains |
| Linux workspace build and final embedded console | Passed; see profile qualification below |
| Shell syntax / scoped diff whitespace | Passed |
| Commit/push hooks | **Skipped**: no commit or push attempted |
| Complete account-cutover guest gate | **Subsequently passed** for tested Ubuntu/NixOS fixtures; see linked account report and explicit skips below |
| Nix compatibility / mTLS / delivery / remote guest builds | **Blocked**, not attempted |

Resource-bounded Rust verification used `--release --locked -j1 --config "profile.release.package.hearth-control.opt-level=0"`; host tests used the ordinary release profile. This proves functional behavior of those binaries, not a fully optimized final control-plane package or performance. The final console was rebuilt and embedded after every production UI fix.

Environment: Linux aarch64 fcnest; rustc/cargo 1.99.1; Node v24.21.0; PostgreSQL 16.15. [Source manifest](source-manifest.json) compares **350 source/build/test files**, with **zero mismatches** against `/home/cno.guest/hearth-liveverify-20261018`. It identifies the uncommitted source snapshot rather than treating HEAD as the tested tree. [Reviewed results](results.json) contains log digests, numeric test outcomes and the frozen binary hashes.

## Reproduced failures and fixes

- Fresh ledger rows could disappear from `/usage` because its snapshot was rounded to whole seconds before filtering. Keep microsecond precision in SQL; retain the public seconds-based response fields. The dedicated subsecond regression failed before the fix and the six telemetry tests passed afterward.
- The scheduled-routine reader treated a newly inserted review-state column as its due time. Read a named `due_at_unix` column. Five routine tests reproduced the panic; all eight passed with the fix.
- Existing journal assertions omitted the newly emitted request-context events. Update the exact sequences while retaining execution, authority and once-only assertions.
- The populated migration fixture needed explicit UUID casts and a resolved personal workdir. Fix the fixture rather than weakening the existing database constraint; all seven migration tests passed.
- An idle SSE socket could stay apparently connected when the browser went offline. Handle browser offline/online explicitly, retain received history, resume after the latest stored sequence and clear stale state only after the replacement stream opens. New regressions failed on the original code and passed with the fix.
- Scrollable context details and a long transcript lacked keyboard access. Give each a named focusable region. The new keyboard regression and real axe failures establish the red evidence; the final browser run is green.
- Smoke-only corrections: use the actual Scope selector, inspect the native disabled option property while independently requiring HTTP 403, bound action waits and stop on the first viewport failure because the reply scripts are stateful. Earlier failed/interrupted attempts are retained; they are not counted as passes.

## Storage and resource ownership

Reclaimed the ignored Mac Hearth target, inactive rustup temporary files, redundant verification-snapshot documentation/transfer data and VM npm download cache. After freezing runtime binaries and confirming no compiler was active, removed **20 completed test executables, 377,850,400 logical bytes**, named in this run's logs. Dependency libraries and both chats' frozen runtime binaries were preserved. Source, original documentation, databases, guest images and conversation history were retained. VM free blocks were trimmed. Final measured free space: **Mac 5.9 GiB; VM 7.3 GiB**. Cleanup confirmed no reserved listeners, test pools/state files, smoke databases or smoke processes before returning ownership to OMP.

The VM was temporarily reduced from its original 4 GiB to 2.5 GiB to reduce backing-store pressure. It remains running for the other authorized OMP chat; this chat did not stop or resize it after learning it was shared. Coordinate restoration of the original memory setting after that work is idle.

Frozen binaries: `/home/cno.guest/hearth-liveverify-runtime-20261018/release`. Private raw logs and authenticated Playwright traces: `/home/cno.guest/hearth-verification-evidence-20261018` (mode 0700). Automatic approval review rejected an uninspected bulk log export; this report instead saves reduced counts/hashes and two synthetic post-login screenshots. Raw logs/traces were not exported into the repository.

## Account-cutover handoff

OMP completed the guest proof and the coordinator independently reviewed the evidence. The [account-cutover report](../account-cutover-verification-2026-10-18/README.md) records 79 selected PostgreSQL tests across eight suite families, Ubuntu/NixOS SSH acceptance (27 checks passed, one explicit Ubuntu sudo skip), thread acceptance (50 checks), teammate acceptance (31 checks plus 3 browser passes/1 deliberate skip), and final console acceptance (4 browser passes/26 scenario-gated skips). Ubuntu sudo execution remains unverified on that fixture because it has no sudo binary; actual NixOS sudo grant/revoke and home persistence passed. These guest smokes were run by OMP, not rerun by this reporting chat.

The earlier failed disconnect fixture was repaired with a permission-preserving fault on the owned TAP, retaining the SSH papercut assertion and adding exact non-null scripted reply, successful settled model outcome and final-answer checks. Threads, teammates and console ran sequentially. The first console attempt failed an immediate server-controlled checkbox postcondition; a test-only click followed by the existing awaited checked assertion fixed it, without production or binary changes. Both red attempts remain private. Independent final review confirmed 351 matching source/build/test files, all four frozen binary hashes, and cleanup at 15:11:45 UTC. **The account-cutover functional prerequisite is satisfied; no commit, push or release is authorized, and unimplemented slice-3 work is not thereby complete.**

Resource handoff is recorded in `/home/cno.guest/hearth-verification-coordination-20261018.txt`. Final review found ports 8080/5556/9177/9178 clear; pool `hearthe2e`, test state/image, smoke databases and `hth` TAPs absent; no active smokes. fcnest remains running at temporary 2.5 GiB for shared work; coordinate restoration of the original 4 GiB when idle. The Nix builder remains separate and unavailable; do not substitute fcnest as its builder.

## Reproduce live-data acceptance

Use the matching frozen binaries, existing installed dependencies and the same source snapshot. Serialize with all account smokes:

```bash
export CARGO_TARGET_DIR="$HOME/hearth-liveverify-runtime-20261018"
export HEARTH_E2E_HOST_BIN="$CARGO_TARGET_DIR/release/hearth-host"
cd "$HOME/hearth-liveverify-20261018"
bash scripts/smoke-live-data.sh \
  --kernel "$HOME/fc/vmlinux" \
  --rootfs-squashfs "$HOME/fc/rootfs.squashfs" \
  --out "$HOME/hearth-verification-evidence-20261018/live-data-new-run"
```

[Synthetic desktop usage](screens/desktop/live-data-usage.png) · [Synthetic phone context disclosure](screens/phone/live-data-compaction-fallback.png). The phone panel scrolls; its fallback warning is below the initial visible categories and was asserted by the browser test.
