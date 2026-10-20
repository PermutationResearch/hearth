# Native acceptance continuation, October 19

Status: component, root-service and provisioned Firecracker guest checks passed within the scopes below. Full production native acceptance remains open. Commit, push, release and native provider enablement remain blocked. Nix remains blocked on dedicated remote-builder access; fcnest is not a substitute builder.

The subsequent [current-adapter continuation](current-adapter/README.md) closes the source-to-artifact gap described below: the repaired46de candidate passed Linux74, pinned types, native baseline22, admission/policy3, Codex running-effect3 and managed Claude3. It includes independently verified full archive preservation and final zero-resource cleanup. The complete person-certificate/guest/gateway/recovery composition still requires its separate smoke. The human authorized its narrowly scoped guest-only forced-relay certificate fixture on October19; preparation is underway under the [recorded constraints](guest-certificate-smoke-scope.md). Older artifact/source counts below identify their own historical inputs.

## Executed checks

| Check | Actual result | Evidence |
|---|---|---|
| PostgreSQL accounting, grants, metering, proxy, signed ingress, native lifecycle/permissions/runtime/transport | 98 passed, zero failed | [Control log](control-tests.log) |
| Guest-session ordinary all-targets run | 43 passed, zero failed, 26 ignored | [Guest log](guest/guest-all-targets.log) |
| Bounded ACP client | 13 passed, zero failed/ignored | [ACP log](guest/acp-client-all-targets.log) |
| Explicit privileged root-service batch | 16 passed, zero failed/ignored | [Root log](guest/root-contract-20261019T041714210818Z.stdout), [cleanup audit](guest/root-contract-20261019T041714210818Z-audit.json) |
| Native-state and immutable bundle inventory | Four plus six passed, zero failed/ignored | [State log](guest/bundle_state-20261019T043152227974Z.stdout), [inventory log](guest/bundle_tree-20261019T043152227974Z.stdout), [audit](guest/bundle-contract-20261019T043152227974Z-audit.json) |
| Real Claude cancel, disconnect and actual adapter crash, after a running effect | Three passed, zero failed/skipped/cancelled, one selected test per case | [Native audit](guest/native-green-20261019T042512911952Z-audit.json) |
| Root-service contract inside an actual Hearth Firecracker Ubuntu guest | 16 passed, zero failed/ignored | [Guest contract log](guest/guest-supervision-20261019T042737Z/managed-guest.log), [guest cleanup](guest/guest-supervision-20261019T042737Z/guest-cleanup.txt), [host cleanup](guest/guest-supervision-20261019T042737Z/host-cleanup.txt) |
| Current Mac adapter package | 64 passed, zero failed, five existing Linux-only skips | [Package log](hearth-adapters-current-20261019.log) |
| Current adapter TypeScript 7.0.2 | Passed using the exact lock-integrity-verified isolated compiler | [Compiler receipt](pinned-typescript-receipt.json), [compiler log](hearth-adapters-pinned-typecheck-20261019.log) |

The 26 ignored guest tests were subsequently executed explicitly as root16 + state4 + inventory6. They are not counted as passes in the ordinary43 result, and the separate guest16 run is a second environment rather than 16 additional unique cases. Zero-test unit/bin targets do not contribute to these counts. Current-source rustfmt checks and `git diff --check` also passed. Commit/push hooks were skipped because neither action is authorized.

The normal `npm run typecheck` failed before compilation: the installed tree lacks `@typescript/typescript-darwin-arm64`. Its [failure log](hearth-adapters-typecheck-20261019.log) is retained. The exact7.0.2 platform package was fetched into `/private/tmp`, checked against the existing lockfile SHA512, and its `lib/tsc --noEmit --project .../tsconfig.json` exited0. No dependency/lock changes were made.

## Repairs exercised

The dropped-UID HTTP helper needs traversal of root-owned0711 per-request directories. The protected directory walker now offers a Linux `O_PATH` traversal variant while retaining normalized-path, ownership, mode and no-symlink checks. The private socket ownership and root peer checks remain enforced. The prior authenticated fixture failed before this repair; both outer-Linux and actual guest HTTP tests now pass.

Managed fixtures now supply a separate explicit private root-receipt key, including manually restarted daemons. Test root suffixes retain the required paired prefixes and use16 hex characters so nested Unix socket names fit Linux `SUN_LEN`. The HTTP test inspects its live socket mapping before shutdown removes it. Its upstream drains the bounded request before responding; the old partial read reset connections once signed headers exceeded1KiB. The native qualification driver uses the same explicit key and shorter test roots.

