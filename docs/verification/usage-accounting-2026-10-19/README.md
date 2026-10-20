# Checked provider usage and tool admission — A22

Status: scoped source fix and Linux/PostgreSQL component acceptance passed.
Release, commit, native enablement, physical-host and full recovery gates remain
open. Nix remains blocked on dedicated-builder access; fcnest is not a builder
fallback.

## Failure and resulting behavior

The previous built-in usage normalizer clamped each oversized counter to
`i64::MAX`, then used unchecked signed additions and subtraction. In release
mode a reported input of `i64::MAX` plus one output token became
`-9223372036854775808`; a large price product became a saturated maximum bill.
OpenAI cache classes larger than total input were accepted. Invalid operator
prices were accepted during model configuration.

`Model::usage` now returns a checked `Result`. It rejects counters and derived
cache/input/output totals outside the signed accounting range, contradictory
OpenAI cache classes, and unrepresentable priced costs. Configuration rejects
negative, nonfinite or above-1e9 token prices, matching the existing gateway
pricing envelope. Valid OpenAI/Anthropic cache semantics and pricing remain
unchanged. The legacy all-zero-price/unpriced and missing-report unknown states
are retained; no missing cost is fabricated as a verified zero bill.

The model-call boundary propagates invalid usage as an error before returning
an assistant/tool proposal to Hearth's executor. A rejected turn has one durable
error attempt with unknown token/cost columns and no committed assistant
proposal/tool call. An upstream request may still have incurred an unknown
charge: this is not proof that a rejected report was free.

The gateway's existing strict measurement checks remain. Its call to the checked
normalizer maps failure to unknown measurement, preserving conservative
reservation handling rather than treating invalid data as refund evidence.
No permissions, approval rules, identity, signing domain or production provider
availability changed. `Model::usage` is an internal Rust API whose return type
now requires callers to handle normalization failure.

## RED and GREEN evidence

- `red`: seven new behavioral tests compiled and ran; six failed at intended
  assertions and the valid-cache case passed. The log retains the negative
  wrapped total, saturated cost and accepted contradictory cache report.
- `green`: the initial seven tests passed with checked normalization.
- `tool-red`: an immutable copy of original production source received only
  the strengthened regression. A malformed cache report (`input=1, cached=2`)
  accompanied a bash command that writes a harmless marker in the disposable
  SSH fixture. The selected test failed at `malformed usage ran a bash tool
  before validation`. The marker was confined to test-owned temporary data.
- `final`: the fixed source, strengthened test and strict range refactor passed
  all nine selected suites with explicit `synthetic-provider` test features.
  No target selected zero tests; none failed or was ignored.

| Final suite | Passed |
|---|---:|
| usage_accounting | 7 |
| console_telemetry | 7 |
| gateway_accounting | 35 |
| gateway_meter | 9 |
| gateway_proxy | 15 |
| native_gateway | 2 |
| optchat_durability | 5 |
| prompt_cache | 2 |
| threads | 18 |
| Total for this candidate | 100 |

These include actual model HTTP decoding for OpenAI-compatible/Anthropic
responses, the PostgreSQL-backed thread/ledger/HTTP path, a disposable local SSH
executor, and Responses-format gateway measurement. Upstreams are scripted;
Firecracker and real native vendor adapters are not exercised. The strongest
tool proof is a pre-fix source replay, not an assertion about a mocked method.
The shared fix was never removed.

Each phase retains complete source hashes, an archive, runner, commands,
stdout/stderr, source-continuity and capacity receipts. `source-continuity.json`
identifies only models, gateway pricing and the new test as changed from the
initial RED candidate. All418 final source/build-input files matched shared
source. Cargo used locked/offline/serial Linux-aarch64 compilation on fcnest
(Ubuntu24.04, PostgreSQL16.15, Rust1.99.1) with
`profile.release.package.hearth-control.opt-level=0`: functional evidence, not
optimized release or performance qualification. The 4GiB Mac/1GiB VM watchdogs
stayed above their floors. Existing source, evidence, targets and VM disks were
preserved. Private fixture keys and files are ordinary temporary test state;
no locked-UID root/vendor fixture or real upstream credential was used.

## Checks, limits and next gates

Scoped rustfmt and diff-whitespace checks pass. Strict Clippy exited101 on the
same10 existing findings outside the edited logic; `final/lint.log` and its
receipt retain that failure. No suppression, hook weakening, commit, push,
release, installation or native enablement occurred. Commit and push hooks were
skipped because neither action was attempted.

This closes the reproduced normalized-usage arithmetic/admission gap, not all
accounting or provider behavior. Missing/partial reports retain their existing
unknown handling. Arbitrary malformed wire fields, complete provider billing
contracts, decimal-pricing accuracy, cumulative historical aggregation limits,
production native ingress, and full crash/restore acceptance are not newly
qualified. The existing actual-cost-above-reservation behavior remains intact:
known overages are recorded and later admission is blocked, not hidden by a new
capacity policy. Physical NixOS/KVM/ZFS and separately authorized dedicated Nix
builder gates remain open.
