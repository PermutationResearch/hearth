# Code Mode on hearth-script

**Status:** proposed, not started. 2026-11-04.
**Decision:** the owner chose hearth-script as the first engine on 2026-11-04.
`djs-code-mode.md` is deferred.
**Bead:** `hsm-nanocodex-governed-code-mode-b5l` (Hearth side).

## Goal

Run model-written scripts in a Hearth machine, with every tool call governed by
Hearth's authority, gateway and journal, and every approval able to suspend the
run and resume it later without repeating effects.

## What exists today

The engine and its wiring are committed in a separate clone of this repository,
and have not been pushed or fetched here:

```
~/hyper-stigmergic-morphogenesisII/.codex-worktrees/hearth-script-recovery
```

The clone's origin is `/Users/cno/hearth`, so `git worktree list` does not show
it. Its branch is `codex/hearth-script-recovery`, at `ec090ce0`, one commit on top
of `96164af9`, the same commit as `slice-2/control-plane` here. No git hook is
installed in the clone, so run `scripts/check-before-commit.sh` by hand there.

The clone's `docs/plans/hearth-script-exec.md` holds the production execution
contract, operator configuration and the evidence required before enabling
`exec`. This plan orders the remaining work and does not replace it.

A backup is at
`/Volumes/LaCie/HearthBackups/codex-rescue-2026-11-03/codex-wip-20261103T120602.tar.gz`.
It predates the commit. On 2026-11-04, of its 171 source files, 165 matched
`ec090ce0` exactly; the other six differ only by the formatting slice 0 applied.

| Piece | Location in the clone |
|---|---|
| Bytecode VM, fuel, snapshots (version 7) | `experiments/hearth-script/src/lib.rs` |
| JavaScript-shaped parser | `experiments/hearth-script/src/javascript.rs` |
| One-shot runner and its protocol | `experiments/hearth-script/src/main.rs`, `protocol.rs` |
| `RLIMIT_AS`, descriptor closing, seccomp allowlist | `experiments/hearth-script/src/main.rs`, `sandbox.rs` |
| Supervisor and journal lifecycle | `crates/hearth-control/src/threads/script_exec.rs`, `script_journal.rs` |
| Scoped MCP gateway | `crates/hearth-control` behind the `script-exec` feature |
| Snapshot tables | `crates/hearth-control/migrations/0080`-`0083` |
| Unrelated history-index fix found by this work | `crates/hearth-control/migrations/0079_history_passage_linear.sql` |
| Decision log and evidence | `experiments/hearth-script/DECISIONS.md`, `verification/` |

`script-exec` is off by default, and `script_exec = true` must also be set
explicitly. The README says not to deploy it.

### Recorded on 2026-11-03, not rerun for this plan

These come from the experiment's own records. Each one states its boundary, and
the model, tools and machine lifecycle were fixtures in the customer flows.

- `gate.sh` passed on macOS ARM64. The Linux sandbox test binary selected zero
  tests there, so that run says nothing about Linux isolation.
- Mutants that allowed `socket`, `openat` or `execve`, and a runner that skipped
  its filter, were each caught in a disposable ARM64 Linux guest.
- Snapshot publication and recovery ran on real ZFS, including after the emulator
  was killed.
- An approve-and-resume flow ran in nested Firecracker with real ZFS, over
  certificate-authenticated guest SSH and pinned-key host SSH.
- Four SIGKILL recovery tests passed with the restricted `hearth_app` role.

Six tests in `tests/builtin_script.rs` are `#[ignore]` and need an isolated rig.

### Not done

- The scripted NixOS image has been evaluated but never built or booted.
- No run on a production-style Firecracker host, only nested.
- No qualified real external MCP server or real credentials.
- No physical power-loss test.
- Snapshot collection can only be invoked by hand, and the publisher fence has
  never been activated on a live database.
- Fuel is a work proxy, not a CPU limit: serialization, host calls and OS
  scheduling are outside it.

## Known limits of this choice

**The language is a small subset.** It has `const`/`let`, `for...of`, braced
`if`/`else`, `await tools.name(...)`, literals, field access, `return`, one form
of `filter` and `slice(0, count)`. It rejects everything else, including
arithmetic, functions and `map`. Models write general JavaScript, so scripts may
often be rejected. Slice 3 measures this before production work is paid for.

**Hearth owns the engine.** Parser bugs, sandbox escapes and every new language
feature are ours to find and fix.

## Where the integration happens

