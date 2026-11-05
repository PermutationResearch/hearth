# Script sandbox decisions

This is a chronological decision record for the isolated experiment. Add new
entries instead of rewriting prior decisions.

## 2026-11-02 — Initial execution and snapshot boundary

Use Hearth-owned bytecode and a small line-oriented parser for the experiment;
this is not a commitment to the final customer syntax. Execution stops on a
host-call proposal and does not dispatch it. A snapshot is versioned JSON bytes;
a separately stored SHA-256 digest detects byte changes. This digest alone is
not an authorization mechanism. The adapter to Hearth's journal, approvals,
gateway, ZFS, and crash reconciliation is not implemented.

`gate.sh` checks formatting, Clippy, and the experiment tests. It is a local
experiment gate and does not enforce policy on Hearth's main branch.

## 2026-11-02 — Fixture bridge to the journal

The feature-gated synthetic provider may run a script in the control plane and
submit each proposal through Hearth's existing `thread_tool_calls`, approval,
and result handling. It reconstructs script state from journaled successful
results after a pause; an uncertain, denied, or failed effect stops the script.
This fixture does not publish snapshots to ZFS, execute in the guest, use a real
MCP gateway, or qualify the engine for production.

## 2026-11-02 — Fixture snapshots at the tool boundary

The synthetic fixture now writes a content-addressed snapshot before the
transaction that journals its digest and tool proposal. Continuation loads
that referenced snapshot instead of reconstructing prior script steps. A missing
or damaged file fails the fixture. Its directory is local test storage; this
does not establish production authorization, ZFS behavior, or crash recovery.

## 2026-11-02 — Declarations use active MCP definitions

Generate TypeScript declarations from the MCP host's active canonical tool
definitions, not raw discovery pages. The return type represents the MCP call
result wrapper. Unknown schema features widen to `unknown`; declarations do
not grant authority or replace runtime validation. The script runner does not
yet consume these declarations.

## 2026-11-02 — Bind one-shot runner snapshots to code-mode cells

The one-shot runner binds a code-mode cell ID into version 2 snapshots and
emits code-mode events for proposed calls and terminal results. A resume under
another cell ID is refused. Version 1 experiment snapshots are intentionally
not upgraded. These events remain proposals; the production supervisor must
still journal and authorize them before dispatch.

## 2026-11-02 — Repeated calls and a limited script syntax

Use a per-invocation counter rather than a bytecode position as the host-call
identity. Save the counter and loop state in version 4 snapshots; earlier
experiment snapshot versions are not upgraded. Add a deliberately limited
JavaScript-shaped parser for declarations, array iteration, tool calls and
returns, rejecting syntax outside that subset. This is not a general JavaScript
engine and does not enable customer execution or production authorization.

## 2026-11-02 — Charge value work before execution

Charge fuel before copying or dropping JSON values, including node count and
text length. Counting stops at the available budget. Snapshot serialization
borrows the machine instead of cloning it. Version 5 snapshots reflect this
changed accounting; earlier experiment snapshots are not upgraded. Parsing,
serialization and external calls remain outside fuel accounting.

## 2026-11-02 — Search, filter and return a bounded prefix

Compile a limited array `filter` with a strict comparison to a boolean, string
or null literal, and `slice(0, count)`, to metered bytecode. Reject unsupported
expressions rather than approximating them. Version 6 snapshots fence the new
bytecode; earlier experiment snapshots are not upgraded.

## 2026-11-03 — Opt-in host snapshot transport

Publish bounded snapshot bytes through a preprovisioned host ZFS filesystem
before committing their host, digest and size alongside a proposed child call.
The synthetic fixture rechecks machine access and host identity on restore.
The dataset is not created automatically, and the store remains opt-in. Fake
host tests do not establish ZFS durability or qualify customer execution;
orphan retention and garbage collection remain to be designed.

## 2026-11-03 — Validate the runner response before admission

The host-facing protocol validates a response's cell, event, digest and pending
call in the restored snapshot before returning a proposal. This consistency
check does not attest that a guest executed the requested program and does not
authorize a tool. The caller must still use the journaled approval lifecycle.

## 2026-11-03 — Model a nested fixture as a parent call

