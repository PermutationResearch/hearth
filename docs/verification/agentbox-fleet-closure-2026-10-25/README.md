# Fleet qualification checkpoint — 2026-10-25

Acceptance remains open. This checkpoint separates committed build evidence from unsuccessful live qualification.

## Committed source and combined build

The fleet boundary is `ecda44b779578b00d45d3470f6c40e3df5e34461`. Later demonstrated fixes are Responses optional arguments (`a31f8d12dabe93ea90ddfe456fe5093a545e6180`), canonical NixOS Bash lookup (`c47ec5c49c20229b0b537d95f12d6f3097c875d2`), and lightweight running-Hub version qualification (`59664c8de24c3a1ef71b1b1797f5ae7009ff987b`).

The clean committed combined workspace and matching console built successfully, including the cited wallet commit `2d3d076` and committed UI through `f34d9fb`. The final health-fix workspace build also passed. Its hearth-control SHA-256 is `2cc441893d7bf52d06cb07fb10d6a859142423f4c0bbe5c6181cd4cf94900c09`; source tree `36730012926109f47f78a00e97212a9221e05b02`. See committed-build.md and health-binary.json.

The health fix is committed on `codex/agentbox-health-pin` and fetched into the main repository. It was not overlaid onto another chat's native Heartbox replacement, which deletes the AgentBox adapter. Uncommitted PACT, native prompt and Heartbox changes are outside these immutable build claims.

The full workspace test invocation was interrupted during compilation before any tests executed. It is not a passing full test suite. Separate evidence: provider crate 46 passed; corrected home executor 5 passed; health backend 29 passed; health driver 7 passed. The first health driver invocation failed all seven during database connection startup after its SSH forward expired; the restored-forward rerun used the same compiled executable and passed. See health-pin/.

## Original idle wait

The original ten-second idle assertion was unchanged. The archived committed fleet-tools executable passed the selected test, the eight-test default-parallel suite, the eight-test serial suite, and another parallel pass. Same-binary SSD isolation also passed all eight. The original stall did not reproduce; its sole cause remains unproved. See timing-isolation.md.

Broader compiled groups retain their raw result: 222 passed, three failed, four ignored, plus explicitly recorded zero-execution groups. The three failing telemetry/routine cases passed when their identical archived executables ran with SSD PostgreSQL; version, executable placement and competing IO also changed. This supports environmental contribution without establishing one sole cause or a passing workspace command.

## Real ChatGPT and composed publication

The owner selected the existing ChatGPT bridge for this private qualification. The model ran on the control plane; provider credentials were not copied into workers. Zero configured prices do not establish actual monetary cost.

The latest real run used exact commit `59664c8de24c3a1ef71b1b1797f5ae7009ff987b`, coordinator `2e1aa643-0864-402d-a29c-9cf367423846`, fleet `f2ecb91a-e8d9-4a6c-8335-33805ee41b43`, a real Firecracker canonical guest and two overlapping real Docker provider workers. Both workers made live model/tool calls. One produced a durable collected proposal: `1ddfac771bf3e89327b0280fd066f7038c99df6c`, bundle SHA-256 `27d285604dd85d086ba8fd30a79585a3ed20ac27c85b551d40e5e7c5fc22a132`.

The run failed. Its shared 200,000-token budget was exhausted; tool execution and post-collection lifecycle operations also recorded `AgentBox read failed`. The collected attempt stopped before integration; the other worker had no successful completed run. There are zero integration/publication records. The fleet was cancelled, both environments joined, the collected worker destroyed, and the uncollected worker stopped with its files retained. Full Docker inventory verified those exact identities and no running provider containers. These facts do not qualify reasoning quality or composed publication.

Stock AgentBox 0.33 /system includes provider freshness and image fingerprint work. The committed fix uses /health.version from the same running process for release pinning, preserving fresh ownership and provider-state checks. Live inventory remains a broader UI/session probing path. A source audit found no stock thin HTTP endpoint with equivalent fresh ownership/state/absence guarantees. Cloud live-state probes can retain cached state on failure, so Docker evidence must not be generalized to cloud providers.

Earlier failed coordinators, resources, databases and diagnostic storage remain retained. A direct inspect that returned code 1 with empty stdout, without captured stderr, was inconclusive; it does not prove absence. Only a successful full inventory matching known identities supports the cleanup claims above.

The current shared tree is replacing AgentBox with native Heartbox. These AgentBox runs remain historical evidence; qualifying the replacement requires its own committed combined build and one live model → real native workers → verified serial publication run. No production rollout or cloud-provider qualification occurred.

Stable external artifacts: `/Volumes/HearthVM/abx-01a16eaa/closure-20261025/`. Private runtime histories and credentials stay outside Git. Final private exports and observed shutdown are recorded in fixture-shutdown.md; all private provider services and transports are stopped, with updated worker storage preserved by a full-hash-verified cold copy. The single collected proposal also passed the unchanged candidate acceptance locally; complete acceptance failed as expected because slug.py was missing. See collected-proposal/.
