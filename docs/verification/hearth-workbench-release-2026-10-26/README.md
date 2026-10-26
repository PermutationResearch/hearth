# Hearth workbench release qualification — draft

**Qualification: PASSED. Merge and deployment remain PENDING.** This record describes
the resolved, uncommitted candidate combining feature parent `32f7bbb` and
`origin/slice-2/control-plane` at `61a3e95`. The remote default branch was last
confirmed at `61a3e95`. It is not a receipt for a deployed release.
[summary.json](summary.json) distinguishes passing qualification from pending
release actions.

## Completed checks

The combined console passed 440 tests across 50 files, TypeScript checks, and
the production build. The test log includes jsdom canvas warnings; the build
includes a chunk-size warning. These warnings did not fail the checks.

The Linux compilation gate passed for the four native/regression test targets.
Focused execution passed five fleet tests, the configuration-digest test, and
two migration tests. The pinned-worker regression's actual mutation failed
with exit 101 and one failing selected test; restoring the exact source produced
a passing run with exit 0. The restored source SHA-256 is
`f1fc4dbc897dbc120969d601034335e67499d4b8a7b42f7598e74ed592079974`.

The configuration digest is
`sha256:293067118cf2be2b2a1e4e96d6ccf5d2039f1f74d1d2d171127e1d5416034a8b`.
Its reviewed new-tool/schema exemption uses first-parent baseline
`sha256:3bf704f347797095fda943f44f0ec3a962635664c97e78baacf57c9d2e2b9f87`.
This records added specification/integration tools plus incoming question and
checklist schema changes. It makes no model-quality improvement claim.

Final development-profile Linux binaries were built with optimization disabled
and debug information disabled, from the uncommitted candidate. Their exact
hashes are recorded in [qualification-proof.json](qualification-proof.json).
A final committed-source binding will be added with the merge receipt.
No binaries or private artifact archives are committed here.

## Native failures and fixture corrections

These failed native attempts remain failed; later fixture edits do not turn
their logs into passing qualification evidence:

| Journey | Observed result | Correction and current status |
| --- | --- | --- |
| Standalone attempt 1 | Failed after a completed exit-0 identity command because the fixture demanded `cleanup_confirmed=true` for an ordinary exit. | Normal successful exits do not request authenticated group cleanup. The ordinary-operation helper now requires completion, exit 0, no timeout/cancellation and no dropped bytes. The separate cancellation case still requires `cancelled && group_started && cleanup_confirmed`. Corrected full journey subsequently **PASSED**. |
| Standalone attempt 2 | Failed exact-byte comparison because the fixture treated READ's JSON receipt as raw file bytes. | Decode stdout's JSON envelope, assert its path and byte count, then decode `content_base64` and compare exact bytes. Third attempt **PASSED**. |
| Browser attempt 1 | Both approved parameterized calls and the cancelled/reconciliation-required tool journal passed; the test later timed out waiting for thread state `failed`. | Production returns the thread to `idle` after the turn ends, including failed or cancelled turns. Expect `idle` while retaining cancelled/reconciliation-required journal, observed-PID disappearance, and no-replay checks. Final corrected journey **PASSED** after the separate cold-launch fix below. |
| Browser attempt 2 | Failed with `BROWSER_UNAVAILABLE` during the 10-second cold browser launch, before page dispatch. | Startup now uses the existing 30-second total-plan budget. Navigation/actions remain bounded at 10 seconds, the whole plan at 30 seconds, MCP at 45 seconds and Control at 60 seconds. The final native run with the updated browser image **PASSED**. |

Independent static recheck matched these corrections against production
`heartbox/scripts.rs`, `sshexec.rs`, `threads/calls.rs`, and `threads/run.rs`, and
the retained failed-run logs. Reviewed fixture SHA-256 values:

- Browser: `5c12ed22f401cf5a9e2bf55f426b3d28f14ec861828700fd21c3e5c9df51fcac`.
- Operations: `39d8a82c94fc1bba64682ef6ac22220ee9ca1afe9b816c6b0a011972ece05e14`.

No production changes or weakening of cancellation assertions were needed for
these three fixture-contract corrections. The separate browser startup correction
changes production JavaScript, as described below.

## Passing complete native journeys

| Journey | Retained run | Result | Test / watcher duration |
| --- | --- | --- | --- |
| Standalone selected files, specifications and cancellation | `real-heartbox-cb415f0c-6e22-4721-b82a-22500d0c03b0` | Exit 0; one passed test | 442.97 s / 443.075 s |
| Approved parameterized browser integrations and cancellation | `real-heartbox-c8ad1837-8d1d-46d3-993f-f6b0d624d67d` | Exit 0; one passed test | 205.27 s / 211.599 s |

The standalone run passed selected-file review/export, verified import and undo,
destruction with retained results, post-dispatch cancellation and refreshed
specification checkpoints. The browser run passed approval gating, distinct
parameterized results, cancellation journal assertions, observed process cleanup
and no automatic replay. Both passing manifests and private PostgreSQL dumps
were copied off the VM for recovery. Watchers reported no stop condition.
Minimum observed free space was 2,467,721,216 Mac bytes / 5,124,861,952 external
bytes for standalone, and 2,431,135,744 / 4,421,066,752 for browser.

