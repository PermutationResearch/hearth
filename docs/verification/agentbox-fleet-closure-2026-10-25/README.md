# Fleet closure qualification — 2026-10-25

Acceptance remains open.

The fleet implementation is committed at `ecda44b779578b00d45d3470f6c40e3df5e34461` on the combined shared base `51c92a6`; tree `2a35b49a95cd5debb6b17ce4b1ee78a066a981c0`. Unrelated redaction/native/OptChat edits were excluded. Staged hooks passed (YAML/eval-verdict skipped without matching files). The clean committed console build and full workspace release build passed. Dependency caches were reused; workspace source was freshly cloned. Immutable binaries: hearth-control SHA256 `f29baf5076415ccf00a1472e3404a5e674d43b13a473a4c4c5991b79e0895121`; hearth CLI `4a2892296a293c8bfcb133575b807d3c3563c06ef505fc46b1595c270a8303d5`.

The full workspace test command was interrupted during compilation, before any test ran, to preserve shared-VM capacity and yield its compiler lock. `/usr/bin/time` prints an ambiguous zero exit-status field after “Command terminated by signal 2”; the actual command returned 130. This is not a passing workspace test run. Bounded target coverage is pending.

## Original 10-second idle wait

The exact committed `fleet_tools-a8ae96a20b30e635` binary passed:

- isolated approval test: 1 passed, 7 filtered; 28.68 seconds including fixture setup;
- default parallel suite: 8 passed, no filtered tests; 34.36 seconds;
- serial suite: 8 passed; 29.41 seconds.

The original assertion and ten-second timeout were unchanged. Raw logs and IO-pressure/PostgreSQL wait samples are adjacent. Four database observation probes timed out in the single-test pass; default-parallel/serial probes did not. Full IO-pressure averages were high. The previous timeout was not reproduced and its cause remains unproven. Passing under this measured load is evidence against a reliably reproducible deadlock, not proof that no concurrency defect exists.

## Live model and composed run

The owner selected the existing ChatGPT bridge (“use chatgpt ?”), overriding the older API-only preference for this private qualification. The control-plane-only preflight returned HTTP 200 and the expected text with 18 reported tokens. This establishes live connectivity, not task decomposition or publication. No credential was copied into a worker. Configured zero prices cannot establish actual monetary cost.

The composed setup uses production committed binaries, a fresh isolated database/operator session, pinned SSH host RPC, a task-owned ZFS pool and the qualified real NixOS image. OIDC login is outside this gate. No scripted coordinator/model replies or canonical SSH override are used. The first setup stopped on an incorrect helper filename before importing; it was corrected. The subsequent real image import stalled at 725,614,592 copied bytes, unchanged across observations, and reached its 600-second setup deadline before any coordinator/worker started. Kernel evidence showed dirty-page throttling, ZFS sync waits and hung-task warnings. Diagnostics and owned import/pool metadata were preserved externally before maintenance recovery. This setup failure does not qualify the composed run.

Stable external evidence: `/Volumes/HearthVM/abx-01a16eaa/closure-20261025/`. Thirty-three superseded fleet/control build outputs were archived and all original hashes/inodes/sizes/timestamps verified before unlinking those exact guest cache entries. No unrelated source or service state was removed. Other chats’ wallet services remained running in fcnest.
