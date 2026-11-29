# Refuse a registered migration whose number is provisional (2026-11-06)

**The rule.** A migration whose header says its number is provisional must not be
registered in `db.rs`. Registering one is what makes it apply, and a provisional
number is one another session can take at the same time — exactly the collision
the guard was written for.

## What changed

`scripts/migration_number_guard.py`:

- reads the first 40 lines of every migration `db.rs` registers and refuses it
  when they match `provisional (migration )?number`, case-insensitively;
- leaves a body that merely discusses provisional behavior alone, and leaves an
  unregistered provisional migration to the existing "not listed, so it is never
  applied" refusal;
- `scripts/test_migration_number_guard.py` gains three cases: a registered
  provisional file is refused, the same marker below the header is ignored, and
  an unregistered one is refused only for being unlisted.

The pre-commit id `migration-number-guard` and `.githooks/pre-push` already run
this script, so nothing else is wired.

## Proof

Green — the tree as it stands:

```
$ python3 scripts/migration_number_guard.py
rc=0
$ TMPDIR=~/tmp python3 scripts/test_migration_number_guard.py
Ran 11 tests in 1.461s
OK
```

Red — the branch the plan warns about (`claude/self-improvement-pr2-restored`,
commit `e5dc040f`), whose migrations and `db.rs` were extracted to a temporary
directory and handed to the guard:

```
$ python3 scripts/migration_number_guard.py --dir <tmp>/migrations --registry <tmp>/db.rs
REFUSED    0085_improvement_signals.sql: header says PROVISIONAL NUMBER and db.rs registers it, so it would be applied; settle the number and its registration together
REFUSED    0087_improvement_keep_rate_schedules.sql: header says PROVISIONAL NUMBER and db.rs registers it, so it would be applied; settle the number and its registration together
REFUSED    0088_improvement_critic.sql: header says PROVISIONAL NUMBER and db.rs registers it, so it would be applied; settle the number and its registration together
```

That is the state [the critic plan](../../plans/memory-consolidation.md) and
[the fleet landing plan](../../plans/fleet-landing-review.md) both describe:
three registered migrations carrying a provisional number, which a shared
database would apply. The guard now says so instead of accepting them.

## Reproduce

```
cd /Users/cno/hearth
TMPDIR=~/tmp python3 scripts/test_migration_number_guard.py

branch=claude/self-improvement-pr2-restored
tmp=$(mktemp -d); mkdir -p "$tmp/migrations"
for f in $(git ls-tree -r --name-only "$branch" -- crates/hearth-control/migrations); do
  git show "$branch:$f" > "$tmp/migrations/$(basename "$f")"
done
git show "$branch:crates/hearth-control/src/db.rs" > "$tmp/db.rs"
python3 scripts/migration_number_guard.py --dir "$tmp/migrations" --registry "$tmp/db.rs"
```
