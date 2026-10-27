# Heartbox source review — 2026-10-25

Static review found **no remaining concrete blocker in the inspected paths**. All three previously reported defects are fixed. This conclusion does not qualify native guest execution or establish overall completion.

## Source and scope

Reviewed checkout: `/private/tmp/hearth-heartbox-01a1722f`. HEAD and candidate base: `7d873b6e5db877da17894a2e695260def64f9118`. Review includes the current uncommitted candidate after the source005 native corrections, worker/module formatting and retention-fixture correction; it is not a review of HEAD alone. The candidate also carries the recorded 34-file pre-existing Pact/native/OptChat input snapshot. Those changes and the broader dirty configuration, migrations, tests and documentation are not all covered by this review.

Inspected production paths: `fleet/{heartbox.rs,heartbox/access.rs,transport.rs,runtime.rs,worker.rs,worker_scripts.rs,cleanup.rs,supervisor.rs}`, `service/heartbox.rs`, relevant machine start/tunnel/delete paths in `service.rs`, `threads/{heartbox.rs,fleet.rs}`, and the process framing/cancellation paths in `sshexec.rs` and `tools.rs`, under `crates/hearth-control/src/`. Inspected related ownership, native lifecycle and transport regression assertions. No style findings or unrelated production edits were made.

Reviewed-source SHA-256: `84f276820cb178576b5479fb232771732b53b50ce95bffa4f87c7dba1b843f0c`. This hashes the above 14 paths in the listed order as UTF-8 path, NUL, exact contents, NUL; brace entries expand in written order. Subsequent edits require re-review of the affected behavior.

## Prior findings verified fixed

- **Ordinary start/wake bypass:** `service.rs::start_accounts` and `open_tunnel` now call `require_heartbox_machine_current` before machine locking or activity admission. That helper releases its lookup connection and delegates to the fleet's complete current-authority check for Heartbox attempts. `start_machine` and account reprovisioning share the guarded start path. The new ordinary-start and ordinary-tunnel regression assertions exercise cancelled workers through public Control APIs.
- **Live disk drift hidden by registry state:** `service/heartbox.rs::heartbox_live_view` now compares the host's `disk_gib` with the reserved machine alongside image/CPU/RAM. A mismatching inventory returns an error, and observation cannot substitute the cached disk as evidence. Client-side optional disk remains conditional: an unspecified pin accepts the image-resolved minimum.
- **Payload output confused with UID-prelude refusal:** `threads/heartbox.rs` requires `!output.group_started` before interpreting status 86 plus the UID-mismatch prefix as a pre-execution refusal. A payload that has emitted the authenticated framing marker retains ordinary command evidence.

## Behavioral paths checked

- Fixed initialization, capture and bundle-chunk scripts each receive one `group_script(".", ...)` wrapper in `WorkerWorkspace`. Model tools already use `group_script` or `marked_group_script`. `HeartboxCommand` forwards those scripts unchanged, and the native adapter adds no outer session group. The marker therefore identifies the actual worker command group used by AgentKey cleanup.
- Native execution checks the admitted SQL identity and certificate login, opens the exact native resource, checks guest UID, starts from the admitted person's existing HOME, and supplies a clean environment with a fixed PATH including NixOS tools. Bootstrap derives the workspace from that person's HOME rather than a shared operator path.
- Bootstrap requires a nonempty bounded complete bundle even when base equals seed. It checks SHA-256 before creating the checkout, refuses symlink/nonempty workspace paths, creates a fresh repository and `heartbox/*` branch, verifies both committed seed/base and ancestry, and checks reachable objects before returning readiness. Canonical export and capture use private Git views; host credentials/settings are not copied into the new guest.
- Create and start are separate phases, with a durable start intent and current-authority checks between them. Native create/start/execute also enforce current authority. Command cancellation/deadline signals are forwarded and the owned transport future is awaited; uncertain or truncated results cannot become success. Supervisor grace expiry retains unknown state rather than claiming remote descendants joined.
- Cleanup uses historical exact ownership after revocation, preserves observation errors, verifies stopped state before recording joined execution, and requires artifact or due diagnostic receipt plus destruction intent before deleting. Host absence is independently observed before catalog retirement.

## Checks and limits

