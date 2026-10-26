# Builtin approved-MCP consumer bridge

Scope and baseline: `/Users/cno/hearth-wt/heartbox-standalone`, HEAD `7f09f66adc33a2d8185bdd7de3b543009918a85a`, including this slice's unstaged changes over the parent's staged implementation. The worker changed only the 15 files in bridge-source-sha256.json; prior staged work was preserved. No staging or commits.

## Reviewable contract

`integration_run` is Outside, changes=true, machine=true, ReplayNever. It needs a person in ask and auto modes. `[tools].integration_factory: Option<String>` defaults None. The operator owns this trusted guest command, like debug_adapter. The agent supplies only an absolute artifact path (≤4096 UTF-8 bytes, no controls) and flat string input (≤12 valid lowercase identifier fields, ≤1024 chars/value, ≤16 KiB serialized JSON). Both are shell-quoted data. Dispatch uses the existing person-bound MachineCommand and group_script boundary with a 60-second cap. No Control-local exec/browser is introduced. Interrupted/nonzero/truncated/invalid/lost remote replies preserve dispatch uncertainty and require reconciliation, with no retry.

The dedicated CLI `call` verifies approved sources/receipt and input, launches only this package's owned `serve` subprocess, initializes MCP, lists/verifies its sole approved tool with exact schemas, calls it, validates returned output, closes its pipe and joins it. The configured command cannot be selected by the model; there is no registry/general MCP framework or model runtime. Call has a 45-second deadline. Cancellation/deadline sends MCP cancellation, closes the owned pipe and joins the server, with bounded TERM/KILL fallback. The existing remote group runner remains responsible for group cleanup. `call` never reads its ordinary stdin: closed stdin is normal because all input comes from flags.

Guest prerequisites are explicit operator work: Node, this package/dependencies, an installed browser, artifact version and local approval receipt. No installation, live guest execution, remote site, model API, deployment or publication was performed. Interactive minting remains through an external configured MCP client; this builtin calls approved generated integrations only.

## Source

- New `crates/hearth-control/src/tools/integration.rs`: bounded validation, declaration and person-bound remote call.
- `tools.rs`: module, optional ToolSetup field/default, declaration and dispatch.
- New `tests/integration_tools.rs`: eight public tests through the existing MachineCommand seam; no DB needed.
- `config.rs`: documentation example only. `tests/thread_tools.rs` and `tests/common/agent.rs`: exactly one `..ToolSetup::default()` compatibility addition each, authorized by parent.
- New `tools/hearth-integrations/src/call.mjs`: dedicated fixed server process/client lifecycle. CLI/index declarations, package syntax script and actual fixture tests updated.
- Package README, external client examples and factory operations docs describe the true operator boundary and separate interactive minting.

Rust self-review applied `/Users/cno/.codex/skills/rust-best-practices/SKILL.md` and its Hearth reference over the changed Rust scope: ownership, fallible outcomes, cancellation, no locks across await, identity delegation and quoting, approval/replay classification. No additional actionable finding remained from worker self-review. Independent parent review is still required.

## Executed verification

Fail first:

- `bridge-rust-red.log`: 2 tests failed on missing builtin and missing unconfigured-factory diagnostic before implementation.
- `bridge-node-red.txt`: actual CLI call command missing; expected approval failure instead got unknown-command INTERNAL.

Current green:

- `python3 /private/tmp/heartbox-standalone-design/run-private-cargo.py --log /private/tmp/hearth-workbench-design/integrations/bridge-rust-green.log --timeout-secs 300 test -p hearth-control --test integration_tools --offline --locked -j1 -- --test-threads=1`: **8 passed, 0 failed**, 40.79s compile. Public tests cover classification/approval/replay, disabled/default config, malformed/oversized no dispatch, quoted data/person-bound transport, pre-dispatch cancellation, uncertain interrupted/invalid/nonzero replies and lost reply with no retry. No DB used.
- Actual candidate `HEARTH_BROWSER_EXECUTABLE='/Applications/Google Chrome.app/Contents/MacOS/Google Chrome' npm test`: **17 passed, 0 failed, 0 skipped**, 27.23s; bridge-node-full-green.txt. Includes all prior mint/approval/network/empty-state tests plus actual `call` roundtrip with stdin=/dev/null on multiple inputs, unapproved/tampered refusals, cancellation and deadline.
- Cancellation evidence from full suite: the real owned `serve` PID 99141 was observed under the call process, then ESRCH after caller exit; fixture's in-flight browser request had closed before exit. This proves the path uses an actual served MCP child and joins it, rather than substituting the direct runtime. Deadline likewise closes the fixture request before rejection completes. Focused proof: bridge-node-cleanup-green.txt (2 passed).
- Candidate `npm run check`: passed, bridge-candidate-syntax-green.txt.
- Check-only rustfmt over the six scoped Rust files: passed, bridge-rustfmt-green.txt.
- Scoped git diff --check: passed.

The worker did not run additional broad Rust Clippy/build/backend suites after these focused checks. Parent owns its combined backend checks, final Clippy/build, final receipt/hash regeneration, staging and hooks. The private Cargo runner enforced the 1 GiB reserve; free disk remained about 1.3 GiB. No dependency changes/install/downloads. This source is stable for compliance → quality review.

## Compliance/quality follow-up

The quoted-data test now executes the actual received shell script at the mocked external MachineCommand seam. A private test-only `setsid` shim only drops `-w` and execs its argv; it supplies no process-group isolation. A recorder factory reports its observed argv as JSON. Assertions compare the decoded absolute artifact path and decoded input value (including apostrophe, literal `$()` and embedded NUL JSON), not generated command strings or production quote/group_script helpers. The test still observes one call, the person binding, absent stdin and the bounded timeout. This is shell parsing evidence, not live guest/process-group evidence.

`bridge-rust-argv-green.log`: current focused integration_tools **8/8 passed**, 16.19s compile and 0.19s test execution. This replaces the earlier mirrored assertion; the production adapter and Node source did not change. The current full Node suite remains **17/17 passed**. README now names Codex/Claude Code/Cursor for interactive external minting and all bridge docs explicitly locate `[tools].integration_factory` in the operator's Hearth Control `control.toml`; that configured command executes on the guest. Source hashes refreshed after these test/docs corrections.
