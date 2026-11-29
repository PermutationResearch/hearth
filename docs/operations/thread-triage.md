# Post-turn triage

The control plane scans committed thread events asynchronously, starting with
existing history. It never waits for triage before completing a turn. Scanner
progress and fixed-choice signals live in Postgres and reference the journal;
no trace text is copied. Each batch commits its checkpoint with its results.

Run as local admin:

```sh
hearth-control thread triage-week TEAM --week 2026-10-26
```

The date must be a Monday; the week is [Monday, next Monday) in UTC and uses
the terminal event's time. Output is JSON. The report counts scanned turns,
flagged turns and distinct flagged threads. Per-signal thread counts overlap.
A provisional report means at least one machine has unscanned events; later
scans can revise a historical report. Unpaired terminal events are shown
separately, not counted as turns. Redacted evidence makes a flag stale and
removes it from counts; stale flags are counted separately. Retry flags are also stale if an earlier event or tool arguments
in their turn were redacted. A retry is not inferred from redacted arguments.

Version 1 records explicit tool errors, a repeated identical tool call after
its prior result, verification failures, and separate failed, cancelled and
stopped terminal kinds. These are observations, not task-failure verdicts:
tools can fail during successful work, and a user can cancel intentionally.
There is no classifier, missing-terminal inference, timeout inference, or
review dataset in this slice. A changed detector requires an explicit
versioned backfill; simply changing the version constant will not rescan old
checkpoints.

A local PostgreSQL 16 smoke measurement with 5,000 synthetic events in one
thread and 500 scanned turns used the existing machine-order and thread-event
indexes. `EXPLAIN (ANALYZE, BUFFERS)` measured 0.272 ms for a 500-event
batch, 0.042 ms for the previous lifecycle boundary, and 9.259 ms for the
weekly report with no flags. This small synthetic fixture does not establish
production-scale performance; measure representative data before adding an
index.
