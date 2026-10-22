-- Loops (docs/plans/loops.md, phase 1): one prompt, a fresh thread each
-- time, until a command on the machine passes. Each iteration is an
-- ordinary thread that knows its loop and its number; the loop moves on
-- from the routines tick once an iteration's thread has ended.

CREATE TABLE loops (
    id                 uuid PRIMARY KEY,
    team_id            uuid NOT NULL REFERENCES teams (id) ON DELETE RESTRICT,
    -- Like a routine's: the loop outlives a deleted machine.
    machine_id         uuid NOT NULL,
    started_by         uuid NOT NULL REFERENCES users (id) ON DELETE RESTRICT,
    workdir            text NOT NULL CHECK (workdir = '~' OR workdir LIKE '~/%' OR workdir LIKE '/%'),
    prompt             text NOT NULL CHECK (length(prompt) BETWEEN 1 AND 20000),
    -- Run on the machine after each iteration; exit status 0 ends the loop.
    exit               text NOT NULL CHECK (length(exit) BETWEEN 1 AND 4096),
    verify             text CHECK (verify IS NULL OR length(verify) BETWEEN 1 AND 4096),
    max_iterations     integer NOT NULL CHECK (max_iterations BETWEEN 1 AND 100),
    token_budget       bigint NOT NULL CHECK (token_budget > 0),
    no_progress_after  integer NOT NULL CHECK (no_progress_after BETWEEN 1 AND 100),
    carry_exit_output  boolean NOT NULL,
    mode               text NOT NULL CHECK (mode IN ('ask', 'auto')),
    model              text,
    state              text NOT NULL DEFAULT 'running' CHECK (state IN
                           ('running', 'paused', 'stopping', 'passed', 'exhausted', 'stalled',
                            'stopped', 'failed')),
    -- Why it paused or ended, in words.
    reason             text CHECK (reason IS NULL OR length(reason) <= 2000),
    -- A runner checking the loop's last iteration holds it until then.
    checking_until     timestamptz,
    created_at         timestamptz NOT NULL DEFAULT clock_timestamp(),
    ended_at           timestamptz,
    CHECK ((state IN ('passed', 'exhausted', 'stalled', 'stopped', 'failed')) = (ended_at IS NOT NULL))
);

CREATE INDEX loops_machine ON loops (machine_id, created_at DESC);
CREATE INDEX loops_open ON loops (id) WHERE ended_at IS NULL;

-- The only moves a loop makes, and it keeps its prompt and checks: a
-- change is a new loop. A redaction may still replace their text.
CREATE FUNCTION loops_rules() RETURNS trigger
LANGUAGE plpgsql AS $$
BEGIN
    IF (NEW.id, NEW.team_id, NEW.machine_id, NEW.started_by, NEW.workdir, NEW.prompt, NEW.exit,
        NEW.verify, NEW.max_iterations, NEW.token_budget, NEW.no_progress_after,
        NEW.carry_exit_output, NEW.mode, NEW.model, NEW.created_at)
       IS DISTINCT FROM
       (OLD.id, OLD.team_id, OLD.machine_id, OLD.started_by, OLD.workdir, OLD.prompt, OLD.exit,
        OLD.verify, OLD.max_iterations, OLD.token_budget, OLD.no_progress_after,
        OLD.carry_exit_output, OLD.mode, OLD.model, OLD.created_at) THEN
        RAISE EXCEPTION 'a loop keeps its prompt and checks: start another loop';
    END IF;
    IF NEW.state IS DISTINCT FROM OLD.state AND NOT (
        (OLD.state = 'running' AND NEW.state IN
            ('paused', 'stopping', 'passed', 'exhausted', 'stalled', 'stopped', 'failed'))
     OR (OLD.state = 'paused' AND NEW.state IN ('running', 'stopping', 'passed', 'stopped', 'failed'))
     OR (OLD.state = 'stopping' AND NEW.state IN ('passed', 'stopped', 'failed'))) THEN
        RAISE EXCEPTION 'a loop does not go from % to %', OLD.state, NEW.state;
    END IF;
    IF OLD.ended_at IS NOT NULL AND NEW.ended_at IS DISTINCT FROM OLD.ended_at THEN
        RAISE EXCEPTION 'loop % has ended', OLD.id;
    END IF;
    RETURN NEW;
END
$$;

