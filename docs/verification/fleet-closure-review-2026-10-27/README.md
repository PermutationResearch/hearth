# Fleet closure review — 2026-10-27

Reviewed integrated source `e9768a8ba5c51fd5269d3fb262286a107c32dfc2` in `/Users/cno/hearth`. No uncommitted Rust changes were included. This pass used Hearth's Rust review guidance and source-integration procedure. It made no VM, network/model, storage-heavy or deployment calls; its host capacity query read only filesystem metadata.

## What the evidence establishes

| Original concern | Current evidence | Remaining limit |
| --- | --- | --- |
| Interleaved uncommitted fleet changes | Fleet boundary `ecda44b`, subsequent fixes and native prerequisite commit `d5d6a58` are ancestors of the integrated source. The qualified workbench merge `948365d` is also an ancestor. | Earlier combined builds and focused tests are historical. No fresh build or full workspace test was run for current HEAD in this review. |
| Live reasoning | Recovered native activation records three successful live worker calls and one verified marker-file publication. The earlier AgentBox attempt produced one reviewed sizes.py proposal but no publication. | Live coordinator decomposition and substantive two-worker combined output remain unqualified. |
| Original ten-second idle flake | Deadline remains ten seconds in current fleet_tools.rs. This chat's archived exact-binary isolated, serial and parallel runs passed unchanged. | Original cause is unproved. The separate supervisor row-lock/driver-polling regression must not be presented as its diagnosis. |
| Physical composition | Recovered native receipts establish one live-model Heartbox worker publishing through a real native lifecycle, then exact deletion with surviving artifacts. The native two-worker test explicitly uses deterministic ModelServer replies and creates tasks in test code. | A single run with live coordinator decomposition, two overlapping native workers and both serial publications remains open. Separate passing workbench journeys are not that gate. |

The three recovered JSON receipts are exact bytes from the native chat's preserved recovery stash; ID/state/head/receipt consistency checks passed. Their file hashes, the original report hash, source hashes and ancestry checks are in [review.json](review.json). This validates historical records against each other; it does not re-observe the provider, model, database or runtime today.

## Resource coordination and next runnable gate

At first inspection, the workspace recovery chat “Review tryboxi for heart.sh ideas” (`01a1744e-96c2-7ad1-96ec-ef5ea74df358`) was retrying startup. Its later completed turn reports the workspace running, an unprivileged guest command and file round trip passing, and live skill drafting passing. That is a newer report than the committed stopped/quarantined checkpoint; this chat did not independently probe the runtime. Cold restart and storage performance remain unqualified.

A read-only host filesystem-capacity query reports HearthVM available space of 1,944,784 KiB (about 1.85 GiB) and Mac available space of 8,922,008 KiB. The Mantis evaluation chat (`01a17afb-c0ce-7941-9285-8ac63e07f314`) is performing a bounded shared-drive probe. Workspace availability has improved, but this does not reserve capacity or an I/O window for a second physical workload. This review does not consume either VM, use the pilot's provider grant, infer a fleet resource release, or write to HearthVM.

After the recovery owner explicitly releases a resource window and actual host/storage capacity is sufficient, qualify **native Heartbox**, not retired AgentBox. Preserve all prior AgentBox history. Use the existing native worker image and person-bound host transport in a dedicated disposable realm/repository; keep production teams, workspaces and the evaluation pilot untouched. Freeze a committed combined source with matching binaries and the current model route before running it.

Give the built-in coordinator only an outcome-level task requiring slug.py and sizes.py plus the unchanged acceptance.py contract from this chat's retained seed. The coordinator must create and scope its own two tasks. Do not pre-create task decomposition or script worker tool calls. Keep the original private qualification ceiling: a shared budget of 200,000 reported tokens, two workers, one attempt per item, 900-second attempts and a finite total run. Confirm current budget accounting and model-route readiness before generating; no cloud spending or paid-route fallback is authorized by this review.

Observe both exact native worker identities executing concurrently. Require durable proposal receipts before deletion, independent combined-candidate verification for each publication, a two-link expected-head/candidate-head chain, clean canonical HEAD and complete acceptance. Review the actual source changes. Record coordinator/worker journals, tool calls, model usage, failures, joined execution and positive host resource-presence observations. Preserve stopped disks for uncollected work and uncertainty; never replay old failed creation intents or erase reservations.

Use a finite external observer of actual fleet state. If an operator continuation message is needed, record it explicitly and send only a bounded completion update; do not recreate the earlier periodic-polling/compaction budget failure or describe an operator nudge as autonomous coordinator resumption. Report success only if this one composed run passes, with the source/runtime/route identity and all conditions recorded.

## Executed checks

Local-only checks: exact recovery receipt hashes; three-record ID/state/head/receipt consistency; five Git ancestry checks; six source-file byte/hash comparisons; explicit deterministic-model and original-deadline inspection. JSON parsing and changed Markdown links are checked before commit. No Rust build/test, model request, VM access, physical smoke, current workspace check, push or deployment was performed. Historical passes remain labeled historical.
