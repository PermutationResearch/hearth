-- Threads: the built-in agent's conversations (docs/plans/slice-threads.md).
--
-- A thread belongs to a machine, but keeps only its id (no foreign key), as
-- audit rows do: the history must outlive the machine. A thread whose
-- machine is gone cannot run, and is still readable by the team's admins.
--
-- thread_events is the journal clients replay; its seq is the AHP serverSeq.
-- The OptChat memory (log, insert-only nodes, the stored view) is separate:
-- it is what the model sees, the journal is what people see.
-- model_calls is the token ledger.

CREATE TABLE threads (
    id                uuid PRIMARY KEY,
    team_id           uuid NOT NULL REFERENCES teams(id) ON DELETE RESTRICT,
    machine_id        uuid NOT NULL,
    started_by        uuid NOT NULL REFERENCES users(id) ON DELETE RESTRICT,
    parent_thread_id  uuid REFERENCES threads(id) ON DELETE RESTRICT,
    depth             integer NOT NULL DEFAULT 0 CHECK (depth BETWEEN 0 AND 8),
    title             text NOT NULL CHECK (length(title) BETWEEN 1 AND 200),
    model             text NOT NULL,
    mode              text NOT NULL DEFAULT 'ask' CHECK (mode IN ('ask', 'auto')),
    state             text NOT NULL DEFAULT 'idle'
                      CHECK (state IN ('idle', 'running', 'waiting_approval', 'waiting_budget',
                                       'paused_access', 'failed', 'stopped')),
    token_budget      bigint CHECK (token_budget IS NULL OR token_budget > 0),
    tokens_used       bigint NOT NULL DEFAULT 0 CHECK (tokens_used >= 0),
    profile_digest    text NOT NULL,
    lease_owner       text,
    lease_expires_at  timestamptz,
    created_at        timestamptz NOT NULL DEFAULT clock_timestamp(),
    updated_at        timestamptz NOT NULL DEFAULT clock_timestamp(),
    CHECK ((lease_owner IS NULL) = (lease_expires_at IS NULL))
);

CREATE INDEX threads_machine ON threads (machine_id, updated_at DESC);
CREATE INDEX threads_running ON threads (lease_expires_at) WHERE state = 'running';

CREATE TABLE thread_events (
    thread_id   uuid NOT NULL REFERENCES threads(id) ON DELETE RESTRICT,
    seq         bigint NOT NULL CHECK (seq >= 1),
    at          timestamptz NOT NULL DEFAULT clock_timestamp(),
    actor_kind  text NOT NULL CHECK (actor_kind IN ('user', 'agent', 'system')),
    actor_user  uuid,
    kind        text NOT NULL,
    payload     jsonb NOT NULL DEFAULT '{}',
    PRIMARY KEY (thread_id, seq),
    CHECK ((actor_kind = 'user') = (actor_user IS NOT NULL))
);

-- Dense from 1: each event is exactly one after the thread's last.
CREATE FUNCTION thread_events_dense() RETURNS trigger
LANGUAGE plpgsql AS $$
DECLARE
    last bigint;
BEGIN
    SELECT max(seq) INTO last FROM thread_events WHERE thread_id = NEW.thread_id;
    IF NEW.seq <> coalesce(last, 0) + 1 THEN
        RAISE EXCEPTION 'thread_events must be dense: got % after %', NEW.seq, coalesce(last, 0);
    END IF;
    RETURN NEW;
END
$$;

CREATE TRIGGER thread_events_dense BEFORE INSERT ON thread_events
    FOR EACH ROW EXECUTE FUNCTION thread_events_dense();

CREATE TABLE thread_memory_log (
    thread_id  uuid NOT NULL REFERENCES threads(id) ON DELETE RESTRICT,
    seq        bigint NOT NULL CHECK (seq >= 0),
    kind       text NOT NULL CHECK (kind IN ('user', 'talk', 'tool')),
    text       text NOT NULL,
    at         bigint NOT NULL,
    PRIMARY KEY (thread_id, seq)
);

CREATE FUNCTION thread_memory_log_dense() RETURNS trigger
LANGUAGE plpgsql AS $$
DECLARE
    last bigint;
BEGIN
    SELECT max(seq) INTO last FROM thread_memory_log WHERE thread_id = NEW.thread_id;
    IF NEW.seq <> coalesce(last, -1) + 1 THEN
        RAISE EXCEPTION 'thread_memory_log must be dense: got % after %', NEW.seq, coalesce(last, -1);
    END IF;
    RETURN NEW;
END
$$;

CREATE TRIGGER thread_memory_log_dense BEFORE INSERT ON thread_memory_log
    FOR EACH ROW EXECUTE FUNCTION thread_memory_log_dense();

