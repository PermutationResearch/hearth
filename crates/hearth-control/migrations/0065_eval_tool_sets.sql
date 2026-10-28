-- Tool sets in evals (docs/plans/eval-tool-sets.md). A run records how its
-- candidate is graded and the size of each compared arm's tool block, and may
-- run in `trim` mode: hold the pass rate with a smaller tool block.
--
-- `grading` is the digest of the candidate's `grade_as`, NULL when it
-- translates no call; a verdict holds only for the grading it was reached
-- with. Runs from before this migration graded no translation and recorded
-- no sizes (0).

ALTER TABLE eval_runs DROP CONSTRAINT eval_runs_mode_check;
ALTER TABLE eval_runs
    ADD CONSTRAINT eval_runs_mode_check CHECK (mode IN ('improve', 'hold', 'trim')),
    ADD COLUMN grading text CHECK (grading IS NULL OR grading ~ '^sha256:[0-9a-f]{64}$'),
    ADD COLUMN baseline_tool_tokens bigint NOT NULL DEFAULT 0 CHECK (baseline_tool_tokens >= 0),
    ADD COLUMN candidate_tool_tokens bigint NOT NULL DEFAULT 0 CHECK (candidate_tool_tokens >= 0);
