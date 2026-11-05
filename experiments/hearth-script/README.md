# Hearth-owned script VM experiment

This small bytecode interpreter is an isolated experiment, not a customer feature.
It models a parked host call and serializable state. Its parser accepts a limited
JavaScript-shaped subset as well as the original experimental line language:

```js
const issues = await tools.search({query: "open"});
for (const issue of issues) {
  await tools.archive({id: issue.id});
}
return issues;
```

The subset includes `const` and `let` declarations, `for...of` over arrays,
`await tools.name(...)` or `await tools["name"](...)`, object/array literals,
field access and `return`. It requires semicolons and accepts single- or
double-quoted strings. Single-quoted literals support JSON escapes and `\'`;
other JavaScript-only escape forms are rejected.
An unconditional `return` may occur inside a loop; an empty loop continues to
the following statement. Braced `if`/`else` statements support truthiness and
`===` comparisons in conditions. Strict comparisons involving arrays or
objects are rejected because this VM does not model JavaScript object identity.
Nested block declarations cannot shadow an outer binding; loop variables can.
For arrays it also accepts `filter(row => row.field === true)` with boolean,
string or null literals, and `slice(0, count)` with an unsigned integer count.
It rejects unsupported JavaScript syntax; it is not a general JavaScript runtime.
The earlier experimental language also remains available:

```text
call search {"query":"open issues"}
filter active true
take 10
return
```

The experimental one-shot runner sets Linux `RLIMIT_AS` before it reads a
bounded request and fails closed on other platforms. One ARM64 Linux QEMU
process probe is recorded in `verification/linux-arm64-qemu-2026-11-03.md`;
the runner has not been qualified in a production guest. The surrounding feature-gated supervisor has an
approval and journal path and an opt-in scoped MCP gateway, but the runner and
host snapshot store have not been qualified for production. Do not deploy.
The runner closes inherited descriptors above stderr and installs a Linux
seccomp syscall allowlist before reading a request. It fails closed if
`close_range`, `no_new_privs`, or seccomp setup fails. A disposable ARM64 Linux
guest verified selected denied syscalls and normal runner behavior; production
guest and full isolation qualification remain outstanding. See
`verification/linux-seccomp-arm64-2026-11-03.md` for the test and controls.
Fuel charges source size before parsing, and charges instructions, visited JSON
nodes, and text size before values are copied, discarded, or returned. The source charge is
one unit per started 256 bytes; it is an accounting proxy rather than measured
parser CPU time. Serialization, host calls, and OS scheduling are outside this
accounting; it is not yet a qualified production CPU limit.

The focused experiment gate is `./gate.sh`. Snapshots are versioned and checked
against a SHA-256 digest supplied by the caller.
Decisions are recorded in `DECISIONS.md`. This does not gate the Hearth branch.

The gate compares the working-tree decision log and `known-failures.json`
against `HEAD` (or the explicit `HEARTH_SCRIPT_POLICY_BASE` commit). Existing
decisions must remain byte-for-byte at the start of the log, and failure IDs
may only be removed. A baseline without either file permits bootstrapping an
empty failure list. The list tracks known failing checks, not unqualified
features: an empty list does not mean the outstanding qualification work is
complete. To derive the retained benchmark summary directly from samples, run
`python3 experiments/hearth-script/engineering_policy.py --benchmark experiments/hearth-script/verification/runner-benchmark-arm64-qemu-2026-11-03.json`
from the repository root. The repository's optional `.githooks/pre-push` runs
the gate for pushes to `main`; it requires the pushed commit to be checked out
and the working tree clean, and uses the remote main commit as the policy
baseline. On creation of a new main ref it uses the pushed commit as the
initial baseline. The hook preserves the existing eval guard and does not run
the script gate for other branches. It takes effect only when the checkout's
`core.hooksPath` is configured to `.githooks`. This is a local check, not
server-side branch protection.
The gate disables Python bytecode writes so its tests do not dirty the checkout.
Check that behavior separately with
`python3 -B -m unittest discover -s scripts/tests -p test_hearth_script_gate_clean.py`;
that test substitutes a no-op Cargo command and does not run Rust checks.

The repository fuzz target `script_protocol` exercises parser determinism,
snapshot determinism and runner-response validation. From the repository root,
run `cargo +nightly fuzz run script_protocol fuzz/seeds/script_protocol -- -max_total_time=20 -seed=384527`.
Use a disposable copy of the seed directory when preserving the checked-in seeds:
libFuzzer adds new corpus inputs to the directory passed to it.

The runner accepts one JSON request on stdin and writes one JSON response on
stdout. Its required argument is the address-space limit in bytes (32 MiB to
4 GiB). Requests carry a code-mode cell ID, which is bound into the snapshot.
A `start` request returns either a result or a call proposal and snapshot;
the supervisor must publish and authorize the proposal before any tool runs.
`resume` requires the snapshot, independently recorded digest, call ID,
and result. Responses carry a code-mode event as well as the one-shot result.
The built-in supervisor uses this protocol over SSH; its tests use a runner surrogate.
Call IDs identify individual invocations, including repeated visits to one
instruction; the next ID and loop state are saved in the snapshot.

New snapshots use version 7. The runner can resume version 6 snapshots,
including branch instructions emitted by a previous experimental build. Older
version 6 readers without branch support cannot resume those particular
snapshots. Upgrade all snapshot readers before enabling version 7 writers:
older readers cannot resume version 7 snapshots. Snapshots from earlier
experimental versions are not supported.

The `synthetic-provider` test fixture can execute this engine in the control
plane and submit its call proposals through the existing thread tool lifecycle.
It can restore a digest-verified snapshot from a local directory or an opt-in
host RPC store; the snapshot reference and tool proposal are journaled together.
The host path is tested with simulated ZFS commands and has passed an isolated
real-ZFS host RPC probe in an ARM64 QEMU guest, including recovery after an
abrupt guest/emulator stop. Physical host power-loss durability and the
production Firecracker guest remain unqualified. A nested Firecracker microVM
has run the real sandbox and syscall-denial probe; see
`verification/firecracker-sandbox-nested-arm64-2026-11-03.md`. The built-in supervisor is default-off: builds
with the `script-exec` feature may explicitly set `script_exec = true` after
provisioning the guest runner and host snapshot store. Those components still
need real deployment qualification.

A customer-style approval and snapshot resume has also run against real ZFS
and the real Linux runner through a disposable guest relay; the model, search
tool, transport and machine lifecycle remain fixtures. See
`verification/customer-flow-real-runner-zfs-arm64-2026-11-03.md` for its boundary.
An MCP approval-and-resume test additionally placed that runner inside nested
Firecracker while using real ZFS. Its local MCP server, model and transports
were fixtures; see `verification/customer-mcp-firecracker-zfs-arm64-2026-11-03.md`.
Another run used the pinned-key host SSH transport for the real-ZFS snapshot
operations; its guest runner transport remained a test relay. See
`verification/customer-mcp-firecracker-zfs-host-ssh-arm64-2026-11-03.md`.
The same flow subsequently used Hearth's certificate-authenticated guest SSH
transport as well; its test-image and networking boundaries are documented in
`verification/customer-mcp-firecracker-zfs-guest-ssh-arm64-2026-11-03.md`.

The MCP host can generate TypeScript declarations for its activated tools through
`LazyMcpHost::script_declarations`. Return types describe Hearth's MCP result
wrapper, including `content` and optional `structuredContent`. The script runner
does not execute these declarations: the supervisor includes scoped,
selected declarations in the agent's `exec` tool description. The declarations
do not authorize calls or replace runtime schema validation.