The synthetic nested-script fixture records a running `exec` parent and commits
each child proposal with its parent, invocation and snapshot reference. A
child's result remains in the journal but is omitted from model messages and
memory in favor of the parent result. A possibly effective interrupted child
and its parent are marked uncertain; cancellation at an approval settles the
parent and waiting child. This exercises the lifecycle but does not expose
customer `exec` or run the guest interpreter.

## 2026-11-03 — Recover the journaled child before resuming

The shared recovery operation finds the latest parent-derived child, validates
its proposal, snapshot reference and committed result, then loads and verifies
the host bytes. It rechecks the run lease and call state after the load. Missing
or inconsistent records stop the script; a completed child resumes from its
committed result. The synthetic fixture exercises this path, but the built-in
agent and guest runner are not yet connected.


## 2026-11-03 — Exercise the built-in loop behind a fixture switch

A test-only switch connects the built-in model loop to the shared child journal,
ordinary approval resolver, host snapshot RPC and SSH runner protocol. A local
protocol surrogate does not enforce Linux sandbox isolation. Production remains
disabled until the guest runner, tool bridge and host storage are qualified.
Recovery also settles an exec parent if an uncertain child result was committed
before a crash.


## 2026-11-03 — Keep MCP preparation separate from admission

The MCP host can resolve an activated canonical tool to its discovered server
and prepare a protocol call, then validate the response in that server's
session while preserving the original result envelope. It performs no I/O,
schema validation, authorization or journaling; the eventual gateway must do
those before sending. This is not a connected production MCP bridge.


## 2026-11-03 — Validate MCP inputs before preparing a call

The MCP host now validates activated tool arguments against its input schema
before allocating a protocol request, and exposes the same check for an
embedder to use before journal admission. Validators are cached per host,
schemas are limited to 1 MiB, and external references are not fetched. The
linear-time regex engine rejects unsupported backtracking patterns; this is a
compatibility limit, not full support for every valid ECMAScript pattern.
The host remains sans-I/O and does not authorize or journal calls.


## 2026-11-03 — Support owned names in the existing tool catalog

Tool specs now carry borrowed or owned names and descriptions, allowing
reviewed runtime-discovered names to pass through the same thread selection and
approval rule code as built-in names. A test-only dynamic outside tool exercises
the script child journal; it is not an MCP transport. Production discovery,
per-tenant catalog scoping and gateway dispatch remain to be connected.


## 2026-11-03 — Bind scoped MCP calls to the journaled resolver

An explicitly composed gateway supplies scoped dynamic outside tools to the
normal thread selection and approval lifecycle. Child arguments are validated
before snapshot publication and again before final policy and access checks.
The MCP adapter compiles schemas at construction, binds its catalog to one
team, machine and starter, and leaves a protocol session fenced after an
uncertain transport failure. Tests use a fake transport and a test-only runner;
production transport, credentials, configuration and real-host qualification
remain outstanding.


## 2026-11-03 — Bound MCP Streamable HTTP to an explicit catalog

An operator-composed HTTP transport discovers an explicitly selected catalog
and keeps its bearer and session headers on the host. It disables redirects,
proxies and retries, bounds messages and discovery, and refuses unexpected
server requests or literal credential echoes. Local loopback tests cover JSON,
SSE, approval and lost responses; they use synthetic credentials. Encoded
credential echoes are not detected by the literal check. Production startup,
credential provisioning, real HTTPS servers and the guest sandbox remain to be
integrated and qualified.


## 2026-11-03 — Compose one operator-scoped gateway at startup

With the `script-exec` feature, an optional control-plane configuration binds
one MCP endpoint and allowlist to a team, machine and starter. Its bearer is
read from a separate bounded file; initialization fails closed and avoids
including connection details in its error. This exposes only the configured
gateway tools in that scope and does not enable the unqualified script runner.
Local fixture coverage does not qualify a production HTTPS deployment.


## 2026-11-03 — Package the fixed guest runner path explicitly

The runner can be cross-built as a static Linux binary and packaged at
`bin/hearth-script`. An opt-in NixOS guest module links that package into the
fixed path used by the control plane; the default image does not install it.
Packaging is not an isolation guarantee and does not enable production exec.
The Linux process boundary and the NixOS image still require target testing.