The startup regression exercised the public `runArtifact` seam with a 1 ms
per-action timeout and an actual fresh Chrome process. Before the fix, startup
failed as `BROWSER_UNAVAILABLE`; after the fix, the action failed as
`BROWSER_ACTION_FAILED` with dispatch recorded. The full Node suite passed
18/18 tests with zero skips in 27.9 seconds, and the package check passed.
The updated browser JavaScript SHA-256 is
`6c3bd277c0edcd4f5feef19d264faded5b26d8b6bd5008eebbe415aab8912e04`.
The corrected browser image was qualified by the final passing native run;
the existing committed template was preserved during preparation.

## ARM appliance RTC diagnosis and bounded repair

The fixed ARM filesystem appliance booted with a 1970 clock. Its original CPIO
initrd loaded Virtio RTC support, while the observed QEMU 10.2 machine did not
provide that device. A tiny actual native import reproduced failure, then passed
with the same input artifact, production runner, 1 GiB helper cgroup, 512 MiB appliance memory and
128-task bounds after adding matching PL031 RTC support. The normal current-Host import
of the full browser image also passed. These import checks do not substitute
for either complete workbench journey.

The retained preparation receipt records kernel version `7.0.0-28-generic`, an
empty dependency list for `rtc-pl031.ko`, and matching module vermagic. Kernel,
root filesystem and `README.fixed` were hardlinked unchanged. Only a copy of
the initrd was modified: append the matching module and append its name to the
`modules` entry, then extract both final entries to check their exact bytes.
The original appliance remains preserved.

| Artifact | SHA-256 |
| --- | --- |
| Original initrd | `7317559508aa342da8e8cd35e19e5b4672a2be073f08f6b05346644a2c3571d7` |
| Qualified RTC initrd | `bc2a7748980cf5fcc51b2aaa2429a771ea15ee43097f8bd9c4ddef28254706c5` |
| Matching PL031 module | `617ea403ee141df783cb7739e913190259ee33ab3a9f7a8de9840a8396debe30` |
| Unchanged kernel | `74f021e7c4ff2c03bb1f988c3450f0ae87c403c3bd8b2b7b935cb27aef3e88cd` |
| Unchanged root | `c516624ffb47a79d193dcb700b3231058382938ac616625c0aab72e26be70c00` |

This is a recipe for reproducing the reviewed artifact, not an instruction to
patch a live appliance. Deployment must first verify the actual trusted
installed path and baseline hashes, preserve the old initrd, stop Control,
prove filesystem helpers quiescent, and atomically install only the exact
qualified initrd. Existing guest VMMs remain running. Kernel/root/README must
remain unchanged. The deployment procedure is still **PENDING** execution.

## Scope of isolation evidence

The executed native identity subset observed UID 2000, `NoNewPrivs=1`, and
absence of the five explicitly tested model/GitHub credential variables. This
does not establish absence of every possible secret. A failed connection to a
reserved IP address is recorded only as an unsuccessful probe; it **does not
prove egress isolation**. Separately, host namespace observations showed a
loopback-only policy and an empty route list. These observations have distinct
scopes and are not interchangeable guarantees.

## Capacity, retention and remaining work

Mac disk pressure interrupted preparation. A stopped copied lab disk was
relocated to external storage and verified across the full 25,769,803,776 bytes:
SHA-256 `63ff161dd2915703684498a6a004577a836cca187825c549f018ddde84e9247b`.
The relocation receipt records that original lab disks were preserved. The
separate `fcnest` builder was stopped, then was observed already running when
the native worker checked. SSH and PostgreSQL 16 are verified active; no redundant
restart was performed. The actual original lab disk and byte-identical YAML were
restored and the original lab remains stopped. Qualified disks, history and
artifacts are preserved externally. The restoration receipt SHA-256 is
`9249ca64c3ee2dd932f60084880b88a1ac7d98dbdbf0c3d97a1154b9a1e029f3`.

Private receipts, configurations, keys, database copies, native logs and artifact
archives remain outside Git. The retained browser/import evidence manifest
indexes the RTC preparation, tiny red/green import, full browser import and
capacity observations. Only sanitized outcomes and hashes are recorded here.

Remaining release actions:

- **PENDING:** final committed-source binding and local commit/push hooks.
- **PENDING:** reviewed final backup and off-VM verification; restore-copy
  migration/audit rehearsal; live migration and console/binary/initrd cutover;
  HTTP and authenticated browser acceptance at the existing access address.
- **PENDING:** merge/push and deployment receipts. The builder/lab's
  original states have been verified as described above.

The current live compatibility observation found schema version 60 with 59
applied migrations whose checksums match the candidate. Pending migrations are
`[48, 61, 62]`. This is compatibility preflight evidence, not proof that the live
upgrade or deployment has run. No public-domain or DNS changes are planned.

## Verification boundaries

Staged-file hooks passed; YAML and TOML hooks skipped because no matching files
were staged. Full workspace Rust tests and broad Clippy were not rerun for this
combined candidate. Focused Linux tests, both native journeys and independent
scoped reviews are the executed backend gates. A full diff whitespace check
reported existing whitespace in incoming raw logs and mutation patches from
`61a3e95`; those historical bytes were preserved. The scoped owned-source diff
check passed.
