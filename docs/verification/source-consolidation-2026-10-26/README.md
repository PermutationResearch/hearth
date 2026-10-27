# Hearth source consolidation — 2026-10-26

Completed source is consolidated at `9ebcfb57498f3d3811a735dc25650eac0168ef17`,
on top of qualified release `2ca3777`. Use `/Users/cno/hearth` on
`slice-2/control-plane` for the next task. The primary checkout was brought
forward after its latest edits were verified and preserved.

## What was recovered

- The optional AKV provider policy and matched OptChat coding harness from
  `6096307`, with inference disabled unless explicitly selected.
- Versioned agent configuration reloads from `540c703`, using an authorized
  same-model successor, immutable journal metadata, retained memory/budget,
  and inherited tool restrictions.
- The missing PACT operator runbook, positioning notes and architecture SVG.
- Finder sidecar ignores and a [source integration workflow](../../operations/source-integration.md)
  referenced from the root agent instructions.

The main checkout had 239 dirty entries and was 32 commits behind the qualified
release; its local default branch was further behind. Twenty-three worktrees
and all local branches were audited. Most dirty source was byte-identical to
current or historical committed versions. Five redundant dirty copies now have
named recovery stashes; their original heads, branches, directories, ignored
state and history stores remain intact. No branch or worktree was deleted.

## Review decisions

| Older work | Resolution |
| --- | --- |
| Approval rules, questions, readonly commands, todo states and console work | Already integrated or superseded by newer qualified implementations. |
| AgentBox health pin | Preserved historically; its backend has been retired in favor of Heartbox. |
| Older payment UI and fleet variants | Retained in recovery; current source includes later readiness/session guards and native-backend fixes. |
| Older NixOS guest recipe | Current source retains the fix that replaces the generated vsock service command rather than appending a duplicate. |
| Ad-hoc payment migration and UI probes | Retained as historical artifacts; the old probe assumes schema 57 and its UI selectors predate the current wallet interface. |
| Scratch native workbench fixtures | The qualified release keeps the corrected READ-envelope and lifecycle expectations, with completed native evidence. |
| Latest prompt lookup experiment | Preserved as a separate patch and in the primary recovery stash; it requires an eval against the consolidated source before promotion. |

The prompt-only patch is recorded in [summary.json](summary.json). Recover
individual files or that patch when resuming an experiment: complete recovery
stashes also contain older source versions. Verified source archives and a
bundle of every original Git ref are retained outside the worktrees under the
consolidation recovery directories on HearthVM and LaCie.

The LaCie checkout also had an unused zero-byte index lock dating from
2026-10-25 and thousands of apparent executable-bit changes on its filesystem.
The stale lock was retained, unsupported mode handling was changed only for
that worktree, and Finder sidecars were retained and ignored. File-mode checks
remain enabled for the primary checkout. Hook and path-protection settings
were not weakened.

## Executed verification

| Check | Result |
| --- | --- |
| Linux configuration reload, real PostgreSQL and served API | 6 passed |
| Linux skills | 8 passed |
| Linux native fleet transport/authority regressions | 5 passed |
| Linux model successors and memory/budget transfer | 6 passed |
| Configuration digest record | 1 passed |
| Provider unit tests plus AKV adapter | 23 passed |
| Current OptChat integration suites | 21 passed |
| Matched-task AKV harness contract tests | 9 passed |
| Primary factory Guardian, artifacts and stdio MCP | 8 passed, zero skips |
| Primary factory syntax and console TypeScript | Passed |
| Recovered SVG XML | Passed |

That is 87 executed nonempty tests. All 665 Rust, Cargo and migration inputs in
the isolated Linux source snapshot match the committed source exactly. The
console and factory source trees are unchanged from `2ca3777`; their primary
checkout checks passed after dependency setup. Rust review covered the policy,
transport opt-in, reload admission/journal, tool filtering, and successor/child
inheritance at `9ebcfb5`, with no uncommitted Rust source included.

Implementation hooks passed: merge conflicts, case conflicts, file size, TOML,
JSON, ShellCheck, staged gitleaks and per-file rustfmt. YAML, guarded-table,
migration-number and configuration-eval hooks skipped for no matching files.
The configuration-digest test itself passed. Final documentation checks and
the pre-push guard run as part of the final record/push.

## Retained failed or interrupted preparation

The first local compiler wrapper failed before compilation (`sccache: Operation
not permitted`); direct stable Rust passed. The initial Linux compile was
interrupted for storage, and a subsequent linker failed with `No space left on
device` before any test ran. Inactive test executables and compiler libraries
were archived off the builder and their complete file hashes verified before
cache copies were removed; the final Linux runs passed. The rejected test target
`successors` was corrected to the actual `thread_successors` target.

An offline npm install reported `ENOTCACHED` for Playwright Core 1.63.0. The
already-qualified local Playwright 1.63.0 dependencies were copied instead;
syntax and all eight selected factory checks then passed without downloading a
browser. A generated-cache checksum/copy was canceled under I/O pressure;
that is not a checksum pass. Source-recovery archives were independently
verified. The old LaCie stash initially failed on the stale Git lock; its final
recovery stash succeeded after the local Git repair.

## Scope boundaries

Full workspace Rust tests, broad Clippy, the full console suite/build and the
complete native guest journeys were not rerun for this consolidation. Earlier
native qualification is in the [workbench release record](../hearth-workbench-release-2026-10-26/README.md).
No actual AKV model/GPU comparison ran; the owner has no GPU host and the harness
checks are mechanical contract evidence.

The existing live installation was not changed in this source consolidation.
Its running Control SHA remains
`27f74f78164285016b37b9b6541aa23ba17d5753176b7140c76be5f7b187b2bb`;
health, readiness and Dex discovery passed at the existing address. The newly
consolidated AKV/reload code has not been redeployed. No fresh authenticated
live-browser acceptance was performed.
