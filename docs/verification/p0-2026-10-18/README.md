# P0 execution evidence, 2026-10-18

P0 is **not complete or release-qualified**. See [readiness](../../releases/readiness.md) for every finding and remaining gate.

## Observed results

- Frozen integration candidate: **90/90 Linux host tests**, canonical workspace manifest, aarch64 Linux. These include FakeSys lifecycle/network/jailer checks and owned subprocess fixtures; no actual jailed KVM/ZFS boot is claimed.
- Same integration candidate: **38/38 backend tests**: migrations8, p0_auth4, thread_tools26. This proves populated migration15 compatibility, populated22→23 email provenance cutover, rightful-browser login binding, exact per-call admission, generation/recovery behavior, and durable uncertainty stops including failed terminal persistence.
- Same unchanged integration candidate, resumed batch: **55/55 additional backend checks**: library8, routines9, subagents7, teammates11, threads18, plus2 explicitly executed ignored tunnel-revocation cases in a disposable network namespace. Default ignored cases were not counted. Final-candidate backend total so far is93 distinct tests (38+55), not the entire workspace.
- Three isolated admission/recovery guard mutations each failed at the intended assertion; the original candidate rebuilt and each of the3 exact tests passed again. These3 are repeats within the existing26 thread-tool tests, not additional distinct tests.
- Fresh public advisories: npm reported **zero vulnerabilities** for the frozen console lockfile. RustSec fetch succeeded (1338 advisories, database commit `999ec89d5d3f10f20be14750ec8c2d8b44e0ac9b`, updated2026-10-17); cargo audit exited1 for rsa0.9.10 and the newly identified ruzstd0.8.3 advisory, plus paste unmaintained warning. See `fresh-audit-summary.json`; a failed scan is not a passing gate.
- Resumed patched-dependency default targets:75 passing tests outside AHP (p0_access7, p0_reconcile2, p0_ssh_limits5, service13, renders5, http_auth8, oidc_verify9, web_auth10, ssh_certs6, people_accounts10). The older AHP expectation failed and was corrected as described below.
- Explicit-feature acceptance: **AHP7/7, gateway15/15, provider-runtime10/10** across adjacent snapshots differing only in the corrected provider test. The new runtime uncertainty guard reached an intended-assertion RED, then GREEN. This is scoped functional evidence, not one combined final workspace run.
- Applied `ruzstd=0.9.1`: upstream checksum verified, all other dependency resolutions retained, gateway15 compatible. Post-apply RustSec scan no longer flags ruzstd; it still exits1 for rsa, with paste maintenance warning.
- Earlier backend integration: **70/70** selected tests. The exact earlier manifest is retained; do not attribute that result to all subsequent source changes.
- Console: **177/177** tests across22 files, app/E2E TypeScript and production build passed in the isolated console snapshot. Console src/tests matched the shared source at comparison time. Vite's existing >500kB warning remains. No authenticated browser E2E ran.
- Disposable Linux network namespaces: **6/6** policy checks. Veth surrogates, not a VMM boot or routed production deployment.
- Exact-source Output pure-core extraction: **2/2** tests passed; isolated removal of missing-status uncertainty failed1/2. This classifies a signaled SSH client's missing status; it does not claim a new end-to-end signal injection.
- Scoped formatting:36 owned control-plane Rust files passed after correcting render/service test formatting. A broader accidental check exposed unrelated providers.rs formatting debt; that source was preserved. Host strict Clippy passed in the earlier isolated macOS host-only run; strict whole-workspace Clippy did not run.

## Source identities

`integration-source-manifest.json` SHA256:

`3379f4d5ba1c965a578f82194457de1dda1fcc7baaa4b3900530f5f654178e02`

This covers490 files including the exact tested console dist. The frozen local snapshot is `/tmp/hearth-p0-final-source-20261018`; the Linux copy is `/tmp/hearth-p0-20261018/final`. Selected P0 changes were overlaid on the earlier dependency snapshot; independently evolving native-provider work was not silently merged into this functional candidate. It is not a shipped artifact.

`post-format-source-manifest.json` differs only in formatting of `tests/renders.rs` and `tests/service.rs`. Runtime implementation hashes are unchanged; the38-test core result and90-test host result predate these two test-only formatting changes.

The final resumed source manifest is `hearth-p0-runtime2-source-manifest.json`, SHA256:

`a6e3b1bb3b1625b8320ba1b8b2e16ef0b986fc3b0b436e0b72160be9a151ddf8`

