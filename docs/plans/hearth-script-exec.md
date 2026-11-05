# Journaled script execution

Status: implementation in progress in the isolated script candidate. This is a
construction and verification plan, not a claim that `exec` is available to
customers. The interpreter, built-in supervisor and test fixtures are experiments.

## Candidate verification, 2026-11-04

The local candidate starts from merge `7286860f` with subsequent
integration fixes committed in its isolated branch. The original merge failed to compile because runner events
were not serializable; the candidate restores their wire serialization. Tool
results now carry an explicit text/JSON format through the journal and both
script recovery paths. Old JSON-looking journal strings are ambiguous and are
refused with a reconciliation message; unambiguous legacy text still resumes.
The crash-test subprocesses inherit the fixture's existing test SSH CA.

In an isolated ARM64 Linux VM with disposable PostgreSQL, the control plane
compiled with `script-exec` enabled and with the default features. The engine
suite passed 39 tests, the Linux sandbox probes passed 2, and the built-in
script integration target passed 49 with 6 rig-dependent tests ignored. Six
focused journal, gateway, migration and transport targets passed 50 tests with
one real-ZFS test ignored; two result-format unit tests passed. A regression for
JSON-looking text failed with the type fix removed in the isolated VM and
passed with the fix restored. The restored journal source in the VM matched the worktree SHA-256. The
integration-factory and desktop JSON producers were also marked structured:
their type assertions each failed before the fix, then their two complete test
targets passed 17 tests, and the default-disabled build passed again.
On 2026-11-05, the disposable VM disk was copied to LaCie and all allocated
source regions were read back and matched; the copied 24 GiB guest booted and
its changed Rust files matched the worktree. After expanding the external disk
to 64 GiB, the guest did not reach SSH while another VM was active on the same
volume. A graceful stop initially failed and a second attempt stopped it. The
expanded guest initially had not passed a boot or filesystem check. After
hearthtest was confirmed idle and stopped on 2026-11-05, the expanded guest
booted, mounted its 61 GiB ext4 root read-write with 53 GiB free, reported a
clean filesystem state, and its 14 modified Rust files matched the worktree.
PostgreSQL accepted connections. An archived system journal failed verification
after an unclean shutdown. During the full workspace build the guest spent
around 90% of its time under I/O pressure and two rustc processes accumulated
only about 17 CPU seconds over seven minutes. The build was interrupted during
compilation (exit 130), its orphaned compilers stopped, and the guest was synced
and shut down. It did not reach test execution. The original internal 24 GiB
VM disk was retained and then used as the working disk because external I/O
remained unreliable. Reproducible incremental caches and finished test binaries
were removed and guest free blocks trimmed, recovering about 2.9 GiB on the
host. The verified external copy was retained.

On 2026-11-05 the ARM64 Linux VM ran all 353 selected Rust workspace target and
doc-test sections one at a time: their latest results reported 2,809 passed,
0 failed and 81 ignored. Eleven targets contained only ignored tests and do not
establish coverage. An initial purchase-gateway failure passed after installing
checksum-verified Node 24.22.1 and the payment adapter's locked production
dependencies. The exhaustive authorization matrix initially omitted the
`CollectScriptSnapshots` action; adding the local-administrator-only column
made that target pass. The boards target passed after creating the documented
`hearth_app` role in the disposable database.

The sectional package runs did not inherently reproduce workspace feature
unification. A separate `hearth-agent-tools --features full` run passed 96
tests, including feature-gated MCP tests, and the provider registry passed with
its workspace-unified `synthetic` feature. The final `builtin_script` target
passed 49 with 6 rig-dependent tests ignored, both normally and when configured
to use the restricted `hearth_app` database role. Linux sandbox probes passed
2 tests. The default control dependency tree excluded the script engine, and
its configuration test rejected `script_exec = true` without the feature.
Engineering policy, 14 focused Python tests, gate cleanliness, workspace
formatting and experiment Clippy passed. The VM and worktree matched for 5,576
of 5,577 tracked regular files; the only difference was this plan document.
Per-section logs and the result ledger are retained outside the VM in
`outputs/hearth-code-mode-reconciliation-20261104/sectional-test-evidence-20261105.tar.gz`
in the operator's HSM workspace. These local checks do not replace the
production-host, power-loss, guest-image, external gateway and provider gates.
The payment adapter passed 66 Node tests and its TypeScript check; the ACP
adapter passed 75 Node tests and its TypeScript check. The integrations tool
passed its syntax check and all 39 tests after provisioning a disposable
headless browser and fonts. The console passed 568 unit tests, its TypeScript
check and production build. Its self-contained browser spec passed all 20 tests
after generating visual samples in the disposable VM; that sample generator
used Chromium without its browser sandbox and does not qualify production
isolation. The end-to-end suite requiring a real Firecracker host was not run.

