# Fleet integration and functional closure

Requested by the owner on 2026-10-25 after reviewing the previous audit. Source implementation is present; functional acceptance remains open. The filename is retained for history; native Heartbox supersedes AgentBox under the owner’s subsequent replacement decision. Current evidence and the resource-safe continuation gate are in [the 2026-10-27 review](../verification/fleet-closure-review-2026-10-27/README.md).

1. Commit fleet-only files and hunks on the current shared base. Preserve unrelated redaction/native/OptChat edits. Run staged hooks and inspect the staged diff before committing.
2. Materialize that exact committed combined tree in an isolated build checkout. Build and test it in fcnest, including fresh/upgrade database behavior. Record commit, source/binary hashes, selected/nonzero test counts and every failure.
3. Reproduce the existing 10-second approval/idle timeout without changing assertions or timeout. Isolate single-test, parallel-suite and environmental load variables. Capture state, owned-task completion and database waits on failure. Fix a demonstrated defect with a red proof; if environmental, retain measured evidence and an operational bound.
4. Run a real model through the built-in coordinator. For this private qualification the owner selected the existing ChatGPT bridge (reply: “use chatgpt ?”). This is a run-specific exception to the older API-only preference, not API-key-provider qualification or production policy enablement. Give it an outcome-level task with two independent changes and acceptance checks; do not script its decomposition or worker tool calls. Use an isolated repository/database and bounded attempts/time/spend. Review correctness of the resulting changes.
5. Use real disposable native Heartbox workers and a real Firecracker canonical machine in that same run. Require durable artifacts before deletion, verification of each combined candidate, sequential publication, task completion, resource lifecycle evidence and preserved journal/model/spend records.

Provider enablement here means an isolated qualification installation, not production rollout. The owner-selected ChatGPT bridge stays on the control plane; no provider or bridge credential is copied into workers. Preserve failed diagnostics and existing live services. The existing bridge passed a bounded live preflight on 2026-10-25 (HTTP 200, expected response, 18 reported tokens).

Completion requires all five gates above. Separate Docker/Firecracker tests and deterministic model fixtures do not substitute for the final composed run.

Checkpoint: fleet source is committed as `ecda44b779578b00d45d3470f6c40e3df5e34461`, tree `2a35b49a95cd5debb6b17ce4b1ee78a066a981c0`, on combined shared base `51c92a6`. Isolated committed console and full workspace release builds passed. Full workspace tests remain pending; compilation was paused at a measured 190 MiB guest reserve for reversible build-cache archival. Unrelated working edits and shared services are preserved.

## 2026-10-27 checkpoint

The source boundary and original-timeout isolation were recorded in commit `1d26f43`; the native replacement is now integrated. Recovered native activation receipts establish one live-model worker publication and deletion. They do not establish live coordinator decomposition or two concurrent live-model workers publishing in one run. The original two-worker native test is explicitly deterministic. Keep the final composed gate open, and wait for an explicit recovery resource window before VM/model work. No current-source full workspace test pass or current runtime readiness is inferred from historical records.
