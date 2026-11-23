# Agent chain: catch up with upstream nanocode and stop the drift

**Status:** proposal, 2026-11-21, for the owner to decide before any work. Written
from `feat/integration-candidate` at `bbd955ce`. Nothing here has been built.

Related: [where the agent chain comes from](../../crates/agent/PROVENANCE.md).

## What is copied, and from where

- `crates/agent/*` was lifted from Company OS's `hsm-agent-*` crates at
  `5da7e66c` on 2026-10-17. `PROVENANCE.md`: "nothing syncs these copies with
  Company OS".
- Twelve of those files derive from nanocodex at `81386c98` (2026-07-19), each with
  an Apache-2.0 §4 provenance header naming its upstream path.
- **nanocodex is now `nanocodexyz/nanocode`.** `gakonst/nanocodex` redirects there,
  and both report the same creation date (2026-07-15). It is the same project
  renamed, not a new one. At `e376d6d5` (2026-11-21) it is version 0.7.0, still
  `MIT OR Apache-2.0`, and 7,662 commits past Hearth's pin.

So the twelve files drift on two layers: nanocode → Company OS → Hearth.

## Drift, measured 2026-11-21

**Upstream moved every source path.** None of the twelve upstream paths named in the
headers exists at `e376d6d5`. The tree is now `crates/{core,runtime,backends,
integrations,nanocode,tui}`. Likely successors, found by file name only and not
read:

| Hearth file | Upstream at the pin | Possible successor at `e376d6d5` |
| --- | --- | --- |
| `context/src/estimate.rs` | `crates/nanocodex/src/model/compaction.rs` | `backends/codex/client/src/session/compaction_estimate.rs` |
| `context/src/manager.rs` | `crates/nanocodex/src/model/context_manager.rs` | `backends/codex/client/src/session/compaction.rs` |
| `core/src/agent.rs`, `transport/src/executor.rs` | `crates/nanocodex/src/agent.rs` | `backends/codex/src/agent/executor/` |
| `core/src/events.rs` | `crates/nanocodex-core/src/events.rs` | `backends/codex/client/src/events.rs` |
| `transport/src/attempt.rs` | `crates/nanocodex-service/src/attempt.rs` | `backends/codex/client/src/tower/attempt.rs` |
| `transport/src/retry.rs` | `crates/nanocodex-service/src/middleware/retry.rs` | `backends/codex/client/src/tower/middleware/retry.rs` |
| `tools/src/mcp_protocol.rs`, `mcp_config.rs`, `tool_search.rs` | (see each header) | `core/mcp/src/` |
| `tools/src/lib.rs`, `tools-macros/src/lib.rs` | `crates/nanocodex-tools/src/runtime.rs`, `crates/nanocodex-macros/src/lib.rs` | not found by name |

**Hearth changed ten of the twelve since the lift.** Only `estimate.rs` and
`tool_search.rs` are as lifted. The changes are a 2026-10-20 batch (stopped and
filtered replies, prompt-cache blocks, stopping on a result that needs
reconciliation; listed under "Changed here since the lift" in `PROVENANCE.md`) and
six 2026-10-29 commits: event order across concurrent sinks, compaction with no
preserved turns, validating MCP responses, transport cancellation, and two
import-only splits. The largest are `executor.rs` (+72 −19) and `attempt.rs` (+64).

**Company OS has not changed them.** On Company OS `main` at `178e5981` (2026-10-27,
the local copy of `origin/main`), none of the twelve source files changed after
`5da7e66c`.

## Why a pinned dependency is not a drop-in

- The upstream files Hearth's were ported from no longer exist in that form, and
  Hearth's crates expose Company OS's API, not upstream's.
- Ten files carry Hearth fixes that upstream may or may not have made its own way.
- **Some divergence is deliberate and must survive.** `transport/src/retry.rs` gates
  retries on `RecoveryCapability`. Upstream retries any advised failure because its
  replay has no side effects; Hearth's calls can have them. A dependency that drops
  that gate would retry calls that may already have changed something.

## Options

- **A. Re-port file by file.** Diff each Hearth file against its upstream successor,
  then decide hunk by hunk: take upstream's change, keep Hearth's, or both. Update
  the provenance header to the new upstream path and commit.
- **B. Depend on nanocode crates where nothing diverges.** Pin a version for the
  parts with no Hearth-specific change. This needs A first to know which those are.
- **C. Keep the copies and watch upstream.** Record each file's upstream successor and
  the commit last compared, plus a script that lists upstream commits touching those
  paths since then. Drift then shows up in review instead of going silent.

**Recommendation: C, then A where C's report shows an upstream fix Hearth needs.** C
is small and stops the silent part of the drift now. A is the real catch-up but is
only worth doing per file, driven by what upstream fixed. B waits until A shows a
file has no Hearth divergence; with the retry gate and ten changed files, that may
be few or none.

## Worth doing either way: deterministic simulation

The essay that prompted this argues for a core with no I/O, where storage, HTTP and
the clock are interfaces, so that tests can plug in fakes and replay. Upstream now
has `crates/core/executor/src/sim.rs` (not read). Hearth already has half of this:
`hearth-testmodel` is a scripted model server. What is missing is a fake clock and
fake storage around the turn loop.

This would feed the approval trace check
([approval-log-conformance](approval-log-conformance.md)). That check already compares
journals real runs wrote against the model. A simulation harness would let tests
produce many more of those journals, with injected crashes and lease expiries, at
little cost.

## Not in this proposal

- The essay's timings and sizes (3.1 ms to rebuild a session from its journal,
  12.1 MB WebAssembly, 21 to 29 MB native) are its own measurements from 2026-11-09,
  against a scripted model. They are not rerun here.
- A pinned-number round-trip check for the research chat is a good idea, but the
  research chat is a separate system and gets its own proposal.

## Decisions for the owner

1. Take the order C, then A? Or go straight to A, or leave the copies as they are?
2. Keep complying with Apache-2.0 §4 (headers that name the upstream path, commit and
   changes) for files re-ported from the renamed project? `PROVENANCE.md` treats that
   as a legal decision, not an engineering default.
3. Base branch: `feat/integration-candidate`?

## Done means, for C

- Each of the twelve files records its upstream successor, or "none found", and the
  upstream commit it was last compared with.
- A check-only script lists upstream commits touching those successors since that
  commit, and it was run once with its output recorded.
- `crates/agent/PROVENANCE.md` names the new upstream home.