Two full Rust workspace test attempts were interrupted during compilation by
the host storage guard; neither reached test execution. A third, on LaCie, was
interrupted because of severe I/O stalls before test execution. These checks do not
qualify the final complete workspace, an external MCP provider, a non-nested
Firecracker host, or physical power loss. Keep
`script-exec` and `script_exec` off until their separate security and rollout
checks pass. Further current test results must be recorded separately rather
than inferred from these focused checks.

## Authority and workspace verification, 2026-11-05

On the authority-fix candidate, a fresh sectional workspace run reported 2,902
passed, zero failed and 81 ignored across 353 target and documentation sections
once the corrected migration-list expectation was retried. Forty-nine sections
had no passing tests, including empty and ignored-only targets. The 18 routine
regressions passed again with the restricted `hearth_app` database role; the
built-in Script target passed 49 and ignored 6 under that role. Two previously
ignored SSH tunnel revocation tests and 17 DNS/proxy tests passed in a private
network namespace.

Nine previously ignored real code-tool tests first ran with GDB 17.1 and
Rust analyzer: five passed and four GDB breakpoint tests failed. A separate GDB
CLI probe on a fresh C program failed with an SVE/SSVE vector-length error in
the ARM build VM, independently of Hearth's adapter. On the nested Linux 6.8 VM,
a plain breakpoint succeeded and all six GDB cases passed with GDB 15.1. A
subsequent nine-test run passed eight and intermittently failed the analyzer
rename once. A delayed-first-status regression reproduced a readiness gap;
after fixing it, all seven language-tool tests and all nine real code-tool
tests passed. The three changed source and test files matched the tested VM.
The initial failure and both passing runs remain in the operator's evidence
archive; this does not qualify a production guest.

These results do not qualify the real-ZFS/Firecracker, physical power-loss,
production guest, or enterprise-provider boundaries. Both experimental
features remain disabled.

## Existing boundaries

- `threads/run.rs` drives a built-in turn under the existing run lease. Before
  each model step it calls `resolve_calls`; `threads/calls.rs` admits calls,
  reads current approval rules, records results and handles interrupted calls.
- `thread_tool_calls` and `thread_events` are authoritative. A tool result is
  committed with its journal event. A possibly effective interrupted call is
  uncertain unless the existing recovery policy can establish its outcome.
- `hearth-agent-tools` can discover MCP definitions, generate declarations and
  validate arguments against offline schemas. An explicitly composed gateway
  now binds an activated MCP catalog to one team, machine and starter. Its
  tools enter the existing selection, approval and child-journal paths, with
  validation before publication and before the final policy check. The bridge
  uses a Streamable HTTP transport with an operator-supplied endpoint, bearer
  and explicit tool list. Local loopback tests exercise discovery, JSON and SSE
  responses, approval and uncertain calls. An opt-in `script-exec` build can
  construct one explicitly scoped gateway from control-plane configuration;
  calls sharing its MCP session reserve capacity before final schema, access
  and policy checks. Cancellation while waiting is recorded before dispatch.
  The model-visible `exec` description includes bounded input and result
  declarations for MCP tools selected in that thread; the same description is
  included in the recorded configuration digest. These types grant no access.
  A local verified-TLS customer flow is recorded in
  `experiments/hearth-script/verification/customer-mcp-https-loopback-2026-11-03.md`;
  HTTPS against a production server has not been qualified. Server-initiated requests are
  rejected; schemas requiring backtracking regex patterns are rejected. The
  native model gateway handles scoped model traffic separately.
