# Standalone Heartbox state-store verification

Candidate: `/Users/cno/hearth-wt/heartbox-standalone`, native input checkpoint `d5d6a58`. Work was isolated from the shared checkout/live services. Native effects remain caller-owned; this subtask tested PostgreSQL state and authorization, not real VM execution.

Final evidence: **14 tests passed under `HEARTH_TEST_DATABASE_ROLE=hearth_app`**, comprising 12 store behavior tests and two fresh/upgrade migration tests (`restricted-role-final.log`). The NOLOGIN role was created only on the private test cluster. Existing `apply_runtime_grants` provided table/sequence access; immutable triggers remained active. No production role/grant change occurred.

Command: direct stable rustc, empty inherited rustc wrappers, `CARGO_TARGET_DIR=/private/tmp/hearth-heartbox-target CARGO_INCREMENTAL=0 CARGO_PROFILE_DEV_DEBUG=0`, `cargo test --offline -j 1 -p hearth-control --test heartbox_store --test heartbox_sessions_migration`, with the private test URL and role in environment.

Earlier owner-role suite: 11 store + two migration cases passed (`tests-second.log`). Two deliberate guard removals each produced one expected failing test, then original bytes were restored and all 13 passed (`guard-proof.json`, `historical-owner-red.log`, `sql-owner-identity-red.log`, `restored-green.log`). A separately discovered timeout/config idempotency regression failed before its fix (`timeout-config-red.log`) and passed in the final 14-case restricted-role suite. The final timestamp/timeout changes occurred after those two owner guard proofs; their predicates and migration bytes were unchanged. `prove-guards.py` can replay them against a later snapshot using the same private setup.

Recovered failures retained: root HTTP destroy future was not Send in `initial-tests.log` and was fixed by the root worker; a missing Session timestamp mapping was caught in `restricted-role-green.log` and fixed before `restricted-role-final.log`. Neither failed invocation ran the suites to completion.

Passed: scoped final rustfmt check and whitespace diff check. Migration-number/guarded-column checks passed; migration 61 bytes remained unchanged thereafter. All registered migration SQL also applied successfully to one disposable private database (`schema-check.log`); the exact database was dropped after that check. There are 60 registered files through version 61 because version 48 is absent.

Not run in this subtask: native VM execution, HTTP/CLI/MCP journeys, production deployment, full workspace tests, Clippy, commit hooks, commit or push. The main worker owns those applicable integration gates.

`final-source-sha256.json` identifies final state-store/types/schema/test inputs. Store code remains under 1000 lines. `Settings.max_sessions` bounds active sessions per initiating person; existing host/team placement continues to bound actual resource capacity. Session/command millisecond timestamps come from database wall-clock fields and are timing observations, not measured native boot phase metrics.