CREATE TABLE thread_memory_nodes (
    thread_id  uuid NOT NULL REFERENCES threads(id) ON DELETE RESTRICT,
    level      integer NOT NULL CHECK (level BETWEEN 0 AND 62),
    idx        bigint NOT NULL CHECK (idx >= 0),
    text       text NOT NULL,
    oldest_at  bigint NOT NULL,
    source     text NOT NULL CHECK (source IN ('verbatim', 'compressor', 'fallback')),
    PRIMARY KEY (thread_id, level, idx)
);

-- The view as it was, so a reload never re-folds it (T-D3).
CREATE TABLE thread_memory_view (
    thread_id   uuid PRIMARY KEY REFERENCES threads(id) ON DELETE RESTRICT,
    parts       jsonb NOT NULL,
    target      integer,
    updated_at  timestamptz NOT NULL DEFAULT clock_timestamp()
);

-- The ledger: one row per model call, written before the call (outcome
-- NULL) and finished once. A call that never finished (the control plane
-- stopped) is marked 'abandoned' on the next start.
CREATE TABLE model_calls (
    id                  bigserial PRIMARY KEY,
    started_at          timestamptz NOT NULL DEFAULT clock_timestamp(),
    finished_at         timestamptz,
    thread_id           uuid NOT NULL REFERENCES threads(id) ON DELETE RESTRICT,
    team_id             uuid NOT NULL,
    machine_id          uuid NOT NULL,
    user_id             uuid NOT NULL,
    purpose             text NOT NULL CHECK (purpose IN ('turn', 'compress')),
    model               text NOT NULL,
    owner               text NOT NULL,
    outcome             text CHECK (outcome IN ('ok', 'error', 'cancelled', 'abandoned')),
    input_tokens        bigint,
    output_tokens       bigint,
    cache_read_tokens   bigint,
    cache_write_tokens  bigint,
    cost_micros         bigint,
    error               text,
    CHECK ((outcome IS NULL) = (finished_at IS NULL))
);

CREATE INDEX model_calls_thread ON model_calls (thread_id, id);
CREATE INDEX model_calls_unfinished ON model_calls (owner) WHERE outcome IS NULL;

-- Append-only: thread_events, the memory log and its nodes never change;
-- a ledger row changes once, from unfinished to finished.
CREATE FUNCTION threads_append_only() RETURNS trigger
LANGUAGE plpgsql AS $$
BEGIN
    RAISE EXCEPTION '% is append-only', TG_TABLE_NAME;
END
$$;

CREATE TRIGGER thread_events_append_only BEFORE UPDATE OR DELETE ON thread_events
    FOR EACH ROW EXECUTE FUNCTION threads_append_only();
CREATE TRIGGER thread_memory_log_append_only BEFORE UPDATE OR DELETE ON thread_memory_log
    FOR EACH ROW EXECUTE FUNCTION threads_append_only();
CREATE TRIGGER thread_memory_nodes_append_only BEFORE UPDATE OR DELETE ON thread_memory_nodes
    FOR EACH ROW EXECUTE FUNCTION threads_append_only();
CREATE TRIGGER model_calls_no_delete BEFORE DELETE ON model_calls
    FOR EACH ROW EXECUTE FUNCTION threads_append_only();

CREATE FUNCTION model_calls_finish_once() RETURNS trigger
LANGUAGE plpgsql AS $$
BEGIN
    IF OLD.outcome IS NOT NULL THEN
        RAISE EXCEPTION 'model_calls row % is already finished', OLD.id;
    END IF;
    IF (NEW.id, NEW.started_at, NEW.thread_id, NEW.team_id, NEW.machine_id, NEW.user_id,
        NEW.purpose, NEW.model, NEW.owner)
       IS DISTINCT FROM
       (OLD.id, OLD.started_at, OLD.thread_id, OLD.team_id, OLD.machine_id, OLD.user_id,
        OLD.purpose, OLD.model, OLD.owner) THEN
        RAISE EXCEPTION 'model_calls row % may only be finished', OLD.id;
    END IF;
    RETURN NEW;
END
$$;

CREATE TRIGGER model_calls_finish_once BEFORE UPDATE ON model_calls
    FOR EACH ROW EXECUTE FUNCTION model_calls_finish_once();

CREATE TRIGGER thread_tables_no_truncate BEFORE TRUNCATE ON thread_events
    FOR EACH STATEMENT EXECUTE FUNCTION threads_append_only();
CREATE TRIGGER thread_memory_log_no_truncate BEFORE TRUNCATE ON thread_memory_log
    FOR EACH STATEMENT EXECUTE FUNCTION threads_append_only();
CREATE TRIGGER thread_memory_nodes_no_truncate BEFORE TRUNCATE ON thread_memory_nodes
    FOR EACH STATEMENT EXECUTE FUNCTION threads_append_only();
CREATE TRIGGER model_calls_no_truncate BEFORE TRUNCATE ON model_calls
    FOR EACH STATEMENT EXECUTE FUNCTION threads_append_only();