- `hearth-host` checkpoints the machine's ZFS volume separately from script
  blobs. A running Firecracker disk checkpoint needs a host flush because the
  guest's flush can be ignored. The opt-in script blob RPC verifies its ZFS
  filesystem and synchronizes publication. A disposable ARM64 QEMU guest has
  exercised it against real ZFS; production host and power-loss qualification
  remain outstanding.
- The experimental runner emits call proposals and a snapshot. It is not
  installed in a qualified guest or enabled in production. An opt-in NixOS
  guest module can link a separately built runner package at the fixed path;
  neither that image nor the runner's isolation has been qualified. Its
  JavaScript-shaped language is a limited subset; it is not a general JS VM.
  The runner now installs a Linux syscall allowlist and closes nonstandard
  inherited descriptors before reading input. An ARM64 Linux QEMU probe
  verified selected denials; production guest qualification remains outstanding.
- The ordinary SSH command collector retains at most 4 MiB of stdout. The
  internal runner exchange accepts requests up to 24 MiB and responses up to
  32 MiB, and rejects dropped output,
  failed commands and incomplete request writes. Responses above that bound
  fail closed. These transport bounds do not guarantee that every combination
  fits the runner's separate 128 MiB address-space limit. A feature-gated wrapper also checks cell, event, digest and the
  snapshot's pending call. These checks do not attest guest execution or grant
  tool authority. The opt-in test supervisor calls it, but the
  fixed guest runner path still needs installation and qualification.
  One 13,632,118-byte resume request passed under that address-space limit in
  an isolated ARM64 Linux guest; see
  `experiments/hearth-script/verification/linux-large-exchange-arm64-qemu-2026-11-03.md`.

## Experimental gateway configuration

An opt-in `script-exec` build accepts one gateway in the control-plane config:

```toml
[mcp_gateway]
server = "issues"
endpoint = "https://mcp.example.org/mcp"
bearer_file = "/etc/hearth/issues-mcp-token"
tools = ["search", "resolve"]
team = "00000000-0000-0000-0000-000000000001"
machine = "00000000-0000-0000-0000-000000000002"
starter = "00000000-0000-0000-0000-000000000003"
timeout_secs = 30
```

Use real scope IDs and a control-plane-readable secret file. The endpoint must
be HTTPS, without user information, query or fragment. Startup fails if the
configured server, file, tools or schemas cannot be initialized. The binding
offers tools only in the exact configured scope; changing it requires a restart.
This gateway option does not enable `exec`.

## Production execution contract

1. Expose `exec` only when the qualified guest runner, tool gateway and durable
   snapshot store are configured. A model-supplied script receives a bounded
   fuel and address-space budget and only the tools selected for that run.
   Credentials and direct external network access stay outside the script.
2. Treat `exec` as a parent call with an ordered series of child calls. Each
   child has a stable identity derived from the parent and a per-invocation
   counter in the snapshot; source instruction positions are not identities.
   The ordinary run loop must distinguish a parked parent from a running child:
   a reentrant scan must not treat the parent as an interrupted effect or
   reissue an already resolved child. Nested `exec` is refused initially.
3. At a host-call boundary, persist the bounded, versioned VM bytes to a
   host-managed ZFS-backed store. Verify the digest and durability before a
   database transaction records the snapshot reference and creates the child
   proposal. The transaction binds parent, child, thread, run, machine, byte
   count, digest and engine/snapshot version. An orphan blob is not a commit.
   A missing, mismatched or unsupported snapshot stops the parent rather than
   restarting its script from the beginning.
   Child proposals and results remain visible in the journal, while the model
   transcript must contain the parent `exec` call and its final result without
   emitting child results as unmatched model tool messages. Any lookup index
   for the parent/child relationship must be committed with the journal event.
4. Submit each child through the same access check, `approval_rules`, call
   state and result journal used for ordinary Hearth tools. Resolve arguments
   and policy for that exact child; an approval for one child grants no other
   call. A deny, revoked access, cancellation or unknown tool prevents the
   effect. The gateway supplies credentials only after admission and never
   places them in the guest script or snapshot.
