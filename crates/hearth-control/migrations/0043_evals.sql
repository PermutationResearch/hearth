-- The eval harness, phase 2 (docs/plans/eval-harness.md): suites of cases a
-- team keeps, runs that compare a candidate configuration with the baseline
-- on them, and each run's results.
--
-- A case names a decision point and holds no thread text: its input is
-- rebuilt from the journal for each run. Its grader and tested replies are
-- text people write, and so are a run's overrides: historical redaction
-- covers them. Results hold reason codes, never a reply's text.

CREATE TABLE eval_suites (
    id         uuid PRIMARY KEY,
    team_id    uuid NOT NULL REFERENCES teams (id) ON DELETE RESTRICT,
    name       text NOT NULL CHECK (name ~ '^[a-z][a-z0-9-]{0,39}$'),
    -- Bumped by every change to its cases: a verdict names the version it
    -- was reached on.
    version    integer NOT NULL DEFAULT 1 CHECK (version >= 1),
    -- Random per suite: which side of the split each chain falls on.
    split_salt bytea NOT NULL CHECK (octet_length(split_salt) = 16),
    created_by uuid NOT NULL REFERENCES users (id) ON DELETE RESTRICT,
    created_at timestamptz NOT NULL DEFAULT clock_timestamp(),
    UNIQUE (team_id, name)
);

CREATE TABLE eval_cases (
    id         bigserial PRIMARY KEY,
    suite_id   uuid NOT NULL REFERENCES eval_suites (id) ON DELETE RESTRICT,
    name       text NOT NULL CHECK (length(name) BETWEEN 1 AND 100 AND name !~ '[[:cntrl:]]'),
    thread_id  uuid NOT NULL REFERENCES threads (id) ON DELETE RESTRICT,
    turn_seq   bigint NOT NULL CHECK (turn_seq > 0),
    step       integer NOT NULL CHECK (step >= 0),
    split      text NOT NULL CHECK (split IN ('dev', 'held_out')),
    must_pass  boolean NOT NULL,
    grader     jsonb NOT NULL
               CHECK (jsonb_typeof(grader) = 'object' AND octet_length(grader::text) <= 20000),
    replies    jsonb NOT NULL
               CHECK (jsonb_typeof(replies) = 'object' AND octet_length(replies::text) <= 100000),
    added_by   uuid NOT NULL REFERENCES users (id) ON DELETE RESTRICT,
    added_at   timestamptz NOT NULL DEFAULT clock_timestamp(),
    removed_at timestamptz,
    removed_by uuid REFERENCES users (id) ON DELETE RESTRICT,
    CHECK ((removed_by IS NULL) = (removed_at IS NULL))
);

CREATE UNIQUE INDEX eval_cases_name ON eval_cases (suite_id, name) WHERE removed_at IS NULL;
CREATE UNIQUE INDEX eval_cases_point ON eval_cases (suite_id, thread_id, turn_seq, step)
    WHERE removed_at IS NULL;

-- A case does not change: it is removed, once, and another added. A
-- redaction may still replace its grader and replies (migration 37).
CREATE FUNCTION eval_cases_rules() RETURNS trigger
LANGUAGE plpgsql AS $$
BEGIN
    IF OLD.removed_at IS NOT NULL THEN
        RAISE EXCEPTION 'eval case % was removed', OLD.id;
    END IF;
    IF (NEW.id, NEW.suite_id, NEW.name, NEW.thread_id, NEW.turn_seq, NEW.step, NEW.split,
        NEW.must_pass, NEW.grader, NEW.replies, NEW.added_by, NEW.added_at)
       IS DISTINCT FROM
       (OLD.id, OLD.suite_id, OLD.name, OLD.thread_id, OLD.turn_seq, OLD.step, OLD.split,
        OLD.must_pass, OLD.grader, OLD.replies, OLD.added_by, OLD.added_at) THEN
        RAISE EXCEPTION 'an eval case does not change: remove it and add another';
    END IF;
    RETURN NEW;
END
$$;

CREATE TRIGGER eval_cases_rules BEFORE UPDATE ON eval_cases FOR EACH ROW
    WHEN (NOT redaction_permits('eval_cases', to_jsonb(OLD), to_jsonb(NEW)))
    EXECUTE FUNCTION eval_cases_rules();