This review ran source reads/searches, Git revision/status inspection and source hashing only. No build, Rust test, native guest, network, service, deployment, shared-source sync or mutation proof ran as part of this review. Only this report was written. The earlier exact-source workspace checks and checksum green/red/green proof are recorded separately in [workspace/README.md](workspace/README.md); they do not qualify the native Rust transport.

Use the [verification README](README.md) and its root-owned evidence for current Linux results and unresolved acceptance. Test runs in progress, earlier fixture failures and later fixture corrections must not be inferred to pass from this static review. Actual native qualification remains outstanding; the root reports a correctly targeted ext4 fsync capacity probe taking 57.55 seconds. Guest/tool availability, SSH/vsock behavior, actual UID enforcement, restricted networking and artifact survival after real deletion still require the qualified native journey. No rollout, production cutover, commit or overall completion is claimed.

## Final lint correction review

Snapshot008 flattens only the newly introduced nested `exists`/RPC-error condition in `service.rs::delete_admitted_machine` into an equivalent short-circuiting let chain. When the exact resource is absent, RPC deletion is still skipped; a failed RPC still records its failed audit and returns the original error. The root reviewed this narrow delta. The native lifecycle rerun passed 15/15; the earlier guard proofs identify snapshot007 bytes explicitly. The other strict-Clippy findings were already present in the recorded input: `fleet/integration.rs` and `threads/fleet.rs` are byte-identical to that input; the flagged `cleanup.rs` and `worker.rs` patterns also predate Heartbox. The complete all-target lint inventory may expose additional pre-existing target-specific warnings and must not be represented as a strict warning-gate pass.

Final service source SHA-256: `43169fb538323d9e5886c8354617bc3cd476d611e9bc1a2416b7fe358e8732a0`.

Snapshot009 also flattens the fake native fixture’s owner-mismatch conditional without changing its predicate or error. Production source is unchanged from snapshot008.

Final snapshot009 all-target Clippy inventory completed with nine pre-existing warnings; final cancellation-after-create rerun passed 1/1. These results supplement, rather than replace, the pending actual native guest and egress qualification.

## Partial-create correction, snapshot012

Subsequent inspection disproved an assumption in the earlier cleanup review:
`Host.list` does not enumerate partial creates without a committed record. A
failed rollback can leave a dataset after the state directory was removed. The
root inspected the create/rollback path, new 29-line host presence method, RPC
dispatch, FakeSys recursive inventory and control observation branch. The
correction requires successful exact resource absence before catalog retirement;
errors and partial resources retain uncertainty. It performs no recovery or
destructive action. The host and control removed-fix proofs plus native 17 and
related host 38 green cases are recorded in [presence](presence/README.md).
The earlier no-blocker statement was scoped static evidence and did not detect
this contract gap. Live native qualification remains outstanding.

## Final native evidence

All 615 current snapshot files matched source012 after the actual real test
passed in 245.03 s. The two workers executed as alice/UID 2000 with NoNewPrivs and
blocked external TCP, published separate accepted results, and were actually
stopped/deleted with durable receipts surviving on the retained canonical.
Source was unchanged by the operator prerequisite/observer corrections. The
former AgentBox installation is retired with metadata-preserved history and
an offline rollback copy. See the current README and completion audit; the
earlier pending-native statements describe historical review checkpoints.

## Supervisor correction, source013

The root reviewed the narrow `fleet/supervisor.rs` change and its public-behavior
regression in `tests/fleet_supervisor.rs`, using the Hearth Rust-review skill.
Review includes working-tree changes on candidate base
`7d873b6e5db877da17894a2e695260def64f9118` plus the preserved input overlay;
source013 archive is `cb76df3ed63d65a356034c337dbdf4b0f44a295074245210a01a6d87ff56e352`.
The new select arm keeps the execution future progressing while renew awaits its
transaction lock, while preserving timeout, cancellation, joining and settling.
The regression locks the public database seam across a renewal tick and checks
observable integrated completion. Removing the arm fails exactly that assertion.
All 10 supervisor and 17 native-adapter cases then passed on the Linux builder.
No new broad Clippy run is claimed; the recorded nine baseline warnings and
strict-gate failure remain the lint boundary. The later actual live run passed
after the database storage move; see [activation](activation.md).