## 2026-11-03 — Verify the runner in a disposable ARM64 Linux guest

One network-disabled Ubuntu QEMU guest ran the static runner and observed a
32 MiB address-space limit, fuel exhaustion, deterministic snapshots and resume.
The retained probe and evidence record describe the exact boundary. This does
not qualify isolation, the NixOS image, Firecracker or production exec.


## 2026-11-03 — Restrict runner syscalls before reading input

The Linux runner closes inherited descriptors other than standard input,
output and error, sets `no_new_privs`, and installs an architecture-checked
seccomp allowlist. Setup errors stop the runner before it reads a script.
The ARM64 build and cross-target lint pass. Attempts to run the newer filter
in disposable QEMU guests stalled during guest boot, before the test ran;
the previous Linux probe predates this change and does not qualify it.


## 2026-11-03 — Probe the syscall filter on ARM64 Linux

A later disposable QEMU guest using a verified local image copy passed the
syscall and normal-execution probe. This does not qualify Firecracker or the
production guest.


## 2026-11-03 — Check the seccomp regression boundaries independently

In a second disposable ARM64 Linux guest, separate mutants that allowed
socket, openat or execve, and a runner that skipped its filter, were each
detected. The filtered runner retained normal snapshot and resume behavior.
The verification record retains binary hashes and the test boundary.


## 2026-11-03 — Prepare a real ZFS snapshot probe

The actual ARM64 host binary cross-builds and a guarded disposable-guest probe
can exercise a fresh file-backed ZFS pool through host RPC. The first
network-disabled guest lacked `zpool`, so it created no pool and did not run
the ZFS test. Real storage and power-loss qualification remain outstanding.


## 2026-11-03 — Measure the one-shot runner boundary

A disposable ARM64 QEMU guest recorded 100 samples per case after warmup for
a fresh runner process through response and exit. Raw samples and the exact
boundary are retained in the verification directory. This is not a production
guest or an interpreter-allocation-only measurement.


## 2026-11-03 — Reserve MCP session capacity before admission

A scoped MCP session handles one in-flight request. Concurrent calls now wait
for a gateway-owned reservation before the final schema, access and approval
checks, and a cancellation while waiting is journaled without dispatch.
Reservations are tied to the issuing gateway and released on approval waits,
denials, completion or cancellation. An uncertain remote response still fences
the protocol session rather than retrying its effect.


## 2026-11-03 — Journal cancellation at either reservation boundary

Both cancellation while waiting for a gateway slot and a durable cancellation
observed after acquiring it settle the child without dispatch. The latter
records the child state and its `tool.result` event in the same transaction
that observes the cancellation.


## 2026-11-03 — Give script authors scoped MCP type references

The `exec` tool description includes generated input and result-wrapper types
for MCP tools that survive the thread's scope and configuration selection.
The same enriched definitions feed the recorded configuration digest. Large or
over-complex declarations use a bounded fallback; types are guidance only and
do not replace per-call validation, policy or approval.

## 2026-11-03 — Explicit supervisor opt-in

Make the built-in supervisor available through the explicit,
default-off `script_exec` control-plane setting when built with `script-exec`.
The operator must provision the runner and snapshot store; simulated ZFS and
the runner surrogate do not establish real ZFS or Firecracker qualification.

## 2026-11-03 — Check engineering records from a Git baseline

The experiment gate compares the decision log and known failing check IDs
against a selected commit. Decisions can only be appended and failure IDs can
only be removed. Benchmark summaries are derived from retained raw samples.
These local checks do not constitute server-side main-branch enforcement, and
an empty failure list does not establish that unqualified features are ready.

## 2026-11-03 — Gate main pushes from the checked-out revision

The optional local pre-push hook retains the eval verdict guard and runs the
script gate for main updates. The pushed revision must be checked out with a
clean worktree, and the remote main revision supplies the policy baseline.
New main refs establish an initial baseline. Hook installation and server-side
branch protection remain separate operator actions.

## 2026-11-03 — Distinguish unavailable ZFS from a successful probe

