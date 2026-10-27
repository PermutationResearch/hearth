# Hearth types and test-feedback audit — 2026-10-27

## Source and scope

Baseline: `168c9e53fddc23ed44d1d4e80a095c2aa2d0800d`, primary checkout
`/Users/cno/hearth`. The pre-existing dirty `AGENTS.md` is the instruction change
from this same chat. Implementation and tests were developed in an isolated copy
at `/private/tmp/hearth-feedback-audit`; no shared VM sync or deployment ran.

This is a focused audit of host network identities and their persistence boundary,
provider policy construction/decoding, and OptChat persistence and rendering.
Runtime lifecycle/conformance and the existing property/fuzz facilities were also
inspected for context. It is not a whole-repository or full-system qualification.

## Confirmed gaps and fixes

1. **Network slots admitted invalid states.** `Slot(pub u16)` and transparent
   deserialization accepted zero (reserved for the host) and values above 16,383
   (outside 172.30.0.0/16). The public type now has a private field, checked
   `TryFrom<u16>` construction, checked deserialization, and a read accessor.
   Its numeric JSON representation is unchanged. Every in-repository constructor
   and field access was updated. This intentionally replaces the source API
   `Slot(n)` with `Slot::try_from(n)`.
2. **Stored OptChat coordinates could panic before validation.** Restoring
   `Part { level: 64, index: 0 }` panicked on a left shift. Large indices could
   also truncate or overflow coordinate arithmetic. Restore now validates checked
   spans, multiplication and range ends before using view or cached coordinates.
   Valid preloaded caches remain supported, including caches for messages not yet
   replayed. A private helper supplies the arithmetic check without changing the
   persisted view format or the public `Part` API.
3. **Policy deserialization bypassed the validated constructor.** A private-field
   `PolicySnapshot` could still be created with an empty, overlong or control-
   containing revision through derived serde decoding. Its deserializer now
   routes through `PolicySnapshot::new`. Valid serialized policies and their
   digests remain identical; unknown fields remain rejected. Invalid nested
   policy data in a stored binding is now rejected during parsing as
   `InvalidBinding`, rather than later as `InvalidConfiguration`.

Each defect was reproduced by a failing public-seam regression test against the
original implementation before its fix. See `slot-red.log`, `restore-red.log`,
and `policy-red.log`.

## Added feedback

- Exhaustive construction, deserialization, JSON round-trip and /30 address
  checks for all 65,536 possible `u16` slot values. A compile-fail doctest checks
  that callers cannot construct the private tuple directly.
- Property tests over persisted coordinate extremes and generated operation
  sequences: append Unicode messages, delay summaries, resolve via compressor
  or fallback, tighten budgets, and save/restore. The independent oracle checks
  complete ordered history coverage, original message access, render byte counts,
  frozen prefixes, and exact restoration. Proptest shrinks a failing sequence;
  its reported input/seed is the replay artifact.
- A checked-in expect fixture shows waiting for summaries, rendered leaf lines,
  a budget-driven merge, zoom output, and byte-identical restoration. Changes
  display expected and actual multiline text, using the existing test runner.
- `fuzz/` now includes `optchat_restore` with valid, preloaded-cache, and integer-
  overflow seeds. Its oracle checks ordered tiling and stable render/restore for
  accepted inputs. The existing provider-binding/SSE/codec targets are retained.

The generated schedules exercise the real deterministic memory core. They do
not simulate an entire control plane, OS, network or guest. Existing `FakeSys`
failure-injection tests and scripted providers likewise do not establish
full-system deterministic simulation.

## Verification

The ordinary compiler was Rust 1.99.0. Both global compiler wrappers were
bypassed, and compilation ran through HSM-II's machine-wide build queue with one
compiler job, isolated build output and debug info disabled. Setting the
installed toolchain's library directory in `DYLD_LIBRARY_PATH` avoided the
initial nonfatal rust-objcopy/libLLVM warning. Exact commands and final outcomes
are recorded below with their logs.

