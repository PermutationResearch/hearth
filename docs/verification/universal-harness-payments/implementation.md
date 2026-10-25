> Historical foundation checkpoint at `4c29a46`. The implemented purchase broker, wallet handoff and paid MCP continuation is recorded in [continuation.md](continuation.md). Earlier unfinished-scope statements below apply to that foundation checkpoint.

# Universal harness and payments implementation evidence

Owner authorization: 2026-10-24. Candidate `/private/tmp/hearth-universal-implementation`, branch `codex/universal-harness-payments`, baseline `96634453121474995b39aaeba02ce9e2e0688229`. Source changes are isolated from the original checkout's concurrent fleet and repair work. Reviews included that baseline plus the implementation working tree.

## Implemented checkpoint

- Universal `/chat` and `/chat/:id`, retaining existing thread routes. Four bundled interfaces and validated custom presentation profiles share existing thread state, drafts and SSE. Profile import/export, preview/apply/restore, personal immutable revisions and existing-provider prompt authoring are wired. Runtime/stop/approval controls remain outside the profile grammar.
- EVM browser ownership connector, nonce/domain/person/expiry-bound server challenges, single-use proof consumption and personal link/unlink API. Optional operator-owned offline EOA helper defaults disabled. Child processes are supervised, cancelled and joined. Ownership links authorize no payments.
- Atomic integer pricing/policy and PostgreSQL commerce allowance, reservation, submission, uncertainty, settlement and fulfillment records. Reservations share transactional caps; retries do not mint another permit. Internal reconciliation records already-submitted effects after access withdrawal without creating spending authority.
- Pinned official SDK clients for x402 v2 exact and MPP charge over HTTP/MCP, plus an x402 retail MCP wrapper with exact cost-plus pricing. Deterministic fixtures exercise these seams. The protected Rust/helper composition and real paid-tool product are not implemented yet.

## Executed console and SDK checks

- Console full suite: **298 tests in 38 files passed**. Application and E2E TypeScript passed. The final layout-only corrections additionally passed seven focused tests and all eight real-Chrome browser scenarios. Existing jsdom canvas `getContext` warnings were printed; they were not suppressed or counted as failures.
- Production console build passed, with the existing bundle-size warning. Build artifacts were emitted outside tracked source. The browser fixture uses the actual built app with mocked APIs, at desktop 1440×1000 and phone 390×844. Each bundled profile preserved its draft, retained controls and had no sideways overflow; Send was asserted in the viewport. This is not a live-provider/payment E2E test. See `results.json` and the two example screenshots.
- A browser visibility assertion failed on the original clipping layout (viewport intersection ratio 0). Normalizing grid fractions and overriding the legacy composer max-height restored all eight cases; the final phone screenshot was inspected.
- Four UI guard-removal defects were caught and restored: authority-field imports, layout remount state loss, artifact-panel fallback, and authoring request identity.
- Payment adapter: **25/25 tests, TypeScript and 9/9 replayable guard-removal mutations passed**. Package/lockfile version agreement passed. Four response-stream cleanup regressions failed before their fix and passed afterwards. See [compatibility](compatibility.md) for exact protocol/signing/settlement limits.
- Wallet connector: three focused browser-component tests passed. An initial incorrect `api.delete` call failed a test/typecheck; it was corrected to the existing `api.del` API.

## Linux verification

- Initial release run: five profile/API/PostgreSQL and five pure policy/pricing tests passed.
- Expanded release run: **26 tests passed** (five profile, five policy, eight ledger, eight wallet). That output is retained in `linux-integration.log`.
- Populated upgrade: a database through migration 51 was populated through the existing login/API, then migrated to the new schema. Its existing authenticated identity remained usable, and profile-save and wallet routes succeeded. One selected test passed.
- Profile ownership regression: changing the person filter to `WHERE person_id=$1 OR TRUE` failed the public assertion that Bob cannot read Alice's profile. Source was restored.
- Machine-deletion regression reproduced the original new FK failure through `Control::delete_machine`: one selected test failed at the explicit historical-commerce deletion assertion. Historical machine UUIDs now have no FK, matching thread history. See `ledger-machine-deletion.log`.
- The new explicit restricted-role regression was run before the fix: one selected test failed at submission with the original direct purchase lock. See `ledger-serving-role-red.log`.
- Restricted-role review found that direct purchase `FOR UPDATE` is incompatible with `hearth_app`'s deliberately revoked purchase UPDATE permission. The fix follows migration 49: a fixed-search-path, read-only SECURITY DEFINER lock helper, PUBLIC revoked and explicit serving-role execution grant, followed by a separate fresh-state query. A dedicated test also requires SQLSTATE 42501 for direct purchase updates/deletes.
- `cargo clippy --offline --release -j1 -p hearth-control --all-targets -- -D warnings` passed before the final row-lock correction. It initially caught a collapsible shutdown conditional, which was fixed. Final combined checks are recorded below when executed.
- Migration-number, guarded-ledger-column, per-file formatting and `git diff --check` checks passed. The ledger-column guard reports six pre-existing baselined entries, not new violations.

