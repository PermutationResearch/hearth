# Canonical Bash portability

After the Responses fix, the real ChatGPT coordinator created two correctly scoped tasks, created the bounded fleet and queued both through approved tool calls. Both attempts failed canonical HEAD inspection before reserving any environments. The real NixOS canonical guest reported Bash at `/run/current-system/sw/bin/bash` and no `/bin/bash`; the executor hardcoded the absent path. The failed fleet `2dd6c7d5-b315-450b-943d-5bf7dac2ee0f` and coordinator `24f78c0d-80e5-4631-a893-f596fa9b7255` were settled; tasks/history remain. No provider environments were allocated in that attempt.

HomeIntegrationExecutor now resolves `bash` from the admitted canonical environment. Person admission, process-group ownership, binary input, cancellation, deadlines, artifact/verification and publication gates are unchanged. The prepared Docker worker's separate `/bin/bash` contract remains qualified and unchanged.

The public SSH regression controls the session PATH after login-shell startup, with a fixture-only forced session. Its Bash wrapper exports a marker; the real executor script observes it. The corrected test failed with the absolute-path production command and passed after restoring the fix. The full five-test home executor suite passed in default parallel mode in 9.44 seconds, including binary input and cancellation. All existing deadlines are unchanged.

The initial SetEnv-only fixture did not establish the intended environment and is not valid red/green proof; its logs are retained as `initial-*`. That HDD-backed run also failed the existing three-second cancellation check. The corrected pair used a task-private PostgreSQL16 cluster on Mac SSD, reached from Linux through a loopback-only SSH forward. Linux still compiles and runs all Rust tests; shared VM services/databases were not changed. Database version and IO placement differ from the initial environment, so this comparison alone does not prove the sole cause of the earlier failures. The physical qualification keeps its real Linux PostgreSQL18 database. Same-binary timing isolation is separate.

The qualification observer now stops on failed attempts and scopes observations/approvals to the current coordinator; it does not keep sending follow-ups to a failed run. Earlier failure journals remain private in the isolated lab.

The composed physical publication retry remains pending.