`cargo test --locked --offline -p hearth-host -p hearth-optchat -p
hearth-provider-registry --all-features --no-fail-fast`: **201 passed, 2 failed**,
including the Slot compile-fail doctest. All new tests passed. The two failures
are unchanged Linux-specific vsock cases on macOS:

- `a_socket_path_too_long_for_an_address_is_reached_through_its_directory`
- `a_jailed_machine_with_the_longest_name_is_reached_through_its_jail_root`

Both fail at `tests/vsock.rs:26`, binding a path under `/proc/self/fd`, with
`NotFound (ENOENT)`. `/proc/self/fd` is absent on this Mac. No Linux run is claimed.
See `owning-suites.log`. The shared-tree doctor reported 0 fatal and 0 warning.

- **Passed:** all 5 focused feedback tests on the final source, with
  `PROPTEST_CASES=1024 PROPTEST_RNG_SEED=271026` (1,024 cases per property),
  `cargo test --locked --offline -p hearth-optchat --test state_properties
  --test output_expectations --test restore_boundaries`.
- **Passed:** `cargo clippy --locked --offline -p hearth-host -p hearth-optchat
  -p hearth-provider-registry --all-targets --all-features -- -D warnings`.
  The first run found two issues in the new tests (a range loop and nested if);
  both were corrected. Explicit failure persistence also removed initial
  Proptest source-discovery warnings. See `clippy-initial.log` and final logs.
- **Passed:** the exact new fuzz-target source compiled with nightly
  1.101.0 (2026-10-20), libfuzzer-sys 0.4.13 and AddressSanitizer, then ran
  **94,130 inputs in 31 seconds**, seed `271026`, maximum input length 512.
  A focused temporary manifest linked only libfuzzer-sys and the changed OptChat
  crate, avoiding compilation of unrelated HTTP fuzz dependencies. This verifies
  the target source, not all binaries in the main fuzz workspace. Its lockfile
  update adds only the local OptChat package. See `fuzz.log` and
  `fuzz-proof-Cargo.toml`.
- **Passed:** three mutation probes. Removing the restore arithmetic checks made
  the fuzzer crash on the retained overflow seed. Dropping the view append made
  the generated schedule fail and shrink to `operations = [(0, 0, false)]`.
  Changing the closing render tag failed the expect fixture with a readable
  expected/actual comparison. The exact fixed source was restored after every
  probe, then the final focused tests and Clippy above passed. See the mutation
  logs, `mutation-results.json`, and `schedule-shrunk-regression.txt`.

No Linux/full-system simulation, full workspace test, other fuzz-target run,
VM synchronization, deployment, paid model evaluation, or push ran for this
change.

## Transfer and local gates

The primary checkout matched all 21 implementation/test/seed hashes in
`source-sha256.json` after applying the tested patch. The staged diff contains
only this chat's changes, including its earlier `AGENTS.md` update.

`bash scripts/check-before-commit.sh` ran on the staged files:

| Hook | Outcome |
| --- | --- |
| Merge conflicts | Passed |
| Case conflicts | Passed |
| Added large files | Passed |
| YAML | Skipped: no applicable files |
| TOML | Passed |
| JSON | Passed |
| ShellCheck | Skipped: the shell command receipt is excluded as evidence |
| Gitleaks, staged diff | Passed |
| Rustfmt, each file | Passed |
| Guarded-table columns | Skipped: no SQL changes |
| Migration numbering | Skipped: no migration changes |
| Configuration eval verdict | Skipped: no model/prompt configuration changes |

No pre-push checks ran because this change was not pushed.

The retained tool logs are byte-for-byte output. `git diff --check` reports
trailing whitespace or blank EOF lines in those raw logs; the scoped check over
implementation, test, fixture and manifest changes passes. Logs were not rewritten
to suppress those diagnostics.