Its local snapshot is `/tmp/hearth-p0-runtime2-source-20261018`; Linux source is `/tmp/hearth-p0-20261018/runtime2-final`. Exactly5 files differ from the original490-file snapshot: control Cargo.toml, Cargo.lock, threads/runtime.rs, tests/ahp.rs, tests/provider_runtime.rs. Shared source was updated only after GREEN, using compare-before-write guards; `applied-resume-patch.json` records every before/after hash. Other shared files, including evolving guest-session/qualification code, were not overwritten.

The earlier feature snapshot `d0933420469eb04918c8d66330247446a167fd27d59870e861c5377ac2373015` passed AHP7 and gateway15. The final snapshot differs from it **only in tests/provider_runtime.rs** (idle thread plus turn.failed expectation); production files and both other test targets are byte-identical. Its provider-runtime10 passed separately. Do not collapse these into a claim that one frozen final candidate ran the entire workspace.

Host-only macOS evidence has its own source identity in `host-evidence.json`; its auxiliary manifest must not replace the canonical workspace manifest. The Linux integration restored the canonical manifest.

## Commands and profile

Common Linux environment:

```sh
export RUSTC_WRAPPER=
export CARGO_INCREMENTAL=0
export CARGO_TARGET_DIR=/home/cno.guest/hearth-target
export HEARTH_TEST_DATABASE_URL='host=/var/run/postgresql dbname=postgres'
```

Executed successfully on the integration candidate:

```sh
cargo test --release --locked --offline -j1 -p hearth-host --tests -- --test-threads=1
cargo test --release --locked --offline -j1 \
  --config 'profile.release.package.hearth-control.opt-level=0' \
  -p hearth-control --test p0_auth --test migrations --test thread_tools \
  --no-fail-fast -- --test-threads=1
```

Control opt-level0 is functional coverage, **not optimized production qualification**. All database fixtures use owned databases; no shared control-plane database rollout occurred. Migration23 preserves existing user/account/grant/session identities and requires verified reauthentication before historical email can resolve a permission recipient. Historical grants still require operator audit; no mass revocation occurred.

## RED and interrupted checks

The retained runtime and access/recovery logs contain twelve behavioral RED cases, plus two historical-email cases. They reached intended assertions rather than failing compilation/setup. Host evidence separately records lifecycle, stop-deadline, network, jailer-default/no-fallback and serial-storage mutation proofs. Some initial snapshots contained partial fixes; those passing cases are not RED proofs.

The broad final backend build was stopped when Mac available space dropped below the agreed4GiB floor.90 host tests had already passed. The reduced38-test backend batch then passed after scoped cache reclamation. The resumed55-test batch and explicit tunnel cases subsequently passed. The remaining broad matrix, optimized build and workspace lint are still unverified. No binary execution is inferred from a compiler-artifact record.

The patched-dependency candidate `3ae5e4a6e3b77be7ae6aeb269234343bcdc60c094b4a91ad35e2d5d6dcd913c5` passed81 tests and failed1 older AHP test (`closed while waiting for an action`). Two feature-gated targets selected0 tests and were not counted. The updated production revocation guard closes before sending a post-logout rejection. The corrected fixture requires immediate close and no additional model request; AHP7 then passed.

The next explicit-feature candidate `0c83a26297b4a779a50da95c8f7fb89f1e91603c346be768bdc7c9f57f86f5bc` failed compilation with E0004 at threads/runtime.rs:334: the new `Verified::ReconciliationRequired` variant was missing from the synthetic runtime match. **Zero tests executed.** The fix durably records `verify.failed` with the typed uncertainty flag and fails the turn without completing the candidate.

The first added runtime regression incorrectly expected thread.state=failed. Real failed turns leave the thread idle and record turn.failed. Both its initial mutation and restored suite stopped at that wrong expectation; they are **not** intended RED/GREEN proof. Their logs remain in `runtime-proof-*.log` (AHP7/gateway15/provider9 passed; new fixture1 failed).

The corrected mutation toggles only the durable verification uncertainty flag to false. `runtime2-proof-red.log` selected1 test and failed exactly at the false-vs-true flag assertion. The restored `runtime2-proof-green.log` ran provider-runtime10/10 successfully. Both source trees matched their manifests after execution; the corrected proof passed. The existing recovered-callback fixture now asserts durable typed uncertainty and turn failure instead of old error wording. No production guard was weakened to satisfy a test.

Current unverified slices are the full locked workspace/strict lint/optimized production matrix and the real platform/browser/restore gates. The selected functional targets above are verified only against their recorded identities and profile.

## Safe capacity recovery and resumed checks