An earlier hypothesis that PID1 `RuntimeMaxSec=1s` caused these failures was disproved. That experimental timer change was reverted. All current root/guest tests passed with the original1s bootstrap timer and signed renewal behavior.

The first temporary bundle runner accidentally selected the already-qualified root/native branches. Those repeated16+3 passes and their cleanup are retained in the audit stamped `043034970041Z`, but provide no bundle-case proof. The corrected single-phase runner executed exactly4+6 at `043152227974Z`; those are the bundle results above. The tooling error and correction were recorded as a papercut.

## Scope and cleanup

The root batches used the explicitly authorized locked UID/GID25000 account with nologin, no password, no SSH keys or sudo grant. Vendor code ran as that UID under bounded cgroups and loopback-only networking. Native cleanup receipts attested exact handles with `cgroup_empty`, `leader_reaped` and `ipc_closed` all true; completion markers remained absent. Cancellation checks the command stopped before disconnect. This proves the managed RootService path, including explicit StopAndWait, rather than ACP cancellation alone.

The actual guest used Linux6.1.188/systemd255.4, the pinned prior-qualified Hearth host binary and the current pinned guest test/launcher binaries. It required the explicitly verified offline Ubuntu D-Bus prerequisite; the stock image and Nix lock were unchanged. Its temporary account was locked with nologin and no certificate-principals file. The independent unit diagnostic returned1 only when resetting an already-collected unit; its successful launch is not represented as a wholly passing diagnostic command. Raw journal signal/timeout messages include intentional expiry/kill cases; the behavioral suite and final process/unit checks passed.

All fixture identities, stage/home/state/runtime roots, owned units and isolated guest machine/pool/backing/TAP/VMM resources were removed. [Independent cleanup](independent-final-cleanup.json) found zero fixture processes/units and retained unrelated PID9740. fcnest was not restarted. P0 held conflicting work; no other chat's job or shared target was stopped or deleted.

Two exact, externally backed-up reclamations recovered1,076,921,389 logical bytes from inactive downloads and redundant transfer archives. Hashes, original paths and restoration locations are in [download restoration](hearth-acceptance-reclamation-20261019.json) and [transfer restoration](hearth-transfer-archive-restoration.json). Exact copies are on `/Volumes/LaCie/HearthAcceptanceArchive-20261019`. Shared targets, source trees, logs/history, current accepted archive and VM disks were preserved. Capacity checks enforced the4GiB Mac/1GiB guest floors.

## Provenance and remaining gates

Control98 used source manifest SHA256 `17f1d0d82fd9b0fa0db1d3f5b50361b76d21223be82ad635d6629ef8e34150e3`. The final guest snapshot manifest is `915237d707560564b49e920b1d165ef57774216eb1086004fff17631b8be10dc`, archive `b4cf07ffc3473e63e0ef0354bd184e372c98b6c7d174408badb85e5aefea9f87`. Both source manifests are saved here. [Continuity](hearth-acceptance-source-continuity.json) shows only the six listed guest implementation/fixture files changed between control and guest snapshots, and zero current Rust-source drift over all362 frozen files.

The Claude3 proof retains archive `c63dbce4087adec4c241f605551d27baf994aad78af95beb1b45ae904ce811fb` and manifest `5c573aa83422ac5fa3843cc3249a625616323fb54c362930e52a1139cb8a2a50`. All9,369 archive entries/8,540 inventory entries and eight frozen qualification inputs were verified before execution. Current Codex correlation fixes have since changed bundled source; this accepted older artifact does not qualify those new bytes.

Remaining executable gates:

1. Current-source offline candidate qualification is now passed for the explicit Linux-host scope above. Preserve its artifact/receipts and historical failures; this does not close actual native guest composition or other-platform packaging.
2. Exercise one complete actual-guest person-certificate/native dispatch through production root relay, signed HTTP ingress, real reserve/settle accounting, native approval persistence and owner-only verification. Separate component passes do not establish that composition.
3. Exercise control/guest disconnect and restart at approval/effect/publication boundaries, prove epoch/access fencing and conservative uncertainty without prompt replay, then qualify AHP/browser/CLI projections and guarded rollout/rollback. Exact native checkpoint resume remains unsupported in the bounded current profile.
4. Declare/package the guest D-Bus/runtime prerequisite and qualify the intended OS/architecture images. The provisioned Ubuntu fixture does not qualify the unmodified stock image or other targets.

These are implementation/verification gaps, not a missing authorization for the already-scoped work. Nix alone remains dependent on separately authorized dedicated-builder access. No paid calls, commit, push, release or native production enablement occurred.
