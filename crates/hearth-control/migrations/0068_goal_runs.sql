-- Goal runs, phase 2 (docs/plans/boards-and-goal-waves.md): waves started
-- from goals a person accepted, with a review thread proposing the next goal.
--
-- A run owns one board. Its goals, decisions and reports are posts on that
-- board, in its hash chain. Every wave starts from a `goal` post that a
-- person's `decision` post accepted, and its tokens were reserved from the
-- board's budget in the decision's own transaction (the board's row lock).
-- A review thread can propose a goal and nothing more: a trigger refuses to
-- record a wave that no person's decision accepted.

CREATE TABLE goal_runs (
    id             uuid PRIMARY KEY,
    team_id        uuid NOT NULL REFERENCES teams (id) ON DELETE RESTRICT,
    machine_id     uuid NOT NULL REFERENCES machines (id) ON DELETE RESTRICT,
    board_id       uuid NOT NULL UNIQUE REFERENCES boards (id) ON DELETE RESTRICT,
    started_by     uuid NOT NULL REFERENCES users (id) ON DELETE RESTRICT,
    -- Run on the machine after each wave; exit 0 ends the run as `passed`.
    exit           text NOT NULL CHECK (octet_length(exit) BETWEEN 1 AND 4096),
    verify         text CHECK (verify IS NULL OR octet_length(verify) BETWEEN 1 AND 4096),
    max_waves      integer NOT NULL CHECK (max_waves BETWEEN 1 AND 100),
    -- What every review thread is told, and the tokens each review may use.
    review         text NOT NULL CHECK (length(review) BETWEEN 1 AND 4000),
    review_tokens  bigint NOT NULL CHECK (review_tokens > 0),
    mode           text NOT NULL CHECK (mode IN ('ask', 'auto')),
    model          text,
    state          text NOT NULL DEFAULT 'waiting'
                   CHECK (state IN ('waiting', 'running', 'stopping', 'passed', 'exhausted',
                                    'stopped', 'failed')),
    -- What happens next: a wave starts or runs, a review starts or runs, or a
    -- person decides.
    stage          text NOT NULL DEFAULT 'decide' CHECK (stage IN ('wave', 'review', 'decide')),
    -- The number of the latest wave accepted.
    waves          integer NOT NULL DEFAULT 0 CHECK (waves >= 0 AND waves <= max_waves),
    -- The goal post an accepted wave starts from, and the tokens reserved
    -- for it or for the review; cleared once that thread exists.
    pending_goal   bigint,
    pending_tokens bigint CHECK (pending_tokens IS NULL OR pending_tokens > 0),
    reason         text CHECK (reason IS NULL OR length(reason) <= 2000),
    checking_until timestamptz,
    created_at     timestamptz NOT NULL DEFAULT clock_timestamp(),
    ended_at       timestamptz,
    CHECK ((state IN ('passed', 'exhausted', 'stopped', 'failed')) = (ended_at IS NOT NULL)),
    CHECK (pending_goal IS NULL OR stage = 'wave')
);

CREATE INDEX goal_runs_machine ON goal_runs (machine_id, created_at);
CREATE INDEX goal_runs_open ON goal_runs (created_at) WHERE ended_at IS NULL;

-- A run keeps what it was started with.
CREATE FUNCTION goal_runs_rules() RETURNS trigger
LANGUAGE plpgsql AS $$
BEGIN
    IF TG_OP = 'DELETE' THEN
        RAISE EXCEPTION 'a goal run is never deleted';
    END IF;
    IF (NEW.id, NEW.team_id, NEW.machine_id, NEW.board_id, NEW.started_by, NEW.exit, NEW.verify,
        NEW.max_waves, NEW.review_tokens, NEW.mode, NEW.model, NEW.created_at)
       IS DISTINCT FROM
       (OLD.id, OLD.team_id, OLD.machine_id, OLD.board_id, OLD.started_by, OLD.exit, OLD.verify,
        OLD.max_waves, OLD.review_tokens, OLD.mode, OLD.model, OLD.created_at)
       OR (NEW.review IS DISTINCT FROM OLD.review
           AND NOT redaction_permits('goal_runs', to_jsonb(OLD), to_jsonb(NEW))) THEN
        RAISE EXCEPTION 'a goal run keeps what it was started with';
    END IF;
    IF OLD.ended_at IS NOT NULL
       AND NOT redaction_permits('goal_runs', to_jsonb(OLD), to_jsonb(NEW)) THEN
        RAISE EXCEPTION 'goal run % has ended', OLD.id;
    END IF;
    RETURN NEW;
END
$$;

CREATE TRIGGER goal_runs_rules BEFORE UPDATE OR DELETE ON goal_runs
    FOR EACH ROW EXECUTE FUNCTION goal_runs_rules();
CREATE TRIGGER goal_runs_no_truncate BEFORE TRUNCATE ON goal_runs
    FOR EACH STATEMENT EXECUTE FUNCTION threads_append_only();

-- Which threads a run started: wave `wave`, and the review after it.
CREATE TABLE goal_threads (
    thread_id   uuid PRIMARY KEY REFERENCES threads (id) ON DELETE RESTRICT,
    goal_run_id uuid NOT NULL REFERENCES goal_runs (id) ON DELETE RESTRICT,
    wave        integer NOT NULL CHECK (wave >= 1),
    role        text NOT NULL CHECK (role IN ('wave', 'review')),
    -- The accepted goal a wave started from.
    goal_seq    bigint,
    UNIQUE (goal_run_id, wave, role),
    CHECK ((role = 'wave') = (goal_seq IS NOT NULL))
);

-- The second layer of the review's guard: a wave is recorded only from a
-- goal post of the run's board that a person's decision accepted.
CREATE FUNCTION goal_threads_accepted() RETURNS trigger
LANGUAGE plpgsql AS $$
BEGIN
    IF NEW.role = 'wave' AND NOT EXISTS (
        SELECT 1
          FROM goal_runs r
          JOIN board_posts g ON g.board_id = r.board_id AND g.seq = NEW.goal_seq AND g.kind = 'goal'
          JOIN board_posts d ON d.board_id = r.board_id AND d.kind = 'decision'
                            AND d.author_kind = 'user'
                            AND d.checks->>'accepted' = NEW.goal_seq::text
         WHERE r.id = NEW.goal_run_id) THEN
        RAISE EXCEPTION 'a wave starts only from a goal a person accepted'
            USING ERRCODE = 'check_violation';
    END IF;
    RETURN NEW;
END
$$;

CREATE TRIGGER goal_threads_accepted BEFORE INSERT ON goal_threads
    FOR EACH ROW EXECUTE FUNCTION goal_threads_accepted();
CREATE TRIGGER goal_threads_append_only BEFORE UPDATE OR DELETE ON goal_threads
    FOR EACH ROW EXECUTE FUNCTION threads_append_only();
CREATE TRIGGER goal_threads_no_truncate BEFORE TRUNCATE ON goal_threads
    FOR EACH STATEMENT EXECUTE FUNCTION threads_append_only();

-- A run's review instructions and why it ended are text: historical
-- redaction covers them. Its goals and reports are board posts, already
-- covered.
INSERT INTO redaction_stores
    (table_name, key_columns, key_types, text_columns, text_types, thread_column)
VALUES
    ('goal_runs', '{id}', '{uuid}', '{review,reason}', '{text,text}', NULL);
