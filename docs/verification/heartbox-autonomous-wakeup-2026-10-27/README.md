# Autonomous fleet coordinator wakeup — 2026-10-27

**Passed on committed source `2ec867c61d564bb48b301c1029b72d3a9ecb7187`.** A real ChatGPT-backed coordinator created two disjoint tasks, yielded, and resumed from one system `fleet.ready` event **24.49 seconds after the final publication**. It inspected both implementations, ran complete acceptance, sealed the fleet, and completed its turn. There was **one initial person message and zero operator completion updates**. The existing bounded fleet/create/enqueue resource approvals were supplied. See the [terminal proof](final/terminal.json), [system wakeup](final/autonomous-wakeup.json), and [post-wakeup journal](final/post-wakeup-journal.json).

| Evidence | Result |
| --- | --- |
| Coordinator | `e5aa2e8a-af6c-44be-ac36-725278dc5d63` |
| Fleet | `279714c2-eea0-4fec-a92e-8b5be5df2a7f` |
| Canonical machine | `fce0efba-3133-4806-81d7-7808a4a32f4b` |
| Immutable seed | `dc42f2f8687a31b55650765b62bf418b1b00e727` |
| Final verified publication | `fc2ada95cfa8432bd8b171c8c2171a9edfc22443` |
| System input | sequence 48, actor `system`, no actor user |
| Post-wakeup tools | `fleet_status`, source/acceptance Bash, `fleet_complete`, `todo` |
| Workers | two distinct native Firecracker guests; physical overlap recorded |
| Publication and cleanup | two sequential verified publications; both workers joined, destroyed, and independently absent |
| Model ledger | 40 successful calls: 31 turn calls and 9 mandatory compression calls |
| Accounted parent usage | 264,251 tokens against the initial 350,000-token threshold |

The [driver](qualify.py) uses the production API and native runtime. The model supplies decomposition, task creation, enqueues, worker implementation, and coordinator review. Setup supplies only the immutable utility specification and acceptance seed. The driver has no completion-message fallback. Its final gate requires exactly one original `user.message`, one attributable system notification for this two-item fleet, a successful subsequent turn, and post-wakeup status/source inspection and fleet sealing. The observer's reads do not invoke recovery; Hearth's existing server recovery loop delivers the notification.

Both real workers published from physical guests through the live provider composition, then joined and were destroyed. The [publication chain](final/publication-chain.json) verifies seed-to-first-to-second expected heads. [Receipts](final/verified-receipts.json) were independently rehashed against canonical-stored proposal bundles after deletion, and both [Host absence probes](final/native-absence.json) returned false. [Physical overlap](final/native-overlap.json) records stable, distinct VMM PIDs and datasets over two observation rounds. The [published source](final/published.diff) uses standard-library Unicode normalization and exact Fraction arithmetic. The independent [140-case edge check](final/independent-edge-check.py) passed, and the checkout stayed clean. This is evidence for the bounded supplied workload, not a general code-quality guarantee.

Rust review covered the committed implementation at `2ec867c`; qualification documents and logs were reviewed in the working tree. Unrelated README/RA-JIT work was excluded.

The implementation uses the existing recovery scan and thread lease. A nonempty settled batch on an active fleet becomes a durable system input; the event and lease claim commit together. Ancestry locks serialize competing Control instances, and the fleet row uses `SKIP LOCKED` to avoid waiting behind fleet operations while holding thread locks. Fleet ID plus append-only admitted item count deduplicates a batch; later admitted batches can wake again. A crash after commit uses ordinary expired-lease recovery. Memory replay, cancellation boundaries, file-drift history, eval/history input selection, AHP system origin, and the console note recognize the new input.

Only idle built-in coordinators whose latest terminal event is `turn.completed` can wake. Current initiating-person access, ancestry budgets, workspace review blocks, configured models, and ordinary tool approvals still apply. Busy or approval-paused coordinators leave delivery pending. Cancelled, failed, stopped, and bound worker threads are not restarted. Failed/uncertain/cancelled item outcomes are reported without worker replay or a claim that environment cleanup succeeded.

Verification on this source:

- [Focused Control suites](control-tests.log): **189 passed**, zero failed, ignored, or filtered, across 13 targets. This includes all eight new wakeup regressions, ordinary recovery/cancellation/tools, AHP, memory, history, native fleet, and the unchanged configuration digest.
- [Red mutation](wakeup-red.log): removing the recovery hook caused the targeted aggregate/concurrent-claim test to fail with `0` continuations instead of `1`. Source was restored and hash-checked before the green run. The mutation is replayable under `tests/mutations/fleet-coordinator-wakeup/`.
- [Committed workspace build](workspace-build.log) and [static Host build](static-build.log): passed. [Binary hashes](binary-sha256.txt) identify the installed private runtime.
- Console: 14 focused tests passed; the added assertion failed against the isolated old implementation. Main and e2e typechecks and the console build passed. All 366 copied assets and the actual embedded index were verified. Vite emitted its chunk-size advisory.
- Applicable staged hooks passed. Rustfmt ran and passed for the implementation commit; it was skipped for the evidence-only commit. Hooks without matching files were skipped as recorded. Public log copies normalize whitespace; the raw Linux logs remain in the checksummed private archive. No global system text, tool schema, or configuration digest changed.

Full workspace test suites, clippy, browser/a11y checks, public OIDC login, public deployment, and cloud-provider qualification were not run for this change. The live route was the owner's explicitly approved ChatGPT bridge, available only to private Control over a loopback SSH forward. Worker guests received no provider/database credentials. The private login session was seeded. Mandatory memory compression remained enabled; configured zero prices do not establish monetary cost, and the token threshold does not strictly reserve simultaneous in-flight calls. See [usage](final/usage-observation.json) and [model metrics](final/model-call-metrics.json).

Two environment preflights were corrected before any model/fleet admission: the transient allocation service initially lacked the dedicated `psql` wrapper on PATH; stopping private Control caused systemd to collect its transient unit, so the service was explicitly re-created after enabling the native fragment. No earlier realm or terminal fleet was reset or reopened. Recovery's shared-drive hold was honored before the build; the existing physical image and isolation guards were retained.

[Export hashes](final/export-manifest.json) identify the protected Mac evidence archive and private database dump, including journals, proposal bundles, and published source. Raw provider/session credentials were excluded from that archive. [Cleanup](final/fixture-cleanup.json) verifies copied credential files absent, private services/ports stopped, exact SSH forwards cancelled, private PostgreSQL stopped, the pool exported, and the namespace removed. The temporary private test-only `CREATEDB` privilege was revoked before the live run. Canonical and earlier diagnostic disks remain in `/var/lib/hearth-fleet-01a16eaa-20261027/pool.raw`; preserve that file and Host state before retiring fcnest. The disks themselves were not copied outside the VM. Original Mac credentials, serving Hearth, evaluation configuration, and unrelated shared-tree edits were preserved. Both recovery and evaluation chats received the explicit window release. No push or production deployment occurred.