5. Resume only from a snapshot referenced by the committed journal and only
   with the corresponding committed result. The supervisor must preserve the
   existing tool classification and reconciliation rules: a child that may
   have taken effect but has no known result is not automatically repeated.
   On denial, failure or uncertainty, retain earlier committed child results and
   end or park the parent with an explicit outcome.
6. A production MCP adapter must map discovered, scoped tool names and input
   schemas to the same admission path, with runtime schema validation. Generate
   declarations from the admitted catalog, including the actual result wrapper;
   declarations are assistance to the script author, not authorization. Script
   `store`/`load`, if added, must be session-local or backed by Postgres rather
   than an independent durable source of truth.

The synthetic provider can publish through the host RPC and record the host,
digest and size alongside a child proposal. The control plane rechecks machine
access and validates the reference on restore. Its nested call now uses the
ordinary resolver scoped to that call, so a running parent or proposed sibling
is not treated as the child. A nested fixture now records a parent call and
atomically binds each child and snapshot reference to it; it marks a child and
parent uncertain when an effect may have happened without a committed result.
Child publication now uses a shared feature-gated journal operation that
requires the run lease, derives the tool class from the admitted catalog and
checks the snapshot's pending call and cell before host publication.
The matching recovery operation locates the child from the parent-derived call
identity, verifies its proposal, snapshot reference and any completed result,
and rechecks the lease and call state after loading the host bytes. The nested
fixture and the built-in supervisor use this operation.
Child results remain in the journal while model memory contains the parent
result. Large journaled results use a linear passage splitter for the derived
history index; migration 97 leaves existing indexed passages unchanged.
Cancellation during approval settles the parent and the waiting child.
A built-in supervisor uses the ordinary model loop and SSH transport; its test
runner is a protocol surrogate without sandbox isolation. Builds with the
`script-exec` feature parse the top-level `script_exec` setting, which defaults
to false; builds without the feature reject it. Normal server startup currently
refuses `script_exec = true` until the security gates pass. Operators must also
provision the guest runner and host snapshot store before eventual use. Retention,
real ZFS power-loss and production-host qualification, production Firecracker
qualification, and production gateway qualification remain outstanding. The existing machine
checkpoint/restore lifecycle remains distinct and restoring a script blob does
not replace the machine disk.

## Experimental guest runner package

Build a static Linux runner with an installed Rust musl target:

```sh
scripts/build-script-runner.sh aarch64 /tmp/hearth-script-package
```

The result is `bin/hearth-script` under that output directory. The command
does not install it in a guest or enable `exec`. To build an opt-in ARM64
NixOS root filesystem from the repository root, with an appropriate Linux Nix
builder and its dependencies available:

```sh
HEARTH_RUNNER=/tmp/hearth-script-package/bin/hearth-script \
  nix --extra-experimental-features 'nix-command flakes' build --impure --expr '
    let f = builtins.getFlake ("path:" + builtins.toString ./images/nixos);
    in f.lib.scriptedRootfs {
      system = "aarch64-linux";
      runner = builtins.path { path = builtins.getEnv "HEARTH_RUNNER"; name = "hearth-script"; };
    }'
```

The module creates the fixed `/usr/local/libexec/hearth-script`
link during boot. The flake's scripted builder checks the supplied binary's
ELF class, architecture and static linking, and rejects an ELF interpreter.
It does not verify provenance or prove that the binary is the Hearth runner.
Direct users of the module's package option are responsible for their own
checks. The stock flake image remains
unmodified. For x86-64, build with `scripts/build-script-runner.sh x86_64 ...`
and use `system = "x86_64-linux"`. Evaluate and test the custom image before
use. Both architectures passed configuration evaluation; the opt-in image has
not been built or booted in this environment.
To exercise the generated validation command on a host with Nix and `file`,
set `HEARTH_TEST_RUNNER` to a built ARM64 runner and run
`python3 -m unittest discover -s scripts/tests -p test_hearth_nix_runner_validation.py`.
Without that environment variable the test is skipped.
An ARM64 Ubuntu QEMU process probe is recorded in
`experiments/hearth-script/verification/linux-arm64-qemu-2026-11-03.md`;
it does not qualify the NixOS image or sandbox isolation.

## Experimental host store configuration