The disposable-guest ZFS probe exits 77 if a required tool or the kernel module
is unavailable. An unmarked guest or a failure during the actual probe exits
nonzero; a zero exit and pass marker require completing the storage checks.
Mocked preflight tests do not substitute for a real ZFS qualification run.

## 2026-11-03 — Keep the local gate check-only

Disable Python bytecode writes throughout the experiment gate, including its
child processes. A separate test runs the gate in a clean disposable Git
checkout with a simulated Cargo command and verifies no files are created.

## 2026-11-03 — Exercise snapshot RPCs on real ZFS

An isolated ARM64 QEMU guest passed snapshot publication, pool export/import,
digest verification and corruption detection using real ZFS. This evidence
does not qualify power-loss behavior, Firecracker, the production host, or the
complete control-plane flow on a real ZFS store.

## 2026-11-03 — Recover a published snapshot after abrupt guest stop

On real ZFS in an isolated ARM64 QEMU guest, a second host RPC read the exact
acknowledged snapshot after the emulator was killed and the same disk was
restarted. This is evidence for that guest/emulator interruption boundary, not
for loss of power to the physical host or a Firecracker deployment.

## 2026-11-03 — Exercise approval and resume against real ZFS

A customer-style control-plane test parked for approval and resumed from a
snapshot hosted on real ZFS in a disposable guest. A test-only relay forwarded
the snapshot RPCs; the model, runner and other machine operations were fixtures.
The test is explicitly ignored unless its isolated guest and database are set up.

## 2026-11-03 — Use the real runner in the real-ZFS customer flow

The isolated approval-and-resume test also runs the actual Linux sandbox as an
unprivileged guest user and counts start and resume invocations. The model,
search tool, machine lifecycle and test relay remain fixture boundaries; this
does not qualify Firecracker or production SSH transport.

## 2026-11-03 — Run the sandbox inside nested Firecracker

An ARM64 Firecracker microVM under an emulated KVM host ran the actual sandbox
runner and syscall-denial probe successfully. Its minimal root initramfs is not
the production guest image and did not exercise the customer approval or ZFS
flow; production Firecracker qualification remains open.

## 2026-11-03 — Combine MCP approval, Firecracker and real ZFS

A customer-style test approved one local HTTP MCP call and resumed a script
inside nested Firecracker from a real-ZFS snapshot. The model, MCP server,
machine lifecycle, test transports and minimal microVM image remain fixtures;
production SSH, guest image and deployment qualification remain open.

## 2026-11-03 — Exercise pinned host SSH against real ZFS

The customer MCP approval test used `SshHostRpc` with a pinned host key and
forced host RPC command for snapshot publication and restore on real ZFS.
An incorrect host key was rejected. Guest runner transport and machine
lifecycle remained fixtures; production guest SSH and deployment remain open.

## 2026-11-03 — Exercise certificate-authenticated guest SSH

The isolated customer MCP flow passed with Hearth's `AgentKey` connecting to
OpenSSH inside nested Firecracker, while snapshot RPCs used pinned host SSH to
real ZFS. Principal provisioning and TCP forwarding were test-only, and the
minimal guest is not the production NixOS image. Deployment qualification
remains open.

## 2026-11-03 — Charge source size before parsing

Starting a script charges one fuel unit per started 256 bytes of source before
parsing. A request without enough fuel stops before parsing, after validating the
cell identity. The charge is a deterministic proxy, not a measured CPU limit;
serialization and operating-system work remain outside fuel accounting.

## 2026-11-03 — Recheck source fuel in nested Firecracker

The rebuilt runner passed the customer MCP approval and real-ZFS resume flow
over guest and host SSH. A separate guest SSH probe confirmed that a padded
script exhausts low fuel and finishes with sufficient fuel. The disposable
guest and local service fixtures do not qualify production deployment.

## 2026-11-03 — Charge returned values

Returning a value charges for its JSON nodes and text before the value leaves
the machine. This includes a tool result returned directly after resume, so a
large result cannot bypass fuel accounting by avoiding intermediate copies.
The charge remains a work proxy, not a measured CPU limit.

## 2026-11-03 — Provide an opt-in scripted NixOS root filesystem

