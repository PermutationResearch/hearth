# Hashline edits: test 9 and the red proofs — 2026-10-29

Source: branch `feat/hashline-proofs`. The tests and proofs ran on
`2290db8` and `bd9206e`, both on slice-2 `1fc621c`, which carries the
hashline change itself (`cc3ab24`). It closes the gap
[the plan](../plans/hashline-edits.md) left open: test 9 (the whole-line
cap over SSH) and four of its five red proofs had never run.

## What was added

- **Test 9**, `long_reads_are_cut_on_whole_lines` in
  `crates/hearth-control/tests/hashline_edits.rs`. A 3,000-line file is read
  through `read_file` over the real-sshd harness. Every shown line must
  parse as an anchor whose text and hash match the file. There must be
  exactly one gap marker, and it must name the cut lines. A ranged read
  must give them back, and the output must stay within `RESULT_CHARS`.
  The size check comes last (`bd9206e`), so a mid-line cut fails on the
  property it breaks.
- **Four red proofs**, for the plan's rows 2–5:

| Mutation | Defect | Guarding test | Failure it must show |
| --- | --- | --- | --- |
| `hashline-anchors-keep-their-line` | `apply` finds the range's first line by hash anywhere | `tests::a_line_moved_by_an_insert_above_refuses` | ``unwrap_err()` on an `Ok` value`` |
| `hashline-checks-every-anchor` | `apply` checks only the first and last anchors | `tests::a_change_inside_the_range_refuses` | ``unwrap_err()` on an `Ok` value`` |
| `hashline-reads-cut-whole-lines` | `read_file` renders uncapped and keeps `cap_text` | `long_reads_are_cut_on_whole_lines` | `is not an anchored line`, `shows other text` or `one gap marker expected` |
| `hashline-anchored-writes-check-the-read` | the anchored write passes no `expected` hash | `racing_anchored_edits_land_once` | `exactly one racing edit may land` |

Row 1 (`hashline-rejects-changed-lines`) was already committed. It was
replayed with the rest.

## How it ran

The Linux VM `fcnest` (aarch64, rust stable, `-j 1`, `CARGO_INCREMENTAL=0`).
Other sessions were using the VM's `~/hearth` copy at the same time, and
`scripts/lima-dev.sh` re-syncs that copy on every call, so an overlapping run
can build the wrong tree. These runs therefore used a copy of
`scripts/lima-dev.sh` with its guest paths changed from `~/hearth` to
`~/hearth-hl`. It synced only this worktree and shared `~/hearth-target`.
The checks ran through `scripts/regression-mutation-check.sh`, with
`REGRESSION_MUTATIONS_DIR` pointing at copies of the five mutation
directories whose `check` calls that copy. Nothing else in a check changed.

## Results

| Check | Tree | Result |
| --- | --- | --- |
| `cargo test -p hearth-hashline` | `2290db8` | 13 passed |
| `-p hearth-control --test hashline_edits --test file_edits --test edit_records --test machine_command` | `2290db8` | 7 + 2 + 5 + 3 passed |
| `regression-mutation-check.sh` on the five `hashline-*` mutations | `2290db8` | 4 caught; `hashline-reads-cut-whole-lines` reported BROKEN (below) |
| `--test hashline_edits` | `bd9206e` | 7 passed |
| `regression-mutation-check.sh hashline-reads-cut-whole-lines` | `bd9206e` | caught |
| `racing_anchored_edits_land_once`, 5 runs | `bd9206e` | 5 passed |
| the same with the A03 defect applied, 5 runs | `bd9206e` | 5 failed; every run landed all 8 editors |

Every baseline selected exactly one test (`running 1 test`), and each
defect failed at the guarding assertion. For example, the two `apply`
defects ended with ``called `Result::unwrap_err()` on an `Ok` value``.

- **The BROKEN report.** On `2290db8`, the `cap_text` defect failed the test,
  but at the size assertion (`out.text.chars().count() <=
  tools::RESULT_CHARS`): `cap_text`'s cut marker makes its output longer than
  its cap. That message was not in `expect`, so the script could not count the
  run as a catch. `bd9206e` moves the size check below the whole-line checks,
  and the defect is then caught at the line it breaks.
- **The race proof does not depend on timing here.** Without the `expected`
  hash, all eight editors landed in each of the five runs (for example
  `[5, 6, 0, 1, 4, 3, 7, 2]`), so the red is not a near miss.

The run logs were in a scratch directory under `/private/tmp` and were lost
when the Mac restarted at 22:44. This record was rewritten from the results
reported during the run.

## Not run

- `cargo clippy`: the `fcnest` toolroot has no clippy. `rustfmt --check`
  passed in the commit hook.
- The fuzz target `fuzz/fuzz_targets/hashline.rs`.
- The full `hearth-control` suite. Only the four file-edit targets above
  were run.
