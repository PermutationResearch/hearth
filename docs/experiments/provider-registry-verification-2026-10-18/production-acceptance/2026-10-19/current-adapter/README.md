# Current adapter candidate qualification

The repaired Linux arm64/glibc candidate passed its exercised package/native checks. Full production guest/person-certificate/gateway/recovery composition remains unqualified; both providers and commit/push/release remain disabled/blocked. Nix still requires dedicated-builder access.

## Exact artifact

- Manifest SHA256: `46de6edcf3f1ef106d16f4d8c4ebc9802dfcca489de282749ad63390ee156e4b`.
- Complete archive SHA256: `4a657dbb02acb76429e9327e6c3a1cbaa4fb3bb31ebbe10d1f72f41a9dca1bb8`.
- Archive: `/Volumes/LaCie/HearthAcceptanceArchive-20261019/current-source-bundle-20261019T044336Z.tar.gz`,371,664,447 bytes.
- [Independent archive review](hearth-current-bundle-v2-independent-review.json) verified all8,540 inventory entries, root-owned readonly members, exact manifest, internal symlinks and all12 current frozen runtime/package inputs without executing vendor code. `productionAvailable` remains false.

The candidate was assembled offline from the independently accepted complete archive and exactly three changed runtime inputs: `codex.ts`, `native-process.ts` and `package.json`. Every other inventory entry, vendor executable and dependency/lock/publisher pin was retained and reverified. It was not rebuilt through `packageRuntime`'s copying installer; the executed assembly and full verification scripts are saved in the phase directories below. The complete resulting archive is preserved independently on LaCie, avoiding a second large allocation on the backing disk.

## Actual results

| Check | Result | Evidence |
|---|---|---|
| Linux current package | 74 passed, zero failed/skipped/cancelled | [Package log](acceptance-v2-logs/current-linux-package.stdout) |
| Linux pinned TypeScript7.0.2 | Exit0, including the final corrected qualification fixture | [Final typecheck log](acceptance-v3-logs/current-linux-typescript.stdout), [suite record](acceptance-v3-logs/current-native-suite-results.json) |
| Installed native baseline | 22 passed, zero failed/skipped/cancelled | [Baseline log](acceptance-v2-logs/current-native-baseline.stdout) |
| Installed admission and Claude effective configuration/policy | Three passed, zero failed/skipped/cancelled | [Admission/policy log](acceptance-v2-logs/current-native-admission-policy.stdout) |
| Codex cancel/disconnect/adapter crash after a real running effect | Three passed, zero failed/skipped/cancelled | [Running-effect log](acceptance-v3-logs/current-codex-running-cleanup.stdout) |
| Claude managed RootService cancel/disconnect/actual adapter crash | Three passed, one selected test per case, zero failed/skipped/cancelled | [Signed cleanup audit](acceptance-v3-logs/native-current-20261019T044731422111Z-audit.json) |
| Focused Codex startup/correlation regression suite |17 passed, zero failed/skipped/cancelled, after15 passed/two failed RED | [RED](hearth-codex-startup-red-final-20261019.log), [GREEN](hearth-codex-startup-green-20261019.log) |

Counts refer to their distinct scopes, not a single deduplicated total. The final qualification-only shell correction changed no bundled runtime bytes; the Linux74/baseline22/admission3 results were retained for the same46de artifact. Only the remaining Codex3/Claude3 and fixture typecheck ran afterward. Earlier Mac64/five-skip and package69 results precede the five new startup cases; they do not supersede Linux74.

## Failures repaired and retained

The first current-source candidate (`e066221d10781919662fdfb026f7480b950d269fde427ad1d95ea24e7d77e806`) passed package69 and types, then failed three Codex baseline cases:19/22 passed. A separate diagnostic-only copy reproduced0/3 with bounded callback method/schema metadata. It identified `configWarning` and `remoteControl/status/changed`; raw vendor diagnostics, private text and credentials were not forwarded. This diagnostic copy is not an accepted candidate and was removed with its stage.