CREATE TRIGGER loops_rules BEFORE UPDATE ON loops FOR EACH ROW
    WHEN (NOT redaction_permits('loops', to_jsonb(OLD), to_jsonb(NEW)))
    EXECUTE FUNCTION loops_rules();
CREATE TRIGGER loops_no_delete BEFORE DELETE ON loops
    FOR EACH ROW EXECUTE FUNCTION threads_append_only();
CREATE TRIGGER loops_no_truncate BEFORE TRUNCATE ON loops
    FOR EACH STATEMENT EXECUTE FUNCTION threads_append_only();

-- An iteration's thread: it knows its loop and its number, both fixed. Two
-- runners can never start the same iteration twice.
ALTER TABLE threads ADD COLUMN loop_id uuid REFERENCES loops (id) ON DELETE RESTRICT;
ALTER TABLE threads ADD COLUMN loop_iteration integer;
ALTER TABLE threads ADD CONSTRAINT threads_loop_shape CHECK (
    (loop_id IS NULL) = (loop_iteration IS NULL)
    AND (loop_id IS NULL OR (loop_iteration >= 1 AND parent_thread_id IS NULL
                             AND predecessor_thread_id IS NULL)));
CREATE UNIQUE INDEX threads_loop_iteration ON threads (loop_id, loop_iteration)
    WHERE loop_id IS NOT NULL;

CREATE OR REPLACE FUNCTION hearth_immutable_provider_binding() RETURNS trigger LANGUAGE plpgsql AS $$
BEGIN
    IF NEW.provider IS DISTINCT FROM OLD.provider
       OR NEW.provider_binding IS DISTINCT FROM OLD.provider_binding
       OR NEW.model IS DISTINCT FROM OLD.model THEN
        RAISE EXCEPTION 'thread provider binding and model route are immutable; create a new thread';
    END IF;
    IF NEW.predecessor_thread_id IS DISTINCT FROM OLD.predecessor_thread_id THEN
        RAISE EXCEPTION 'a thread''s predecessor is fixed when the thread is created';
    END IF;
    IF (NEW.loop_id, NEW.loop_iteration) IS DISTINCT FROM (OLD.loop_id, OLD.loop_iteration) THEN
        RAISE EXCEPTION 'a thread''s loop is fixed when the thread is created';
    END IF;
    RETURN NEW;
END;
$$;

-- What each iteration came to, written once, after its thread ended and
-- the exit check ran.
CREATE TABLE loop_iterations (
    loop_id      uuid NOT NULL REFERENCES loops (id) ON DELETE RESTRICT,
    number       integer NOT NULL CHECK (number >= 1),
    thread_id    uuid NOT NULL UNIQUE REFERENCES threads (id) ON DELETE RESTRICT,
    -- The thread's state when it ended.
    outcome      text NOT NULL,
    -- NULL when the check was cut off or killed.
    exit_status  integer,
    -- The first 2,000 characters of the check's output.
    output       text NOT NULL CHECK (length(output) <= 2000),
    tokens       bigint NOT NULL CHECK (tokens >= 0),
    -- SHA-256 of the workdir's state: equal digests mean no progress.
    digest       text NOT NULL CHECK (digest ~ '^[0-9a-f]{64}$'),
    started_at   timestamptz NOT NULL,
    ended_at     timestamptz NOT NULL DEFAULT clock_timestamp(),
    PRIMARY KEY (loop_id, number)
);

CREATE TRIGGER loop_iterations_append_only BEFORE DELETE ON loop_iterations
    FOR EACH ROW EXECUTE FUNCTION threads_append_only();
CREATE TRIGGER loop_iterations_append_only_update BEFORE UPDATE ON loop_iterations FOR EACH ROW
    WHEN (NOT redaction_permits('loop_iterations', to_jsonb(OLD), to_jsonb(NEW)))
    EXECUTE FUNCTION threads_append_only();
CREATE TRIGGER loop_iterations_no_truncate BEFORE TRUNCATE ON loop_iterations
    FOR EACH STATEMENT EXECUTE FUNCTION threads_append_only();

-- A loop's prompt and checks, why it ended, and the checks' output are
-- text: historical redaction covers them. Iteration threads are threads.
INSERT INTO redaction_stores
    (table_name, key_columns, key_types, text_columns, text_types, thread_column)
VALUES
    ('loops', '{id}', '{uuid}', '{prompt,exit,verify,reason}', '{text,text,text,text}', NULL),
    ('loop_iterations', '{loop_id,number}', '{uuid,integer}', '{output}', '{text}', 'thread_id');