The owning Warfare chat removed exactly five inactive private Swift caches totaling814788KiB (~0.78GiB). The owner checked each directory with `lsof +D`, confirmed no symlinks or live users, and supplied the retained `resume-cache-cleanup-owner-receipt.json`. All5 paths were independently confirmed absent. This chat removed no additional caches during this resumed execution. The native chat separately reclaimed an unused Ollama updater ZIP and2 compiler-cache subdirectories under the shared Company OS target using its earlier authorization; see the exact receipt and scope exception below. Remaining source, package artifacts, evidence, Hearth shared guest targets and VM disks were preserved; the separate Company OS target exception is explicit below. Dangling pip/npm cache symlinks were left untouched.

Mac Data free space recovered above5GiB. The resumed55-test batch stayed above~5.52GiB host free; guest finished with2774241280bytes free. The isolated3-guard proof finished with2760146944bytes guest free; the original shared-target artifact was rebuilt before releasing the VM window. Both runners enforce4GiB host/1GiB guest floors, serial builds, time limits and stop on storage I/O errors.

After jobs ended, Data temporarily fell to3269812224bytes (~3.05GiB), so both chats held new allocations. It then recovered to~5.47GiB without further deletion. `resume-capacity-volatility.json` records contemporaneous Data/statvfs and swap samples; cause is undetermined. This is volatile headroom, not an8GiB image budget. No system swap or VM disk was removed. Hearth shared guest targets and evidence were retained.

**Separate-chat shared-target exception:** `separate-chat-cache-reclamation-receipt.json` records native-chat deletion of `/Users/cno/hyper-stigmergic-morphogenesisII/target/company-os-commands/debug/deps` (251383808 allocated bytes), sibling `debug/build` (21008384bytes), and an unused Ollama updater ZIP (213266432bytes). The owner checked zero open files and no active compiler, and retained final command binaries, but confirmed these were shared-repository caches with no private-owner exclusivity proof. This does not satisfy this chat's preserve-shared-targets instruction; no further target-subtree deletion is allowed under this coordination. Source, evidence, histories, VM disks and the shared Hearth guest target remain preserved. Do not broadly report every shared target as untouched.

## Completed commands and remaining gates

The resumed commands use the common environment and opt-level0 package override above, with `--locked --offline -j1`. The explicit feature flag is required:

```sh
cargo test --release --locked --offline -j1 \
  --config 'profile.release.package.hearth-control.opt-level=0' \
  -p hearth-control --features synthetic-provider --test provider_runtime \
  -- --test-threads=1
```

The earlier feature batch ran `--test ahp --test gateway_proxy --test provider_runtime` with that same flag; the logs preserve its31 passing cases and the corrected-later fixture failure. Zero-test default invocations never supplied feature coverage.

The2 explicit tunnel cases used real WebSocket transport and a disposable TCP22 echo listener; they do not prove an SSH cryptographic handshake or actual guest boot. All proof jobs ended and the VM/compiler window was explicitly released to the native chat. The last proof observed host Data minimum~4.40GiB and guest minimum2023510016bytes, ending with2086477824bytes guest free. No storage guard fired in the successful resumed batches. Capacity remains volatile; remeasure before new allocations.

Before a broader optimized build, establish serialized ownership, the4GiB Data/1GiB guest floors and a measured peak budget. Substantial image qualification still requires8GiB host free plus peak budget. Remaining single-candidate workspace/strict lint/optimized/platform/real-browser/restore work is not inferred from the functional results.

The x86_64 gate needs the exact approved dedicated Linux/KVM/ZFS destination and matching short-lived machine-scoped certificate issuance path. Do not invent one or substitute fcnest/local/co-located infrastructure. Host-kernel mounting of guest-owned filesystems remains a separate implementation/isolation blocker. Authentic browser, backup/restore, advisory resolution and final locked workspace/optimized-build gates remain open.

No deployment, provider enablement, commit or push occurred. Pre-commit hooks and push checks were skipped because no commit/push was attempted. Source, history and evidence were retained. Cache scopes and the separate-chat shared-target exception are documented above; this chat performed no additional cache deletion during the resumed execution. Hearth shared guest targets and protected source/evidence/history/VM disks remain preserved.

Post-apply checks: the5 source files match the verified candidate; `git diff --check` and rustfmt on runtime.rs/provider_runtime.rs passed. The unrelated AHP file formatting debt was preserved. Company OS post-edit drift guard reported PASS and shared-tree doctor reported0 fatal/0 warning; these are repository hygiene checks, not Hearth runtime qualification. Exact commands/results are in `resume-final-checks.json`.