Both notifications are declared in the pinned official0.163.0 [notification enum](https://github.com/openai/codex/blob/83086188ae0614bd882818ff1aa23f3194962012/codex-rs/app-server-protocol/src/protocol/common.rs). The [configuration definition](https://github.com/openai/codex/blob/83086188ae0614bd882818ff1aa23f3194962012/codex-rs/app-server-protocol/src/protocol/v2/config.rs) supplies warning fields; the [remote-control definition](https://github.com/openai/codex/blob/83086188ae0614bd882818ff1aa23f3194962012/codex-rs/app-server-protocol/src/protocol/v2/remote_control.rs) supplies its status contract. The backend now validates bounded warning fields and accepts only remote status `disabled`. Connecting, connected and errored statuses are explicitly refused. These notifications cannot approve tools, settle usage or complete a turn; unknown notifications and unsupported execution item types still fail closed. Vendor stderr remains discarded and no diagnostic hook was added to production code.

Two new positive startup regressions failed before the repair; all17 focused cases then passed, including the three remote-control refusal cases and prior stale-turn/unknown-effect guards. The scripted peer never executes a vendor; the repaired22-case baseline subsequently exercised the pinned actual binaries.

Next, all three Codex running-effect cases failed before their required effect because their approval fixture required `/bin/bash`, while the pinned executable reported `/usr/bin/bash`. The fixture now resolves the expected shell with `realpath('/bin/bash')` and still requires the exact rendered command, canonical shell argv, `-lc`, original full command and exact workspace. It does not accept arbitrary shells, commands or quoting. Removing a raw approval-parameter diagnostic did not remove any assertion. All three cases then passed with the same artifact bytes. The previous failed logs and source freezes remain in the v2 directory.

The root-only qualification driver now requires an explicit `--manifest-sha256 REVIEWED_DIGEST` alongside its frozen source path; it does not discover or default to an older accepted manifest. Its rebuilt binary SHA256 is `0e51239a2b9d07a1308b85b6e07ab91406ec8cea48aca3db9c929354b55bbb8d`. Production launcher/fixture pins remained those from the earlier root16/actual-guest16 proof. [Rust source manifest](hearth-native-current-adapter-20261019T043600Z.json) and [final adapter source freeze](hearth-adapter-source-20261019T044800Z.json) identify all executed inputs. [Continuity](source-continuity.json) found zero drift across all51 current adapter source inputs after completion.

## Authority, resources and next gate

Every actual vendor run used locked UID/GID25000 in the explicitly authorized fcnest fixture, with no password, SSH key, sudo or authenticating shell. Root only staged, dropped identity, supervised and cleaned up. Native units had loopback-only networking,1200MiB memory ceiling,150% CPU,128 tasks and bounded lifetimes. No provider account, ambient credential or paid endpoint was used. Claude's cancellation includes root StopAndWait and a pre-disconnect effect check; ACP cancel alone is not qualified.

The final [independent cleanup](acceptance-v3-logs/independent-final-cleanup.json) confirmed absent account/group/home/stage/state/runtime roots, zero UID processes and owned units, and no owned guest/TAP/VMM resources. Unrelated PID9740 was preserved. fcnest was not restarted. P0 acknowledged the released window and has no queued VM job; the shared OMP coordination note was updated. Raw private native logs remain guest-root-only; synthetic credential/plan/session state was removed.

The next end-to-end test needs the production person-certificate SSH relay inside a disposable guest. The existing fixture authorization explicitly requires a non-authenticating shell, so a narrowly scoped guest-only certificate/forced-relay exception has been requested. No such login, certificate or guest fixture has been created. See the [proposed fixture scope](../guest-certificate-smoke-scope.md). This exception does not change outer fcnest login policy or production enablement.

After that transport/composition proof, native approval/effect/publication interruption and recovery must be exercised together with real reserve/settle accounting and owner-only verification. Native checkpoint resume remains unsupported in the current bounded profile. Consumer/rollout and other-platform qualification also remain open. The prior component98/root16/actual-guest16 results are preserved in the [parent report](../README.md); they do not establish a full native guest turn.
