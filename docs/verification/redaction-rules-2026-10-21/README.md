# Historical redaction, slice 2: rules and profiles (2026-10-21)

**Plan:** [historical-redaction](../../plans/historical-redaction.md),
"Rules and profiles".

**Owner's decision:** use the vendored gitleaks default ruleset (MIT),
pinned, with a manifest, plus Hearth-specific rules. A profile names its
rules explicitly, so an upstream update never widens enforcement on its own.

## The download (approved 2026-10-21)

Both files were fetched by commit, not by tag, and checked against the
size stated before approval. They are in
`crates/hearth-control/redaction-rules/vendor/gitleaks/`.

| File | Source | Bytes | SHA-256 |
|---|---|---|---|
| `gitleaks.toml` | `raw.githubusercontent.com/gitleaks/gitleaks/83d9cd684c87d95d656c1458ef04895a7f1cbd8e/config/gitleaks.toml` (tag v8.30.1 points at this commit) | 97,731 | `e163e53b…329caf` |
| `LICENSE` | the same commit, `LICENSE` (MIT) | 1,069 | `e3884b25…62ebc6` |

`MANIFEST.toml` records the release, commit, sources, sizes and digests.
`RuleSet::from_files` refuses a `gitleaks.toml` that does not match it.

## What was built

- **`redaction-rules/`.**
  - `hearth.toml`: two Hearth rules, `hearth-session-cookie` and
    `hearth-bearer-token`.
  - `default-profile.toml`: 38 rules, named one by one;
    `generic-api-key` and other context-only rules are left out.
  - Both files are built into the binary.
- **`redaction::rules`:**
  - `RuleSet`: both files read into 224 rules, a global allowlist, and a
    revision. The revision is the SHA-256 of the generator version and both
    files' digests.
  - Rules that cannot apply to stored text are marked, with the reason.
  - `install` stores the set once (at `db::migrate`).
  - `Matcher` finds and redacts, following gitleaks' matching (see the
    plan).
- **`redaction::profiles`:**
  - `create`, `create_default`, `publish` and `retire` work only for an
    instance admin or the local admin, and each is audited;
  - `load` recomputes the profile's digest from the stored rows, refuses a
    mismatch, and returns a `Matcher`.
- **Migration 36:**
  - `redaction_rule_sets` and `redaction_rules`, both append-only, with no
    TRUNCATE;
  - `redaction_profiles`, with a trigger requiring every named rule to
    exist, appear once and apply to stored text, and a lifecycle trigger
    (draft, then published, then retired; nothing else changes; no delete).
- **`db.rs`:**
  - `migrate` installs the built-in rule set;
  - `hearth_app` cannot insert rule sets or rules.
- **`regex` 1.13.1** (already locked) is now a direct dependency of
  `hearth-control`.
- **`tests/migrations.rs`.** Its upgrade test now derives the migrations it
  expects from `MIGRATIONS`, instead of a list each new migration had to
  extend.

## Tests

Run in the Lima VM `fcnest` through `scripts/lima-dev.sh` (release profile,
`-j2`, `hearth-control` at opt-level 0) against Postgres 17 in the VM.

| Run | Result |
|---|---|
| Green before mutants: `integrity`, `journal_redaction`, `migrations`, `redaction_rules`, `runtime_role` | 38 passed, 0 failed (4 + 10 + 8 + 14 + 2) |
| `cargo test -p hearth-control --no-fail-fast` | 87 suites: 449 passed, 0 failed, 5 ignored |
| The same, as `hearth_app` (`HEARTH_TEST_DATABASE_ROLE=hearth_app`) | 87 suites: 449 passed, 0 failed, 5 ignored |

Neither full run printed a "never executed" line. The VM had 1,771 MB free
afterwards.

`tests/redaction_rules.rs` (14 tests):

- `the_vendored_ruleset_matches_its_manifest`
- `the_same_files_give_the_same_revision_and_rules`
- `rules_that_cannot_apply_to_stored_text_are_recorded_with_why`: exactly
  the five path-only rules (`freemius-secret-key`, `hashicorp-tf-password`,
  `kubernetes-secret-yaml`, `nuget-config-password`, `pkcs12-file`)
- `gitleaks_patterns_keep_their_go_meaning`
- `the_default_profile_names_only_rules_that_apply`
- `known_secrets_become_markers_and_the_rest_of_the_text_stays`: the
  fixtures are generated from a seeded generator, so no secret-shaped
  literal is committed