Provision a ZFS filesystem named `<HEARTH_POOL>/script-snapshots` mounted at
`<HEARTH_ROOT>/script-snapshots`, owned by the host service user with mode
`0700`, and with `sync=standard` or `sync=always`. Enable it explicitly with
`services.hearth.host.scriptSnapshots = true` (or the host's corresponding
environment option). Hearth does not create the dataset. The host verifies the
dataset, mount, sync setting and directory before each operation and refuses
unverified storage. Snapshots are bounded to 8 MiB, uploaded in chunks of at
most 32 KiB, and read in chunks of at most 1 MiB. The control plane falls back
to 32 KiB reads if an older host explicitly rejects the larger limit.
Publication verifies SHA-256 and synchronizes the bytes and
directory before returning the digest. A blob published before its journal
transaction can be orphaned. Built-in and nested script publication now records
an in-flight Postgres reservation before host I/O and clears it with the child
commit. Lease takeover and a bounded periodic recovery pass reconcile stale
reservations while preserving live uploads. The synthetic host-backed writer
uses the same reservation protocol; its local test store is separate.
The host has bounded snapshot inventory and an idempotent single-digest
removal primitive. Removal is disabled by default in the host configuration.
An append-only Postgres index captures each snapshot event's host and digest
atomically and retains those structural identifiers if the event is redacted.
Backfilled redacted or malformed events are marked uncertain; a collector must
fail closed while any reference is unresolved.
An owner-activated, one-way database fence can reject host snapshot events
without an active matching reservation. It defaults off, and activation waits
for earlier journal insertions to finish. The serving role cannot activate or
disable it. Postgres can reserve an unreferenced digest for deletion and block
new publishers while that reservation persists. The host supports a durable,
monotonic removal generation that makes delayed retries harmless after a later
publication. The legacy unfenced removal RPC is refused. The control-plane
collector can recover pending claims and process a bounded host inventory page,
preserving referenced and in-flight snapshots. `hearth-control host
collect-snapshots <name> [--after SHA256] [--limit N]` runs one audited page as
the local administrator. Continue with `next` when present; when `pending_more`
is true, run another page to recover the remaining interrupted claims.
Collection is not scheduled automatically. Fenced host removal and the
Postgres-backed, audited collector have passed disposable real-ZFS tests. See
`experiments/hearth-script/verification/fenced-removal-real-zfs-arm64-qemu-2026-11-03.md`
and `experiments/hearth-script/verification/collector-real-zfs-arm64-qemu-2026-11-03.md`
for the test relay and failure-injection boundaries.

For an explicit rollout, first deploy reservation-aware writers everywhere,
resolve any uncertain historical snapshot references, then execute
`SELECT activate_script_snapshot_fence()` as the database owner. Activation is
one-way. Enable `services.hearth.host.scriptSnapshotRemoval` on hosts only
after the store and rollout fence are ready; it defaults off and requires
`scriptSnapshots`. This option changes configuration only when deployed.
This configuration is experimental and does not itself enable
customer `exec` or configure the separate MCP gateway.

## Required evidence before enabling `exec`

- A customer-style search, filter and return-10 script and a loop with 42
  separately journaled effects, including denial of a later call.
- Restart/failure injection before and after snapshot publication, approval,
  dispatch, result commit and resume. Verify no uncommitted proposal runs and
  no uncertain external effect is replayed. Test changed rules and revoked
  access before dispatch.
  A controlled PostgreSQL fixture now covers replacement after a successful
  child result is committed but before script resume, asserting that the result
  is reused and the simulated effect is not repeated. This is a simulated
  crash boundary, not evidence of a process kill at every listed boundary.
  A separate control-plane test process was SIGKILLed after an outside-tool
  fixture wrote its effect but before it returned a result. Recovery recorded
  uncertainty without a repeat; its simulated storage boundary is documented
  in `experiments/hearth-script/verification/script-child-process-kill-2026-11-03.md`.
  Another test SIGKILLed the control-plane process after the child result
  committed but before the runner resumed; recovery completed the parent
  without repeating the effect. See
  `experiments/hearth-script/verification/script-result-commit-process-kill-2026-11-03.md`.
  A third process-kill test stopped after host snapshot publication but before
  the proposal transaction, then verified reservation cleanup and a fresh
  approval before dispatch. See
  `experiments/hearth-script/verification/script-snapshot-publication-process-kill-2026-11-03.md`.
  A fourth killed the process after approval committed but before the child's
  start transaction, then verified the replacement dispatched once without a
  second approval. See
  `experiments/hearth-script/verification/script-approval-process-kill-2026-11-03.md`.
