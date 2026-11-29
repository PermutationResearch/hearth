# The `spawn_agent` description states the limits the runner enforces (2026-11-06)

**The rule.** The model reads `spawn_agent`'s description as its contract: how
deep subagents nest and how many run at once. The runner enforces two constants
in `threads/agents.rs` (`MAX_DEPTH`, `MAX_RUNNING`). When one moves and the other
does not, the model is told a limit that no longer holds and plans work that will
be refused at spawn time.

This is the shape [the subagent safety reconciliation](../../plans/subagent-safety-reconciliation.md)
asks for under S2: the limit is a safety property, so its statement has to be
checked rather than remembered.

## What changed

- `scripts/subagent_limit_check.py` reads both sides and refuses a disagreement
  or a description it cannot find any more:
  - `MAX_DEPTH` against the `N levels deep` sentence;
  - `MAX_RUNNING` against the `N run at once` sentence;
  - words (`two`) and numerals (`2`) are read the same.
- `scripts/test_subagent_limit_check.py`: seven cases — consistent, deeper limit,
  larger pool, numerals, missing sentence, moved constant, and the repository.
- `.pre-commit-config.yaml`: `subagent-limit-check`, run when `tools.rs` or
  `threads/agents.rs` changes.

It does not judge whether the limits are right; that stays a review.

## Proof

Green:

```
$ TMPDIR=~/tmp python3 scripts/test_subagent_limit_check.py
Ran 7 tests in 0.687s
OK
$ python3 scripts/subagent_limit_check.py
rc=0
```

Red — the repository's own sources copied to a temporary directory with
`MAX_DEPTH` raised to 3 and the description left as it is:

```
$ python3 scripts/subagent_limit_check.py --agents <tmp>/agents.rs --tools <tmp>/tools.rs
REFUSED    tools.rs: spawn_agent says 'two levels deep' but agents.rs sets MAX_DEPTH = 3
```

## Reproduce

```
cd /Users/cno/hearth
TMPDIR=~/tmp python3 scripts/test_subagent_limit_check.py
tmp=$(mktemp -d)
cp crates/hearth-control/src/threads/agents.rs crates/hearth-control/src/tools.rs "$tmp"/
sed -i '' 's/const MAX_DEPTH: i32 = 2;/const MAX_DEPTH: i32 = 3;/' "$tmp/agents.rs"
python3 scripts/subagent_limit_check.py --agents "$tmp/agents.rs" --tools "$tmp/tools.rs"
```