The integration line is `feat/integration-candidate` (draft PR hearth#13), at
`5766560a` on 2026-11-04, not `slice-2/control-plane` or this dirty tree. That
tree's untracked `0085_model_first_delta.sql` is on no git ref and still needs its
own free number; `0087` and `0088` were free on the branches checked.

Migration numbers on 2026-11-04: live is at 78. The candidate holds `0079`-`0086`
and `0089`-`0094`. Other branches claim `0095` (twice) and `0096`. The script
migrations take `0097`-`0101`.

## Slices

### Slice 0 - Preserve (done 2026-11-04, `ec090ce0`)

Committed the clone on `codex/hearth-script-recovery`, leaving out three
untracked, unignored `__pycache__` directories, which remain on disk. Formatting
was the only change: it took four `provider-http` files back to their `HEAD`
content and touched `provider-http/src/lib.rs` and
`fuzz/fuzz_targets/script_protocol.rs`.

`scripts/check-before-commit.sh` passed, with the YAML and eval-verdict hooks
skipped for having no matching files. `gate.sh` and the tests were not rerun, and
nothing was compiled.

### Slice 1 - Reconcile (merged, not compiled)

Merged as `7286860f` on `codex/hearth-script-candidate`, in the worktree
`~/hearth-wt/script-exec`, local and unpushed. It has parents `5766560a` and
`ec090ce0`. Nine files conflicted, and all resolutions keep both sides.

- `Spec.name` is now `Cow`, so the candidate's bare `Router` and `publish_port`
  literals were converted. Others may remain: the search was textual.
- `code_mode.rs` is v3 with the shared token helpers. Its `on_event` needs a
  policy, so the runner's one session test passes one.
- The history-index fix stays in this branch as `0097`; nothing has landed apart.

Checked: commit hooks and a parse of `flake.nix`. Nothing has been compiled or run.

**Remaining acceptance:** the control plane builds with and without `script-exec`;
a build without it has no hearth-script dependency; fresh and upgrade databases
pass; `nix eval .#evalChecks` passes; `gate.sh` and the script test files pass on
Linux with nonzero selected counts, through `scripts/lima-dev.sh`. Expect some
type errors, because the 64 candidate commits were never built with this work.

### Slice 2 - Result fidelity

`script_journal.rs:456` parses a committed tool output as JSON and falls back to
a string. Text that happens to be valid JSON, such as `123`, therefore comes back
as a number after a resume. Record the output's type in the journal.

**Acceptance:** a regression test goes red without the fix; a text result and a
JSON result each keep their type across a resume; parked runs written before the
change still recover or fail with a clear error.

### Slice 3 - Language fit

Have the production model write scripts for real tasks, given the current `exec`
tool description, and run them through the parser with fake tools. Record each
rejection and which construct caused it. Set the pass threshold before the run.

**Acceptance:** a retained report with raw scripts and rejection counts, and a
written decision to keep the subset, extend it, or reopen djs.

### Slice 4 - Production qualification

Build and boot the scripted NixOS image. Run the six ignored tests at one
commit, then the approve-and-resume flow on a non-nested Firecracker host against
a real external MCP server over HTTPS. Run a physical power-loss test. Set fuel,
memory, wall-time and tool-call budgets from measurements.

**Acceptance:** one evidence record per item, each naming its commit, binary
hashes and remaining fixtures.

### Slice 5 - Snapshot retention

Activate the publisher fence on a test database, add scheduled collection, and
settle how long parked and orphaned snapshots are kept.

**Acceptance:** a referenced snapshot is never removed; a lost host reply and a
collector crash each recover without removing a later publication; these are
tested on real ZFS.

### Slice 6 - Enablement

Move the crate out of `experiments/`, and enable it for one explicit team behind
a kill switch. It stays off by default. Deployment needs the owner's approval.

**Acceptance:** the kill switch is proven, including for parked runs; every case
in the failure matrix (syntax, fuel, memory, timeout, denied, uncertain, cancel,
crash at each boundary) has a test with a red proof.

## Non-goals

- djs, unless slice 3 reopens it. The license request stays unsent until then.
- General JavaScript or TypeScript execution.
- Treating the sandbox as the outer security boundary. The VM remains that.
- Sharing an engine with Company OS, whose executor runs Node `vm` separately.

## Open decisions

- Where slice 1 compiles once `fcnest` is free: natively on the Mac, or in `fcnest`
  with live stopped again.
- The slice 3 pass threshold.
- Per-person and per-thread budgets.
- Open question from the Codex thread: does the owner own
  `/Volumes/HearthMessagingQualification`, and may it hold test binaries?
