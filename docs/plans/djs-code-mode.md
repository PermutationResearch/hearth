# Code Mode on djs

**Status:** deferred, not started. 2026-11-04. The owner chose hearth-script as
the first engine; see `hearth-script-code-mode.md`. Its language-fit slice decides
whether djs is reopened.
**Correction:** "What exists today" below is wrong that Hearth has no runtime or
consumer. It was written without knowing about the uncommitted hearth-script
clone. The djs findings stand.
**Bead:** `hsm-nanocodex-governed-code-mode-b5l` (Hearth side).
**Upstream:** [earendil-works/djs](https://github.com/earendil-works/djs).

## Goal

Run model-written Code Mode scripts in a resumable, deterministic wasm sandbox
inside a Hearth machine, with every tool call governed by Hearth's authority,
gateway and journal, and every approval able to suspend the run and resume it
later without repeating effects.

## What exists today

- `crates/agent/tools/src/code_mode.rs` (v3): a sans-I/O protocol core
  (`execute`/`tool_result`, the `// @exec:` pragma, cell sessions, a structural
  `ToolPolicy` gate). It has no runtime and no consumer.
- No djs dependency, no `services/` directory, and no djs slice plan.
- Hearth already has: `ToolPolicy`/`ToolPolicyDecision`, approvals, the
  ledger/audit chain, the egress proxy, budgets, and Firecracker/ZFS machines.

## Hard blockers (do not vendor yet)

1. **License.** The repository has no `LICENSE` file (`/LICENSE` is HTTP 404)
   and GitHub reports no license. Default copyright applies. Hearth needs a
   written grant compatible with `LicenseRef-MIT-OpenAI-Anthropic-Rider` and the
   auditable-source policy before any copy, build artifact or pinned dependency
   lands.
2. **Pre-release.** The repository was created 2026-11-01 and is unreleased; its
   own dump documentation says the runtime may still change incompatibly. Pin a
   commit and treat the dump runtime as unstable.
3. **Host choice.** djs ships `djs_wasm.wasm` plus a TypeScript host
   (`@djs/host`). A Rust host would reimplement the wire format and heap reader.
   The cheap path is a Node sidecar; Hearth already ships Node for ACP.
4. **Where it runs.** Inside the Firecracker guest (outer isolation is the VM),
   or on the host as a service. Decide before slice 1.

## Pinned candidate (after the license)

- Commit `bbedaf6595977278849d51c86a5110b4d9728baf` (main, 2026-11-04).
- Build: `scripts/build-wasm.sh` -> `djs_wasm.wasm`; `--dump` ->
  `djs-dump.wasm`. Requirements: Rust edition 2024 with
  `wasm32-unknown-unknown`, Node >= 22.6.
- Record SHA-256 of both modules, the Node/Rust versions, and the upstream
  `scripts/gate.sh` result. No network at build time after the pin.

### Qualification build (measured, 2026-11-04)

Built in `fcnest` (Linux), not on the Mac: the Mac rustup toolchain is broken
(`libLLVM.dylib` missing), so `scripts/build-wasm.sh` fails there. In `fcnest`,
rustc 1.99.1 with `wasm32-unknown-unknown` added:

| Artifact | Bytes | SHA-256 |
|---|---:|---|
| `djs_wasm.wasm` | 1,033,002 | `718f56a7e481dd8e59da3b70cbdf0c1f1638e4c263c079a698c1c6dc04a1b9ff` |
| `djs-dump.wasm` | 1,664,643 | `767b2de093dd1cbfeae22475ef8c4ac6ad8a848d89ac3615c9fd14d4989bf5b3` |

A native `cargo run -p djs-cli -- run` on `print(1 + 1)` printed `2`.
`scripts/gate.sh` was not run: it needs test262 and dquickts' `qjs`. These are
evaluation builds in `~/djs-qual` in `fcnest`; nothing from djs is in the
Hearth tree.

## Corrections to the earlier snapshot proposal

- **Persistence is a continuation dump, not a heap image.** A dump is a plain
  JavaScript Script (`"djs-dump";`) that recreates the waiting session as
  continuations. Heap images are in-process transport only. Dumps need
  `frozenBuiltins: true` and the separate `djs-dump.wasm`; store them
  zstd-compressed (level 3).
- **Limits are explicit.** `memoryLimit` defaults to 4 GiB and `maxFuel` to
  unlimited. Set both. On wasm32 the address space needs about 3x the heap cap,
  so a safe cap is near 1 GiB in a 4 GiB memory.
- **Determinism is opt-in.** Use `deterministic: { startedAt, seed }`, a fixed
  `now`, UTC, and strong weak refs. Async results are macrotasks, so output must
  not depend on `fuelSlice`.
- **Approvals use host-driven runs.** `begin`/`run.calls`/`settle`/`advance`/
  `run.dump`/`loadRun` let Hearth decide each call. Do not use async host
  functions that execute immediately.
- **Replay is journaled.** `begin(..., { journal })` records settles;
  `replay(journal)` detects divergence (`diverged`). A replay must never
  re-execute an effect.

## Slices

### Slice 0 - Qualify, pin, license

Blocked on the license grant. Then: pin the commit, vendor or build both wasm
modules reproducibly, record hashes and toolchain versions, run the upstream
gate, and add the provenance entry.

**Acceptance:** written license/permission on file; pinned commit and build
recipe; both modules reproduce byte-for-byte; hashes and versions recorded;
upstream gate passes. No Hearth runtime code yet.

### Slice 1 - Bounded script in the machine

Start a `Sandbox` with explicit `memoryLimit`, `maxFuel`, `fuelSlice`,
`deterministic` and `frozenBuiltins`, and run a script with no host functions.

**Acceptance:** a clean script returns a value; memory, fuel and wall-time caps
each fail closed; syntax and `threw` are reported distinctly; the process exits
and leaves no sandbox.

### Slice 2 - Governed tool calls

Drive the run with `begin`; for each entry in `run.calls`, call
`ToolPolicy::decide` before executing. `allow` executes through the existing
gateway/egress and journals the result; `deny` settles a not-started error and
never executes; `prompt` is slice 3.

**Acceptance:** no tool executes without a policy decision; a denied call never
runs; decision evidence, arguments and result are journaled; the egress proxy
sees the call; token and tool-call budgets apply.

### Slice 3 - Approval continuations

On `prompt`, do not settle. At the next idle point take `run.dump(states)`,
persist it zstd-compressed, and bind it to the thread, person, authority,
approval id, engine build hash and code hash. On approval `loadRun` and
`settle`; on deny or expiry settle a denial. Refuse a dump whose engine or code
hash differs.

**Acceptance:** approve, deny, expire and timeout are each tested; a dump
round-trip preserves open calls and ids; no tool runs twice; a mismatched engine
is refused with a clear error.

### Slice 4 - Deterministic replay

Record the journal with `begin(..., { journal })`; replay it later and treat a
mismatch as `diverged`.

**Acceptance:** the same journal yields the same result; a changed input
diverges; replay calls no tool (the journal supplies the results); the journal is
stored with the run.

### Slice 5 - Limits, failure matrix, enablement

Cover `syntax`, `threw`, `fuel`, `memory`, `trap`, `misuse`, unhandled
rejections, dispose, concurrent runs, host-error mapping and the output cap.
Generate the slice's status/ratchet artifact and add a kill switch behind a
feature flag.

**Acceptance:** every case has a test and a red proof; the status artifact is
generated from the run; the kill switch is proven; the feature stays off by
default.

## Mapping to existing Hearth pieces

| Hearth piece | Use |
|---|---|
| `code_mode.rs` v3 | Decide whether it remains the wire to the executor or is retired in favour of djs's `begin`/`settle` API. Do not keep both loops. |
| `ToolPolicy` / `ToolPolicyDecision` | Per-call allow/deny/prompt, with evidence. |
| approvals + ledger | The approval id and the journal bind the dump; every settle is recorded. |
| egress proxy / gateway | Tool execution still goes through it; djs does not open sockets. |
| budgets | Fuel, memory, wall time and tool-call count are Hearth limits, not djs defaults. |
| machines / ZFS | Dumps and journals can live on the machine's volume; they are ordinary compressed files. |

## Non-goals

- No raw `node` host (the upstream `NodeHost` posture is still forbidden).
- No imports/modules, `eval`, Intl or Temporal; djs does not provide them.
- djs is not the outer security boundary; the VM/microVM remains it.
- Not porting the rest of nanocodex Code Mode.

## Open decisions

- License grant (blocking).
- Node sidecar vs Rust wasm host (recommend sidecar).
- Run inside the guest vs on the host.
- Pin/update policy for a pre-release engine.
- Whether `code_mode.rs` v3 survives, and how it maps to djs's host-driven API
  (including the existing v3/v2 `tool_result` schema mismatch).
- The approval-binding fields and the dump-expiry policy.
- Per-person and per-thread fuel, memory, wall-time and tool-call budgets.