The guest flake exposes `lib.scriptedRootfs` to build an image from a supplied
runner and target system. The default image remains unchanged; including the
runner does not enable the control-plane feature. Evaluation checks cover both
guest architectures and the image closure, but no Linux image build or boot
was performed in the available environment.

## 2026-11-03 — Validate the supplied guest runner at image build

The scripted NixOS image builder checks the immutable input with `file`,
requiring a matching 64-bit static ELF executable and refusing an ELF
interpreter. The check prevents common architecture and linking mistakes;
it does not establish provenance or qualify the resulting guest image.

## 2026-11-03 — Accept single-quoted script strings

The JavaScript-shaped parser accepts single-quoted strings in literals, object
keys and tool names, including JSON escapes and an escaped apostrophe. Unknown
escapes are rejected. This extends the documented subset without claiming a
general JavaScript implementation or changing snapshots.

## 2026-11-03 — Bound the combined runner exchange

Resume requests can contain both an encoded 8 MiB snapshot and a tool result.
The runner and SSH supervisor share a 24 MiB request cap and a 32 MiB response
cap; exceeding either fails closed. These bounds do not increase the runner's
128 MiB address-space limit or guarantee every maximum-size combination fits.

## 2026-11-03 — Split indexed journal passages in one scan

A 7 MiB MCP result made the previous history-index trigger hold the thread
row lock beyond the run lease. Migration 79 replaces repeated long-prefix
substrings with one scan into 384-character chunks and the same 128-character
overlap. Existing passages remain intact; fresh and upgrade tests compare the
new output to the previous behavior. The journal remains authoritative.

## 2026-11-03 — Read snapshot blobs in larger bounded chunks

Hosts accept snapshot reads up to 1 MiB while uploads remain 32 KiB. The
control plane retries at 32 KiB only when an older host explicitly reports its
read-limit error. Length and full SHA-256 checks remain mandatory; this reduces
host RPC round trips without changing the snapshot or journal format.

## 2026-11-03 — Allow returns inside loops

Compile an unconditional return in a loop to the existing return instruction.
An empty loop falls through, while a resumed tool call can return from the
current iteration. Reject statements after an unconditional return in the
same block. This does not add conditional statements or change the snapshot format.

## 2026-11-03 — Add conditional branches to the script subset

Braced `if`/`else` statements compile to a conditional jump; strict scalar
comparisons compile to a separate, fuel-charged instruction. JSON truthiness
matches JavaScript for supported values. Array and object identity comparisons
fail instead of comparing their contents. New runners can restore older
snapshots; older runners reject snapshots containing the new instructions.

## 2026-11-03 — Fence branch bytecode and preserve version 6 recovery

Write version 7 snapshots for the conditional instructions and retain a reader
for genuine version 6 snapshots. Reject version 6 bytes containing the new
instructions. Journal the version decoded from the published bytes and require
that same version during recovery. Roll out version 7 readers before writers;
earlier experimental snapshot versions remain unsupported.

## 2026-11-03 — Recover branch snapshots already written as version 6

The experimental build immediately before the version 7 fence had already
written branch instructions in version 6 snapshots. Accept those snapshots in
capable readers so parked runs are not stranded. Older version 6 readers
without branch instructions still reject them. The journal version, digest,
cell and pending-call checks remain in force, and new writes use version 7.

## 2026-11-03 — Retry an ambiguous snapshot upload reply once

Retry a failed host append or finish once with the identical request. The host
checks append overlap and published digests, so a reply lost after successful
storage can be recovered without repeating a customer tool call. Persistent
host failures still stop publication, and journal admission and approval
remain required before dispatch.

## 2026-11-03 — Preserve untyped required MCP arguments in declarations

JSON Schema can require a key without defining it in `properties`. Render such
keys as required `unknown` fields so generated script types do not suggest that
an argument accepted by the type will pass admission when the key is absent.
The gateway remains authoritative for all argument validation.

## 2026-11-03 — Exercise verified HTTPS in a local customer flow

Use a temporary CA and loopback TLS proxy to test the MCP transport with
certificate and hostname verification enabled. The synthetic-provider-only
test entry point adds the temporary CA; production configuration continues to
use platform trust. This fixture does not qualify a production MCP endpoint.

## 2026-11-03 — Reserve in-flight snapshot publications

