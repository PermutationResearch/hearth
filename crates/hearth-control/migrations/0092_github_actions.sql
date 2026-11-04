-- The GitHub Actions runner (docs/plans/github-actions-runner.md). One row per
-- scale set holds its whole state: stored in the same transaction as the jobs
-- it finished, before GitHub's message is acknowledged.
CREATE TABLE ci_ledgers (
    scale_set  text PRIMARY KEY,
    state      jsonb NOT NULL,
    updated_at timestamptz NOT NULL DEFAULT clock_timestamp()
);

-- One row per finished job, written once. Usage is seconds × the machine's size.
CREATE TABLE ci_jobs (
    team        text NOT NULL,
    scale_set   text NOT NULL,
    request_id  bigint NOT NULL,
    owner       text NOT NULL,
    repo        text NOT NULL,
    run_id      bigint NOT NULL,
    result      text,
    runner      text,
    taken_back  integer NOT NULL CHECK (taken_back >= 0),
    vcpus       integer NOT NULL CHECK (vcpus > 0),
    mem_mib     integer NOT NULL CHECK (mem_mib > 0),
    first_seen  timestamptz NOT NULL,
    started_at  timestamptz,
    finished_at timestamptz,
    PRIMARY KEY (scale_set, request_id)
);
CREATE INDEX ci_jobs_finished ON ci_jobs (team, finished_at DESC);