- `a_private_key_block_is_one_finding`
- `an_allowlisted_example_and_low_entropy_text_stay`
- `a_rule_that_cannot_apply_is_never_compiled`
- `migrate_installs_the_rule_set_once_and_never_changes_it`
- `an_instance_admin_creates_publishes_and_retires_a_profile`
- `only_an_instance_admin_manages_profiles`
- `a_profile_names_existing_rules_that_apply_each_once`: also a raw SQL
  insert, refused by the trigger
- `a_profile_never_changes_and_refuses_to_load_when_its_rules_did`

`tests/runtime_role.rs` gains two refusals: `hearth_app` cannot insert into
`redaction_rule_sets` or `redaction_rules` (SQLSTATE 42501).

## Red proofs

`mutants.py` lists 13 mutants; `run_mutants.py` applies each, runs only the
test that should catch it, and restores the file. All 13 were red at the
expected test, and none timed out. Results are in `mutants.json`; the failing
lines are in `mutant-logs/`. One line in `manifest-unchecked.txt` is cut to its first
200 characters: it was the `Debug` of the whole rule set (113,456 characters), whose
upstream example strings set off the commit's gitleaks scan.

| Mutant | What it breaks | Red at |
|---|---|---|
| `manifest-unchecked` | `from_files` accepts a `gitleaks.toml` that does not match the manifest | `the_vendored_ruleset_matches_its_manifest` |
| `revision-ignores-hearth-rules` | the revision leaves out `hearth.toml` | `the_same_files_give_the_same_revision_and_rules` |
| `path-scoped-rules-apply` | path-only rules are treated as applying to text | `rules_that_cannot_apply_to_stored_text_are_recorded_with_why` |
| `whole-match-as-secret` | the whole match is redacted instead of `secretGroup` | `known_secrets_become_markers_and_the_rest_of_the_text_stays` |
| `no-entropy-floor` | the entropy floor never skips a finding | `an_allowlisted_example_and_low_entropy_text_stay` |
| `allowlists-ignored` | rule and global allowlists never clear a finding | `an_allowlisted_example_and_low_entropy_text_stay` |
| `profile-digest-unchecked` | `load` accepts a profile whose rules changed | `a_profile_never_changes_and_refuses_to_load_when_its_rules_did` |
| `any-user-manages-profiles` | any signed-in user may manage profiles | `only_an_instance_admin_manages_profiles` |
| `profile-rules-mutable` | the lifecycle trigger lets `rule_ids` change | `a_profile_never_changes_and_refuses_to_load_when_its_rules_did` |
| `database-takes-unsupported-rules` | the profile trigger accepts a rule that cannot apply | `a_profile_names_existing_rules_that_apply_each_once` |
| `unicode-word-class` | `\w` keeps Rust's Unicode meaning | `gitleaks_patterns_keep_their_go_meaning` |
| `braces-not-escaped` | a literal `{` stays unescaped | `gitleaks_patterns_keep_their_go_meaning` |
| `serving-writes-rule-sets` | `hearth_app` keeps INSERT on the rule tables | `the_runtime_role_works_but_cannot_rewrite_history` |

## What the tests found

The first full run failed in two places. Both came from reading Go RE2
patterns with Rust's `regex`:

- **`pypi-upload-token`** went over the default compiled-size limit,
  because Rust's `\w` and `\d` are Unicode classes.
- **`curl-auth-user`** has an allowlist with literal braces, which Rust
  reads as a broken repetition.

`from_go` now translates each pattern before it is compiled:

- `\w`, `\d`, `\s` and `\b` (and their negations) become their ASCII forms;
- a `{` that does not start a valid repetition is escaped;
- `[`, `&` and `~` inside a class are escaped.

A scratch build compiled every pattern in the vendored file with no
failures. The two translation mutants above keep this from coming back.

## Not covered here

- **No real-traffic calibration.** The tests use generated fixtures, not
  real secrets or real journal text, so the false-positive rate on stored
  threads is not measured. Slice 3's scanner is where that gets measured.
- **Profiles are not used yet.** Nothing redacts with a profile; the scanner
  (slice 3), runs and workers (slice 4) and the admin page (slice 5) are still
  to build.
- **Upstream updates.** No updater script yet: moving to a newer gitleaks
  means replacing the vendored files and the manifest by hand. The new
  revision then appears beside the old one, and existing profiles keep
  pointing at the old one.
- **Only the full `hearth-control` package ran.** The rest of the
  workspace and the console were not re-run for this slice. No other crate
  depends on `hearth-control`, and the console does not read these files.