- Linux guest tests for memory and fuel limits, unavailable tools, secrets and
  network isolation, malformed scripts and protocol input. Fuzz parser and wire
  boundaries, with retained failing inputs and independent invariants.
  A nested ARM64 Firecracker microVM ran the sandbox and syscall-denial probe;
  see `experiments/hearth-script/verification/firecracker-sandbox-nested-arm64-2026-11-03.md`.
  It used an emulated outer host and a minimal initramfs, not the production image.
  A bounded fixed-seed parser/protocol fuzz run is recorded in
  `experiments/hearth-script/verification/script-protocol-fuzz-2026-11-03.md`.
- Actual ZFS write, sync, restart and corruption tests on an isolated host;
  record source and binary identities. The local fixture does not satisfy this.
  A disposable ARM64 QEMU guest passed the host RPC probe against real ZFS,
  including pool export/import and corruption detection; see
  `experiments/hearth-script/verification/real-zfs-arm64-qemu-2026-11-03.md`.
  A second guest recovered the same acknowledged snapshot after an abrupt QEMU
  stop and restart; see `experiments/hearth-script/verification/zfs-abrupt-guest-stop-arm64-2026-11-03.md`.
  A customer-style control-plane approval and resume also passed with snapshot
  RPCs forwarded to real ZFS; its fixture boundaries are documented in
  `experiments/hearth-script/verification/customer-flow-real-zfs-arm64-2026-11-03.md`.
  A further run used the real Linux sandbox runner in the same guest; see
  `experiments/hearth-script/verification/customer-flow-real-runner-zfs-arm64-2026-11-03.md`.
  An MCP approval and resume has also passed with the runner inside nested
  Firecracker and snapshots on real ZFS; its fixture boundaries are in
  `experiments/hearth-script/verification/customer-mcp-firecracker-zfs-arm64-2026-11-03.md`.
  A further run used the pinned-key `SshHostRpc` for the snapshot operations;
  see `experiments/hearth-script/verification/customer-mcp-firecracker-zfs-host-ssh-arm64-2026-11-03.md`.
  A subsequent run also used Hearth's certificate-authenticated guest SSH
  transport; see `experiments/hearth-script/verification/customer-mcp-firecracker-zfs-guest-ssh-arm64-2026-11-03.md`.
  A two-approval flow with 4 MiB and 7 MiB local MCP results passed through
  the same guest and host SSH boundaries after fixing the history-index lease
  failure; see `experiments/hearth-script/verification/customer-large-mcp-firecracker-zfs-2026-11-03.md`.
  A follow-up with 1 MiB bounded snapshot reads passed with 18 read RPCs; see
  `experiments/hearth-script/verification/customer-large-mcp-fast-snapshot-2026-11-03.md`.
  Physical host power-loss and production-host qualification remain outstanding.
  The probe exits 77 when ZFS tools or the kernel module are unavailable;
  only its pass marker and zero exit after the full probe indicate a pass.
- Measurements of sandbox startup, memory and fuel behavior on the qualified
  target. Do not report the 60–140 microsecond figure without measurements of
  Hearth's implementation and a stated measurement boundary.
  A one-shot ARM64 QEMU measurement, including process and protocol overhead,
  is recorded in `experiments/hearth-script/verification/runner-benchmark-arm64-qemu-2026-11-03.md`;
  it is not a qualified production-target measurement.
- Repository-level checks for the decision log, a gate enforced before main,
  measured status and ratcheting known-failure lists. A local experiment gate
  checks append-only decisions and a shrinking failure list against a Git
  baseline, and derives benchmark summaries from retained samples. The optional
  local pre-push hook runs the gate for a clean checked-out main update. Hook
  installation and server-side branch protection remain outstanding.
