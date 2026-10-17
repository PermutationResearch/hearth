-- Threads piece 3: tools in the machine, approvals, papercuts
-- (docs/plans/slice-threads.md T-D2, T-D4, T-D12).

-- Work inside the machine runs without asking by default (T-D4, revised).
ALTER TABLE threads ALTER COLUMN mode SET DEFAULT 'auto';
-- Where tools run, and the command that says the work is done (optional).
ALTER TABLE threads ADD COLUMN workdir text NOT NULL DEFAULT '/root'
    CHECK (workdir LIKE '/%' AND length(workdir) <= 1024);
ALTER TABLE threads ADD COLUMN verify text
    CHECK (verify IS NULL OR length(verify) BETWEEN 1 AND 4096);

-- One row per tool call the model asked for. Calls of one model reply share
-- run_seq (the seq of the run's turn.started) and keep their order in
-- position. The state only moves forward (trigger below).
CREATE TABLE thread_tool_calls (
    thread_id    uuid NOT NULL REFERENCES threads(id) ON DELETE RESTRICT,
    call_id      text NOT NULL CHECK (length(call_id) BETWEEN 1 AND 200),
    run_seq      bigint NOT NULL,
    reply_seq    bigint NOT NULL,
    position     integer NOT NULL CHECK (position >= 0),
    tool         text NOT NULL,
    arguments    jsonb NOT NULL,
    class        text NOT NULL CHECK (class IN ('inside', 'outside')),
    state        text NOT NULL DEFAULT 'proposed'
                 CHECK (state IN ('proposed', 'pending_approval', 'approved', 'denied', 'running',
                                  'done', 'failed', 'uncertain', 'cancelled')),
    decided_by   uuid REFERENCES users(id) ON DELETE RESTRICT,
    decided_at   timestamptz,
    created_at   timestamptz NOT NULL DEFAULT clock_timestamp(),
    started_at   timestamptz,
    finished_at  timestamptz,
    PRIMARY KEY (thread_id, call_id)
);

CREATE INDEX thread_tool_calls_open ON thread_tool_calls (thread_id, reply_seq, position)
    WHERE state IN ('proposed', 'pending_approval', 'approved', 'running');

CREATE FUNCTION thread_tool_calls_forward() RETURNS trigger
LANGUAGE plpgsql AS $$
BEGIN
    IF (NEW.thread_id, NEW.call_id, NEW.run_seq, NEW.reply_seq, NEW.position, NEW.tool,
        NEW.arguments, NEW.class, NEW.created_at)
       IS DISTINCT FROM
       (OLD.thread_id, OLD.call_id, OLD.run_seq, OLD.reply_seq, OLD.position, OLD.tool,
        OLD.arguments, OLD.class, OLD.created_at) THEN
        RAISE EXCEPTION 'a tool call only changes its state';
    END IF;
    IF NEW.state = OLD.state THEN
        RETURN NEW;
    END IF;
    IF NOT (
        (OLD.state = 'proposed' AND NEW.state IN ('pending_approval', 'running', 'failed', 'cancelled'))
        OR (OLD.state = 'pending_approval' AND NEW.state IN ('approved', 'denied', 'cancelled'))
        OR (OLD.state = 'approved' AND NEW.state IN ('running', 'cancelled'))
        OR (OLD.state = 'running' AND NEW.state IN ('done', 'failed', 'uncertain', 'cancelled'))
    ) THEN
        RAISE EXCEPTION 'tool call % cannot go from % to %', OLD.call_id, OLD.state, NEW.state;
    END IF;
    RETURN NEW;
END
$$;

CREATE TRIGGER thread_tool_calls_forward BEFORE UPDATE ON thread_tool_calls
    FOR EACH ROW EXECUTE FUNCTION thread_tool_calls_forward();
CREATE TRIGGER thread_tool_calls_no_delete BEFORE DELETE ON thread_tool_calls
    FOR EACH ROW EXECUTE FUNCTION threads_append_only();

-- Papercuts (T-D12): friction, deduplicated per team by kind and a
-- normalized summary; every sighting is an append-only occurrence.
CREATE TABLE papercuts (
    id               bigserial PRIMARY KEY,
    team_id          uuid NOT NULL REFERENCES teams(id) ON DELETE RESTRICT,
    kind             text NOT NULL CHECK (length(kind) BETWEEN 1 AND 64),
    category         text NOT NULL
                     CHECK (category IN ('tool', 'environment', 'docs', 'access', 'model', 'other')),
    summary          text NOT NULL CHECK (length(summary) BETWEEN 1 AND 500),
    fingerprint      text NOT NULL,
    occurrences      bigint NOT NULL DEFAULT 1 CHECK (occurrences >= 1),
    reopened         integer NOT NULL DEFAULT 0,
    first_seen       timestamptz NOT NULL DEFAULT clock_timestamp(),
    last_seen        timestamptz NOT NULL DEFAULT clock_timestamp(),
    resolved_at      timestamptz,
    resolved_by      uuid REFERENCES users(id) ON DELETE RESTRICT,
    resolution_note  text,
    UNIQUE (team_id, kind, fingerprint),
    CHECK ((resolved_at IS NULL) = (resolved_by IS NULL)),
    CHECK ((resolved_at IS NULL) = (resolution_note IS NULL))
);

CREATE TABLE papercut_occurrences (
    id           bigserial PRIMARY KEY,
    papercut_id  bigint NOT NULL REFERENCES papercuts(id) ON DELETE RESTRICT,
    at           timestamptz NOT NULL DEFAULT clock_timestamp(),
    thread_id    uuid,
    machine_id   uuid,
    seq          bigint,
    by_agent     boolean NOT NULL,
    detail       text NOT NULL DEFAULT '' CHECK (length(detail) <= 2000)
);

CREATE INDEX papercut_occurrences_papercut ON papercut_occurrences (papercut_id, id DESC);

CREATE TRIGGER papercut_occurrences_append_only BEFORE UPDATE OR DELETE ON papercut_occurrences
    FOR EACH ROW EXECUTE FUNCTION threads_append_only();
CREATE TRIGGER papercut_occurrences_no_truncate BEFORE TRUNCATE ON papercut_occurrences
    FOR EACH STATEMENT EXECUTE FUNCTION threads_append_only();
