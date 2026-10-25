# Fleet integration and functional closure

Requested by the owner on 2026-10-25 after reviewing the previous audit. Source implementation is present; functional acceptance remains open.

1. Commit fleet-only files and hunks on the current shared base. Preserve unrelated redaction/native/OptChat edits. Run staged hooks and inspect the staged diff before committing.
2. Materialize that exact committed combined tree in an isolated build checkout. Build and test it in fcnest, including fresh/upgrade database behavior. Record commit, source/binary hashes, selected/nonzero test counts and every failure.
3. Reproduce the existing 10-second approval/idle timeout without changing assertions or timeout. Isolate single-test, parallel-suite and environmental load variables. Capture state, owned-task completion and database waits on failure. Fix a demonstrated defect with a red proof; if environmental, retain measured evidence and an operational bound.
4. Run a real API-key/self-hosted model through the built-in coordinator. Give it an outcome-level task with two independent changes and acceptance checks; do not script its decomposition or worker tool calls. Use an isolated repository/database and bounded attempts/time/spend. Review correctness of the resulting changes.
5. Use real disposable AgentBox workers and a real Firecracker canonical machine in that same run. Require durable artifacts before deletion, verification of each combined candidate, sequential publication, task completion, resource lifecycle evidence and preserved journal/model/spend records.

Provider enablement here means an isolated qualification installation, not production rollout. Existing API-key credentials may be used without printing/copying them into workers; subscription logins are forbidden. If no suitable credential exists, finish all independent work and identify the exact missing prerequisite. Preserve failed diagnostics and existing live services.

Completion requires all five gates above. Separate Docker/Firecracker tests and deterministic model fixtures do not substitute for the final composed run.
