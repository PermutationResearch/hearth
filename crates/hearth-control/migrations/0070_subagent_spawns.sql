-- Subagents that wake their parent, and spawn requests that start a child
-- only once (docs/plans/thread-orchestration.md phase 1).
--
-- `spawn_agent` records every child here, in the transaction that creates
-- it. A `request_id` names the parent's request: a second spawn with the same
-- one finds this row instead of starting another child. A `wake` child wakes
-- its parent once: the parent's `agents.ready` event and `reported_seq` are
-- written in one transaction, under the parent's lock.

CREATE TABLE subagent_spawns (
    child_thread_id  uuid PRIMARY KEY REFERENCES threads (id) ON DELETE RESTRICT,
    parent_thread_id uuid NOT NULL REFERENCES threads (id) ON DELETE RESTRICT,
    request_id       text CHECK (request_id IS NULL OR length(request_id) BETWEEN 1 AND 200),
    wake             boolean NOT NULL,
    -- The parent's `agents.ready` event that carried this child's report.
    reported_seq     bigint CHECK (reported_seq IS NULL OR wake),
    created_at       timestamptz NOT NULL DEFAULT clock_timestamp(),
    UNIQUE (parent_thread_id, request_id)
);

CREATE INDEX subagent_spawns_waking ON subagent_spawns (parent_thread_id)
    WHERE wake AND reported_seq IS NULL;

-- A spawn keeps what it was started with, and is reported at most once.
CREATE FUNCTION subagent_spawns_rules() RETURNS trigger
LANGUAGE plpgsql AS $$
BEGIN
    IF TG_OP = 'DELETE' THEN
        RAISE EXCEPTION 'a subagent spawn is never deleted';
    END IF;
    IF (NEW.child_thread_id, NEW.parent_thread_id, NEW.request_id, NEW.wake, NEW.created_at)
       IS DISTINCT FROM
       (OLD.child_thread_id, OLD.parent_thread_id, OLD.request_id, OLD.wake, OLD.created_at) THEN
        RAISE EXCEPTION 'a subagent spawn keeps what it was started with';
    END IF;
    IF OLD.reported_seq IS NOT NULL AND NEW.reported_seq IS DISTINCT FROM OLD.reported_seq THEN
        RAISE EXCEPTION 'subagent % has already been reported to its parent', OLD.child_thread_id;
    END IF;
    RETURN NEW;
END
$$;

CREATE TRIGGER subagent_spawns_rules BEFORE UPDATE OR DELETE ON subagent_spawns
    FOR EACH ROW EXECUTE FUNCTION subagent_spawns_rules();
CREATE TRIGGER subagent_spawns_no_truncate BEFORE TRUNCATE ON subagent_spawns
    FOR EACH STATEMENT EXECUTE FUNCTION threads_append_only();