CREATE TRIGGER eval_cases_no_delete BEFORE DELETE ON eval_cases
    FOR EACH ROW EXECUTE FUNCTION threads_append_only();
CREATE TRIGGER eval_cases_no_truncate BEFORE TRUNCATE ON eval_cases
    FOR EACH STATEMENT EXECUTE FUNCTION threads_append_only();

CREATE TABLE eval_runs (
    id              uuid PRIMARY KEY,
    suite_id        uuid NOT NULL REFERENCES eval_suites (id) ON DELETE RESTRICT,
    suite_version   integer NOT NULL,
    -- The cases it runs, fixed when it starts, and their digest.
    case_ids        bigint[] NOT NULL CHECK (cardinality(case_ids) BETWEEN 1 AND 1000),
    case_set        text NOT NULL,
    baseline        text NOT NULL,
    candidate       text NOT NULL,
    overrides       jsonb NOT NULL CHECK (octet_length(overrides::text) <= 200000),
    -- The configured model's name, and a digest of its kind, URL and id.
    model           text NOT NULL,
    binding         text NOT NULL,
    grader_version  integer NOT NULL,
    repeats         integer NOT NULL CHECK (repeats BETWEEN 1 AND 10),
    mode            text NOT NULL CHECK (mode IN ('improve', 'hold')),
    budget_tokens   bigint NOT NULL CHECK (budget_tokens > 0),
    estimate_tokens bigint NOT NULL CHECK (estimate_tokens >= 0),
    started_by      uuid NOT NULL REFERENCES users (id) ON DELETE RESTRICT,
    state           text NOT NULL DEFAULT 'queued'
                    CHECK (state IN ('queued', 'running', 'passed', 'failed', 'stopped')),
    lease_owner     text,
    lease_expires_at timestamptz,
    verdict         jsonb,
    reason          text CHECK (reason IS NULL OR length(reason) <= 2000),
    created_at      timestamptz NOT NULL DEFAULT clock_timestamp(),
    finished_at     timestamptz,
    CHECK ((state IN ('passed', 'failed', 'stopped')) = (finished_at IS NOT NULL))
);

CREATE INDEX eval_runs_open ON eval_runs (created_at) WHERE state IN ('queued', 'running');
CREATE INDEX eval_runs_suite ON eval_runs (suite_id, created_at);

CREATE TABLE eval_results (
    run_id     uuid NOT NULL REFERENCES eval_runs (id) ON DELETE RESTRICT,
    case_id    bigint NOT NULL REFERENCES eval_cases (id) ON DELETE RESTRICT,
    arm        text NOT NULL CHECK (arm IN ('baseline', 'replica', 'candidate')),
    repeat     integer NOT NULL CHECK (repeat >= 0),
    -- NULL: the provider failed twice, so the call has no verdict.
    pass       boolean,
    reason     text CHECK (reason IS NULL OR length(reason) <= 500),
    model_call bigint REFERENCES model_calls (id) ON DELETE RESTRICT,
    PRIMARY KEY (run_id, case_id, arm, repeat)
);

CREATE TRIGGER eval_results_append_only BEFORE UPDATE OR DELETE ON eval_results
    FOR EACH ROW EXECUTE FUNCTION threads_append_only();
CREATE TRIGGER eval_results_no_truncate BEFORE TRUNCATE ON eval_results
    FOR EACH STATEMENT EXECUTE FUNCTION threads_append_only();

-- An eval run's model calls are on the ledger, against the case's thread
-- and the person who started the run.
ALTER TABLE model_calls DROP CONSTRAINT model_calls_purpose_check;
ALTER TABLE model_calls ADD CONSTRAINT model_calls_purpose_check
    CHECK (purpose IN ('turn', 'compress', 'gateway', 'eval'));

INSERT INTO redaction_stores
    (table_name, key_columns, key_types, text_columns, text_types, thread_column)
VALUES
    ('eval_cases', '{id}', '{bigint}', '{grader,replies}', '{jsonb,jsonb}', 'thread_id'),
    ('eval_runs', '{id}', '{uuid}', '{overrides}', '{jsonb}', NULL);
