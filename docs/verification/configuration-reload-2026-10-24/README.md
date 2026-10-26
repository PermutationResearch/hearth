# Agent configuration reload — 2026-10-24

**Result:** local, uncommitted built-in-agent reload candidate verified in the
private `~/hearth-reload-01a16f52` directory of the `fcnest` Linux build VM.
Base commit: `a2a2b4c8904de432a824abcfe2892c66aaa7eae7`.
The original `~/hearth` checkout and the shared VM source were preserved.
Nothing was pushed or deployed. No live Hearth instance was used.

[Behavior and protocol boundary](../../plans/agent-configuration-reload.md).

## Executed checks

| Check | Result |
| --- | --- |
| Stable baseline, then restored source | Each run: 75 passed, 0 failed, 0 ignored across six non-empty targets |
| `configuration_reload` | 6 passed: notes/private metadata/history, tool refusal and inheritance, starter/admission guards, empty selection, new runner, child inheritance |
| `skills` | 8 passed, including reloading two evaluated/published versions and retaining the predecessor's body |
| `thread_successors` | 6 passed, including budget sharing and checked memory handover |
| `notes` | 9 passed |
| `ahp` | 7 passed over real local WebSockets, including reconnect and authorization |
| `thread_tools` | 39 passed |
| Strict Clippy | Passed: control library and the two changed test targets, `-D warnings` |
| Source hashes after restoration | 717 inputs matched; no extra Rust source |
| Scoped hooks | Merge/case/large-file, JSON, ShellCheck, rustfmt passed. Staged-diff gitleaks ran on an empty index; a separate whole-change path-preserving directory scan passed with no leaks. YAML/TOML, migration/ledger and eval-artifact hooks skipped as inapplicable. |
| Shared-checkout guards in the originating Company OS workspace | Red-squigglies passed (907 source files, 12 strict tsconfigs); shared-tree doctor: 0 fatal, 0 warning. These are workspace hygiene, not Hearth runtime qualification. |

Counts in the baseline and restored run overlap. Exact Cargo arguments, exit codes,
elapsed time and per-job minimum VM free space are in [receipt.json](receipt.json).
Rust tests use locked/offline dependencies, one build job, one test thread and
`profile.release.package.hearth-control.opt-level=0`. Clippy used the same profile.
The VM guard stops owned build groups below 600 MiB free.

## Retained green–red–green proofs

Five retained `tests/mutations/configuration-*` patches were applied one at a time
only to the private VM source, and every selected test ran once and failed at the
intended assertion. Compilation failure and zero tests cannot count as catches.
The exact source bytes were restored after each defect; final source hashes match.

| Defect | Result |
| --- | --- |
| Child threads discard the parent's tool selection | Caught |
| Runner ignores the pinned tool selection | Caught |
| Reload uses view authorization instead of starter authorization | Caught with another machine editor |
| New thread omits accepted notes | Caught |
| New thread omits the published skill index | Caught |

Raw red logs, the restored test log and Clippy output are alongside this receipt.
The private coordinator ran the Cargo arguments from the retained checks directly;
it did not run the Mac mutation wrapper, which requires committed, clean source.

## Earlier failures and limits

Attempt 1 failed to compile because the explicit teammate `Origin` initializer
needed the new defaults; fixed. Attempt 2 used `read` instead of the registered
`read_file` in a test; fixed. Attempt 3 reused the same scripted skill call ID in a
second turn, so it observed only one tool result; corrected to a distinct call ID.
The stable baseline and restored run passed after those corrections.

Not run: a full workspace suite, console build/tests, a new ACP/vendor qualification,
physical Firecracker/host smoke, optimized control qualification, or live provider
execution. Native provider reload and binary/supervisor replacement are outside
this endpoint. Existing AHP ingress is reused; no new client authorization path was
introduced. The work remains local and reviewable in `~/hearth-wt/integrate`.

The final concatenated-stdin scan initially flagged 13 SHA-256 source-manifest
values because stdin discards file paths and therefore cannot apply the existing
path-scoped manifest allowlist. The evidence directory and a path-preserving mirror
of every changed file passed with the unchanged repository configuration. No
credential or hook configuration was changed. The diagnostic and successful scan
are retained; the checked manifest values match the independently computed hashes.
