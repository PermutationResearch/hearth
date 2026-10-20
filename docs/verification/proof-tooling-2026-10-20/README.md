# Proof tooling: replayable mutations, commit hooks, ledger and migration guards (2026-10-20)

Ported from Company OS. The study behind this is
`~/hyper-stigmergic-morphogenesisII/claudedocs/2026-10-20-hearth-borrow-from-company-os.md`, Tier 1.
Nothing was committed, no git hook was installed, and no remote or CI was enabled.

Host: macOS 26.5 arm64, Python 3.15.0, gitleaks 8.30.1, pre-commit with the
pre-commit-hooks v6.0.0 and shellcheck-py v0.11.0.1-1 environments already cached.
Hearth `HEAD` was `6c2267a`; another session was writing in this tree throughout.

## What was added (new files only)

| File | Purpose |
| --- | --- |
| `scripts/regression-mutation-check.sh` | Replays `tests/mutations/*`. Copied byte-for-byte from Company OS (sha256 `402b7bb9…ea14b5`). |
| `tests/mutations/` | 8 mutations plus a README (5 Rust guards through `scripts/lima-dev.sh`, 3 host-side guards) |
| `.pre-commit-config.yaml` | Check-only hooks |
| `scripts/check-before-commit.sh` | Runs those hooks, always with `--files`, so other sessions' unstaged edits are never stashed. Adapted from Company OS; adds `--all`. |
| `scripts/hooks/rustfmt-staged.sh` | Formats each file through stdin, so a staged `lib.rs` is not failed for its modules. Uses each crate's edition (2021 for the lifted agent crates, 2024 for the rest). Copied unchanged. |
| `.gitleaks.toml` | Gitleaks' default rules plus seven narrow allowlists for reviewed false positives |
| `scripts/ledger_column_guard.py`, `scripts/ledger-column-guard.baseline` | Refuses a column change to a trigger-guarded table unless the same migration revisits the trigger |
| `scripts/migration_number_guard.py` | Checks migration numbers are unique and that `db.rs` lists every migration exactly once |
| `scripts/test_ledger_column_guard.py`, `scripts/test_migration_number_guard.py`, `scripts/test_gitleaks_config.py` | Unit tests for the guards and the gitleaks allowlists (28 tests) |

## Results

| Check | Result | Evidence |
| --- | --- | --- |
| Guard and allowlist unit tests | **passed**, 28 run | `host-checks.log` |
| `ledger_column_guard.py` on the real migrations 0001–0026 | **passed**: 0 refused, 6 baselined | `host-checks.log` |
| `migration_number_guard.py` on the real tree | **passed** | `host-checks.log` |
| Host mutations `ledger-guard-refuses-new-columns`, `migration-guard-refuses-unlisted-files`, `gitleaks-test-key-allowlist-stays-narrow` | **CAUGHT 3/3**, replayed in a committed snapshot | `host-mutations.log` |
| VM mutations `authz-owner-actions-need-owner`, `uncertain-call-never-rerun`, `model-calls-finish-once`, `identity-writes-never-follow-symlinks`, `thread-budget-stops` | **CAUGHT 5/5**, run about 05:35 UTC by the session that held `fcnest`; not rerun independently (see the last section) | `vm-mutations.log` |
| Each of the 8 patches applies to the candidate and to the live tree | **passed** (`git apply --check`) | none |
| The script against the real tree | **refused**, exit 2, nothing applied: the targets have uncommitted changes, as designed | none |
| Hooks over all 1,846+ tracked and untracked files | 10 hooks **passed**; **rustfmt failed** on 4 files the other session was editing at the time | `hooks-all-files.log` |
| gitleaks over the full history (55 commits) and the working files, with `.gitleaks.toml` | **passed**: no leaks | none |
| shellcheck on every new script, all severities | **passed** | none |

The `gitleaks (staged diff)` hook "passed" in the all-files run only because
nothing was staged, so it proves nothing on its own. The two full scans above
are the evidence for gitleaks.

### Blocked: the five VM mutations

At 05:06 UTC, the session "Codex heart implementation plan" was running
`cargo test --release --locked --offline -j2 --config profile.release.package.hearth-control.opt-level=0 --workspace --no-fail-fast`
in `fcnest`, and the VM's disk had 1.8 GiB free (91% used). Every
`scripts/lima-dev.sh` command replaces the VM's `~/hearth` copy as a whole, so a
run from here would have changed that session's source mid-test. This session
therefore made no `lima-dev.sh` call. It only ran read-only `ps`, `df` and `ls`
in the VM, and it left `fcnest` running for the session that holds it.

The VM checks use that session's profile on purpose (`--release`,
`hearth-control.opt-level=0`, `--locked --offline`, `-j 2`,
`--test-threads=1`). The mutated builds then reuse its build cache instead of
adding a second full debug build to a VM disk with 1.8 GiB free.

To run them once `fcnest` is free, make a fresh snapshot (below), then run:

```sh
cd "$CANDIDATE" && bash scripts/regression-mutation-check.sh \
  authz-owner-actions-need-owner uncertain-call-never-rerun model-calls-finish-once \
  identity-writes-never-follow-symlinks thread-budget-stops
```

Each mutation takes two VM builds, one clean and one with the defect.

## Replaying in a snapshot while work is uncommitted

The script refuses to patch files with uncommitted changes, and most guarded
files are uncommitted. Copy the same file list `lima-dev.sh` syncs into a
throwaway repository and commit it there. The candidate's own
`scripts/lima-dev.sh` then syncs the candidate into the VM.