Before a built-in or nested script publishes bytes, commit a Postgres
reservation binding its thread, parent, run, invocation, lease owner, host and
digest. No database connection is held during host I/O. The successful child
transaction removes the reservation with the snapshot event and proposal;
known failures attempt cleanup, while a crash may leave a reservation for
reconciliation. A short shared advisory lock coordinates creation with a
future collector. No garbage collection is enabled by this change. Before a
collector is enabled, every writer, including the synthetic direct-store path,
must use the coordination protocol and stale reservations must be reconciled.

## 2026-11-03 — Reconcile reservations under the thread lease

On lease takeover, remove reservations belonging to the fenced generation in
the same transaction as the new lease. The periodic recovery pass also checks
up to 128 candidate threads, locks each ancestry, and rechecks the current
state and lease before removing abandoned reservations. Live reservations,
snapshot bytes and journal entries are preserved. Blob collection remains
disabled until every writer uses the publication coordination protocol.

## 2026-11-03 — Coordinate synthetic host-backed publication

The synthetic direct host-store fixture now reserves the same host and digest
before upload and removes the reservation atomically with its journaled
proposal. Its separate local test store does not write host blobs. Blob
collection is still disabled; a collector and rollout fencing remain to be
implemented and verified.

## 2026-11-03 — Add disabled host-side collection primitives

The host can list bounded, sorted pages of snapshot digests and can remove the
published and partial files for one validated digest. Removal verifies the
private ZFS store, refuses non-files and syncs the directory, including on a
retry. It is disabled in production host configuration: the host cannot infer
whether Postgres references a blob. A control-plane collector and an
older-writer rollout fence must be completed before enabling removal.

## 2026-11-03 — Preserve snapshot references across journal redaction

Index host and snapshot digest in Postgres in the same transaction as each
snapshot event. The index is append-only and retains these structural
identifiers even if the event payload is subsequently redacted. Existing
redacted or malformed events are marked uncertain rather than guessed; a future
collector must refuse to collect while any such reference is unresolved. This
index is derived from the journal and does not enable collection.

## 2026-11-03 — Fence older snapshot publishers in the journal

Add a one-way, owner-activated database fence that defaults off. Once active,
host-backed snapshot events require a matching live publication reservation;
activation waits for earlier snapshot event transactions to finish. The
serving role cannot change or activate the fence. This fences old publishers,
but does not enable deletion: a collector still needs durable coordination
with host removal across control-plane connection loss and crashes.

## 2026-11-03 — Persist deletion claims and host generations

Reserve a host and digest in Postgres under the publication coordination lock
only after checking the active rollout fence, journal references and uploads.
The reservation blocks subsequent publishers and survives a collector crash.
The host records each deletion generation before removal and marks it complete
after directory synchronization. Repeating a completed generation is a no-op,
so a delayed retry cannot remove a later publication. Unfenced deletion is
refused. These primitives do not start a collector or enable host removal.

## 2026-11-03 — Recover deletion claims before scanning

An explicitly invoked control-plane collection page retries durable pending
claims, validates a bounded host inventory, reserves each unreferenced digest,
and clears only the acknowledged host generation. A lost host reply leaves the
claim for the next invocation. This library path does not yet provide an
operator command, schedule collection, or enable host removal.

## 2026-11-03 — Expose audited local snapshot collection

Expose one bounded collection page through the local administrator command.
Authorization and a started audit record precede host work; a second audit
records completion or failure. The response identifies both the next inventory
cursor and whether additional interrupted claims remain. Host removal is an
explicit, default-off configuration requiring the snapshot store; a database
owner must separately activate the one-way publisher fence. Collection is not
scheduled automatically.

## 2026-11-04 — Renumber migrations and adopt the v3 protocol for integration

Base the integration candidate on `feat/integration-candidate`. Earlier entries
and verification records call the history-index and snapshot migrations 79 to
83; they are now 97 to 101, above every number another branch claims. Nothing
above 78 has been applied to the live database. Adopt the v3 `code_mode.rs`,
whose nested-call admission requires a policy decision, and keep the shared
token helpers. The runner still uses only `RuntimeEvent`. Earlier evidence was
recorded on the old numbers and base; it does not verify this merge.
