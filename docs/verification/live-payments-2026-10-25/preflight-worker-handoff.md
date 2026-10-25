# Unpaid preflight worker result

Owned scope: `adapters/payments/qualification/preflight.ts`, `qualification/README.md`, `tests/preflight.test.ts`, and the `qualify:preflight` package script. No production helper modules were edited by this worker.

## Implementation

The fixed subprocess receives only `op: prepare`. The worker owns its stdout cap, 60-second child limit, cancellation and close/join. RPC reads have15-second limits. The preparation/RPC phase has a180-second cancellation limit after module loading and source fingerprinting. Direct `headers_env` entries are refused before any network to avoid account-billed access. Retail preparation leaves upstream access unproved. Reports contain public quote/method declarations, source/runtime identity, inert/supplied-public address labeling and explicit unqualified wallet/settlement/access status. They exclude signing params, prepared state, resolved credentials and vendor arguments.

## Executed checks

- Four focused preflight tests passed: `preflight-final-green.log` (3.91s).
- Mandatory `npm run typecheck` passed: `preflight-typescript.log`.
- Full SDK suite66/66 passed: `preflight-full-sdk-green.log` (includes the separate seven request-identity tests).
- Three deliberate guard removals in an isolated copy each failed its intended assertion: RPC network policy, direct account credential exclusion, and private prepared-data projection. Source was restored after each; all four tests then passed. Exact RED/GREEN output: `preflight-guard-red-green.log`.
- `node --check` passed for the preflight and test modules. New-file whitespace checks printed no diagnostics; raw `git --no-index` returns1 for additions, so that exit was not claimed as a passed zero-exit diff check.

## Initial failures and infrastructure

The root's initial runtime run failed because the test RPC facade attempted to parse an empty request body as JSON. It was preserved as `preflight-initial-runtime-red.log`. The fixture now returns400 for an empty-body request and force-closes owned sockets at teardown. The stalled-merchant case races request start against early helper completion, and always aborts/joins pending work in `finally`.

Cold imports from the external exFAT dependency cache caused lengthy startup. Two owned diagnostic runs were manually interrupted after about73s and162s (`preflight-diagnostic.log`, `preflight-fixture-green-attempt.log`); no pass or protocol timeout is claimed. A standalone diagnostic used a missing test-loopback option and correctly rejected the manifest (`preflight-standalone-diagnostic.log`), not a protocol failure.

With parent approval, the pinned125-package dependency set was installed using `npm ci --ignore-scripts --no-audit --no-fund` in `/private/tmp/hearth-payment-deps-01a17010`. The shared external cache was preserved, and only the private payment worktree's ignored node_modules symlink was repointed. Install output: `preflight-dependencies-install.log`. The three mutation proofs used a separate source copy `/private/tmp/hearth-preflight-mutation-nxajdm` and that SSD dependency tree.

No live vendor result, wallet prompt, signing, payment, fulfillment, VM operation, deployment or commit was performed by this worker. Root owns the separately executed live Elfa/AIsa preflight and integration verification. Worker source hashes are in `preflight-worker-source.json`.