```sh
CANDIDATE=$(mktemp -d)/hearth-candidate && mkdir -p "$CANDIDATE"
git -C ~/hearth ls-files -z --cached --others --exclude-standard \
  | (cd ~/hearth && while IFS= read -r -d '' f; do [ -e "$f" ] && printf '%s\0' "$f"; done) \
  | (cd ~/hearth && COPYFILE_DISABLE=1 tar --no-xattrs --no-mac-metadata --null -T - -cf -) \
  | tar -xf - -C "$CANDIDATE"
cd "$CANDIDATE" && env -u GIT_DIR -u GIT_WORK_TREE -u GIT_INDEX_FILE git init -q \
  && git config core.hooksPath /dev/null && git add -A && git commit -qm snapshot
```

## Debt measured before enabling hooks

- **shellcheck (`--severity=error`).**
  - 16 files under `docs/` fail. They are byte-for-byte evidence copies: a `.review-*` source snapshot, and fixture scripts without shebangs.
  - One real file fails: `scripts/lib/e2e.sh` (SC2148), a sourced library with no shebang.
  - Both are excluded by name in the config. The fix for `e2e.sh` is a first line `# shellcheck shell=bash`, after which the exclusion can be dropped.
  - A repository-wide `.shellcheckrc` with `shell=bash` was tested and rejected: it also overrides `#!/bin/sh` shebangs and hid a POSIX warning in a probe script.
- **rustfmt.**
  - 10 files under `docs/` are evidence copies; `docs/` is excluded.
  - Four source files fail: `tests/ahp.rs`, `tests/people_accounts.rs`, `tests/native_permission_routes.rs` and `agent/tools/src/mcp_host.rs`. The last two changed within two minutes of the run. Where a file exists at `HEAD`, the `HEAD` copy is formatted.
  - Hearth already requires `cargo fmt` (BRIEFING §6), so the hook stays enabled. These files must be formatted before they are committed.
- **gitleaks, default rules, no allowlists.**
  - 272 findings in the working files and 15 in history. Each was classified by key name and value shape, with no values printed.
  - About 240 are SHA-256 digests in evidence `*manifest*.json` files, whose keys are file names such as `auth.rs` or `secret.rs`.
  - 20 are `prompt_cache_key` UUIDs in captured request fixtures.
  - The rest:
    - PEM keys in the test identity provider and gateway fixtures under `crates/hearth-control/tests/`;
    - one test token inside `#[cfg(test)]` in `hearth-fs-worker.rs`;
    - a PEM-header string literal in `filesystem/worker.rs`;
    - RFC 6455's sample `Sec-WebSocket-Key`;
    - two public SSH key fingerprints.
  - The seven allowlists in `.gitleaks.toml` each cover one value shape, and where possible one path and one rule.
  - `scripts/test_gitleaks_config.py` plants real-shaped fake credentials in exactly those files: a GitHub token, an AWS key, a generic API key and a private key. Gitleaks still has to find every one.
- **Ledger column guard on the history.**
  - Six findings. Each is a column added to a column-list guarded table without revisiting its trigger: `routines.teammate_id` (0012), `teammates.requires_verify_review` and `routines.requires_verify_review` (0017), `routines.provider` and `teammates.provider` (0018), `users.email_verified` (0023).
  - The application writes each of these after creation (`threads/routines.rs:386`, `threads/teammates.rs:378`, `auth.rs:503`). They are writable by design, so they are baselined with those citations.
  - `0013` shows the compliant pattern: it adds `teammate_asks` columns and replaces `teammate_asks_forward` in the same file.

## Known limits

- The guards read the working tree, not the git index, so a partly staged migration is checked as it stands on disk.
- The ledger guard parses migration SQL with regular expressions and a quote-aware splitter. Triggers created through dynamic SQL inside `DO` blocks are not seen. Today those are append-only triggers that read no columns.
- Nothing installs the hooks. Wiring them into git, for example with `core.hooksPath`, changes how every session in this tree commits, so that is the owner's decision.

## The five VM mutations, run later (2026-10-20, by the session that held `fcnest`)

Run once `fcnest` was free, from a committed snapshot of the working tree made
exactly as described above (it included that session's later changes, among them
migrations 25 and 26 and the run.rs/calls.rs edits for A25). Result:
**all 5 defects caught** (`authz-owner-actions-need-owner`,
`uncertain-call-never-rerun`, `model-calls-finish-once`,
`identity-writes-never-follow-symlinks`, `thread-budget-stops`); the snapshot was
clean afterwards. Log: `vm-mutations.log`. `tests/ahp.rs` and
`tests/people_accounts.rs` were also formatted, clearing the two pre-existing
rustfmt failures listed above.

Checked afterwards by the session that wrote this tooling, at 08:25 UTC:

- `scripts/regression-mutation-check.sh` still has sha256 `402b7bb9…`, the
  Company OS original.
- No file under `tests/mutations/`, and none of the guards or configs, changed
  after 01:07 local time, before that run.
- All five patches still apply to the live tree.

The log keeps only the summary lines. On success the script deletes its
per-check logs, and the log records no snapshot id or start time. So these
results are that session's report, not an independent rerun. An independent
rerun was not possible: a 3-hour wait (05:24–08:24 UTC) found no 10-minute
window without cargo in `fcnest`, and at 08:25 UTC it was running clippy with
1.8 GiB of disk free.