## Build VM review and repair

Sandboxed `limactl list` incorrectly reported `fcnest` Broken. Unsandboxed read-only inventory confirmed Running; diagnose status only after resolving that access boundary.

The idle test cache held 105 generated executables (1,732,349,312 bytes). They were archived to `/Volumes/LaCie/HearthBuildCacheArchive-20261024-universal/release-test-executables.tar.gz`, each archive member's size/SHA-256 was verified, then only matching cached files were unlinked. Compiled dependencies, source, histories and installed services were preserved.

A later release compile was killed by SIGKILL. Kernel logs confirmed global OOM while Rust overlapped a Nix workload; this was not a compiler diagnostic or passing build. After checking active Cargo/Rust/Nix/fsck work absent, the build VM was stopped, its memory raised from 2.5 to 4 GiB, restarted, and `sudo fstrim /` run. The original config is preserved beside the cache archive as `fcnest-before-memory-fix.yaml`. Guest RAM reports 3904 MiB and host free space reached 7.9 GiB. The live Hearth VM was not accessed.

The first test snapshot under `/tmp` disappeared on reboot. Current isolated Linux test sources live in `/home/cno.guest/hearth-universal-candidate-01a17010`; the host candidate is the source of truth. No shared-VM sync script was used. Do not infer a test pass from a source snapshot or stale cache binary.

## Reviews and scope remaining

Profile spec and backend quality, UI spec and quality, adapter spec and quality, wallet quality, and ledger spec/quality reviews approved their respective corrected scopes. Review initially caught missing UI artifact fallback, indistinct drawer behavior, response-body cleanup, ledger stale-state locking and nested pool checkout, cancelled verifier child ownership, the machine FK, and restricted-role locking. These were treated as concrete defects and corrected; reviewer approval alone is not runtime evidence.

P0 protocol-envelope compatibility and P1 universal UI are implemented to the evidence above. P0 full paid-session qualification and P2 spending/signing composition remain partial. The public purchase broker, protected SDK helper, foreground payment signing handoff, receipt/budget UI, real direct-vendor journey, authenticated public paid MCP serving, MPP retail, paid channel lifecycle, receivables/refunds and release qualification remain unfinished and disabled. The roadmap's first paid acceptance journey has **not** passed.

No real wallet extension, financial transfer, deployment or production enablement occurred. Full workspace/runtime tests and live vendor settlement checks were not run. No claim of end-to-end paid tools or full plan completion is made.

## Final combined verification

The corrected candidate passed **29/29 Linux tests** under `HEARTH_TEST_DATABASE_ROLE=hearth_app`: ten ledger, five policy, six profile (including populated upgrade), and eight wallet tests. The subsequent all-target Clippy check passed with `-D warnings`. Both used `--offline --release -j1 --config profile.release.package.hearth-control.opt-level=0`, the repository's existing faster per-package test setting. Earlier 26-test evidence used the default optimized release setting. One intervening redundant slow filtered build was deliberately interrupted (exit 255) to switch configurations; it produced no test result and is not counted as a pass or a reproduced failure.

The machine-deletion and restricted-role regressions each failed before their respective fix and passed in the final suite. Two `tests/mutations/commerce-*` recipes preserve those deliberate defects; `git apply --check` passed for both patches and `bash -n` passed for their check scripts. The committed mutation runner itself was not executed on those recipes in this session; the red/green runs were performed directly in the isolated Linux snapshot. Adapter mutations were separately executed by their own nine-case temporary-copy runner.

Final UI-only whitespace cleanup removed extra trailing blank lines in two extracted components; it changed no behavior. The captured 26-test log retains its original output followed by an explicit end marker to avoid an extra blank line at EOF. `git diff --cached --check` is used after staging so newly created files are included.
