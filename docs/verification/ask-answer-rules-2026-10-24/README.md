# Waiting question deny-rule recheck — 2026-10-24

Follow-up to the known gap in [the integration receipt](../integrate-2026-10-24/README.md). Baseline: `36393c848350f4afd7d70c8b49e93e788a0b5f65`. This follow-up was initially verified uncommitted, then committed as `453d3d3` and included in the [combined Linux candidate](../combined-native-2026-10-24/README.md). The original receipt below preserves its initial state. Nothing was pushed or deployed.

When a team admin adds a deny rule for `ask` while a question waits, answering now uses the existing rule-denial path. It records the denial and rule, excludes the submitted answer from the journal, and resumes the thread. The rule lookup and result share the existing thread lock and transaction. Allow and ask rules do not bypass the need for a person's answer.

## Verification in this continuation

- **Red:** added the public HTTP regression before changing production code. One test executed and failed: call state was `done`, expected `denied`. Exit 101; [output](red.log).
- **Green:** all 20 `approval_rules` tests and all 4 `questions` tests passed. Exit 0; [output](green.log).
- The regression also checks the resumed thread, rule identifier and reason, and absence of a `tool.answered` event.
- All 125 existing mutation patches still apply after the fix (`git apply --check` individually). This is applicability evidence; the 125 mutation checks were not rerun.
- Independent code review found no actionable issue.
- `git diff --check` passed.
- File-scoped hooks passed: merge conflicts, case conflicts, large files, rustfmt. YAML, TOML, JSON, ShellCheck, migration, ledger-column and eval-record hooks skipped on the three Rust paths. The gitleaks hook returned passed but inspected an empty staged diff; it does not establish a scan of these unstaged changes.
- The existing eval verdict guard passed over `622f8a8..HEAD`; this follow-up changes no tool configuration schema.

## Test command

Sync this worktree into an idle fcnest using `bash scripts/lima-dev.sh sync`, then run there with `CARGO_TARGET_DIR=$HOME/hearth-target`, `CARGO_INCREMENTAL=0` and `HEARTH_TEST_DATABASE_URL='host=/var/run/postgresql dbname=postgres'`:

```sh
cargo test --release --locked --offline -j 1   --config profile.release.package.hearth-control.opt-level=0   -p hearth-control --test questions --test approval_rules -- --test-threads=1
```

The run had a 600 MiB VM free-space guard; the Mac stayed above 2 GiB. Source hashes are in [receipt.json](receipt.json). Full workspace, physical guest, optimized control, host suite, live model/NUL acceptance and deployment checks were not run by this continuation. Prior integration runs remain historical evidence in their original receipt.
