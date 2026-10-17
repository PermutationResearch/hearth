-- Threads piece 5: a task graph per machine (docs/plans/slice-threads.md
-- T-D11). Tasks outlive the threads that made them; readiness is computed
-- when read, from the links, and never stored. Links are fixed when a task
-- is created (it can only be blocked by, or be a child of, tasks that already
-- exist), so the graph has no cycles.

CREATE TABLE machine_tasks (
    id                 bigserial PRIMARY KEY,
    machine_id         uuid NOT NULL,
    team_id            uuid NOT NULL REFERENCES teams(id) ON DELETE RESTRICT,
    title              text NOT NULL CHECK (length(title) BETWEEN 1 AND 200),
    detail             text NOT NULL DEFAULT '' CHECK (length(detail) <= 4000),
    parent_id          bigint REFERENCES machine_tasks(id) ON DELETE RESTRICT,
    status             text NOT NULL DEFAULT 'open' CHECK (status IN ('open', 'done', 'dropped')),
    -- The thread working on it; a person may release it.
    claimed_by         uuid REFERENCES threads(id) ON DELETE RESTRICT,
    claimed_at         timestamptz,
    note               text CHECK (note IS NULL OR length(note) BETWEEN 1 AND 2000),
    created_by_thread  uuid REFERENCES threads(id) ON DELETE RESTRICT,
    closed_by_thread   uuid REFERENCES threads(id) ON DELETE RESTRICT,
    created_at         timestamptz NOT NULL DEFAULT clock_timestamp(),
    closed_at          timestamptz,
    CHECK ((claimed_by IS NULL) = (claimed_at IS NULL)),
    CHECK ((status = 'open') = (closed_at IS NULL)),
    CHECK (status = 'open' OR note IS NOT NULL)
);

CREATE INDEX machine_tasks_open ON machine_tasks (machine_id, id) WHERE status = 'open';

CREATE TABLE task_links (
    task_id     bigint NOT NULL REFERENCES machine_tasks(id) ON DELETE RESTRICT,
    blocked_by  bigint NOT NULL REFERENCES machine_tasks(id) ON DELETE RESTRICT,
    PRIMARY KEY (task_id, blocked_by),
    -- Blockers are older than what they block: no cycles.
    CHECK (blocked_by < task_id)
);

CREATE TABLE task_events (
    id          bigserial PRIMARY KEY,
    task_id     bigint NOT NULL REFERENCES machine_tasks(id) ON DELETE RESTRICT,
    at          timestamptz NOT NULL DEFAULT clock_timestamp(),
    kind        text NOT NULL CHECK (kind IN ('created', 'claimed', 'released', 'closed')),
    thread_id   uuid,
    actor_user  uuid,
    detail      jsonb NOT NULL DEFAULT '{}'
);

CREATE INDEX task_events_task ON task_events (task_id, id);

-- A task's identity and links never change; once closed it stays closed.
CREATE FUNCTION machine_tasks_rules() RETURNS trigger
LANGUAGE plpgsql AS $$
BEGIN
    IF (NEW.id, NEW.machine_id, NEW.team_id, NEW.title, NEW.detail, NEW.parent_id,
        NEW.created_by_thread, NEW.created_at)
       IS DISTINCT FROM
       (OLD.id, OLD.machine_id, OLD.team_id, OLD.title, OLD.detail, OLD.parent_id,
        OLD.created_by_thread, OLD.created_at) THEN
        RAISE EXCEPTION 'a task only changes its claim and status';
    END IF;
    IF OLD.status <> 'open' THEN
        RAISE EXCEPTION 'task % is closed', OLD.id;
    END IF;
    RETURN NEW;
END
$$;

CREATE TRIGGER machine_tasks_rules BEFORE UPDATE ON machine_tasks
    FOR EACH ROW EXECUTE FUNCTION machine_tasks_rules();
CREATE TRIGGER machine_tasks_no_delete BEFORE DELETE ON machine_tasks
    FOR EACH ROW EXECUTE FUNCTION threads_append_only();
CREATE TRIGGER task_links_append_only BEFORE UPDATE OR DELETE ON task_links
    FOR EACH ROW EXECUTE FUNCTION threads_append_only();
CREATE TRIGGER task_events_append_only BEFORE UPDATE OR DELETE ON task_events
    FOR EACH ROW EXECUTE FUNCTION threads_append_only();
CREATE TRIGGER task_tables_no_truncate BEFORE TRUNCATE ON machine_tasks
    FOR EACH STATEMENT EXECUTE FUNCTION threads_append_only();
CREATE TRIGGER task_links_no_truncate BEFORE TRUNCATE ON task_links
    FOR EACH STATEMENT EXECUTE FUNCTION threads_append_only();
CREATE TRIGGER task_events_no_truncate BEFORE TRUNCATE ON task_events
    FOR EACH STATEMENT EXECUTE FUNCTION threads_append_only();

-- Links stay inside one machine's graph.
CREATE FUNCTION task_links_same_machine() RETURNS trigger
LANGUAGE plpgsql AS $$
BEGIN
    IF (SELECT machine_id FROM machine_tasks WHERE id = NEW.task_id)
       IS DISTINCT FROM (SELECT machine_id FROM machine_tasks WHERE id = NEW.blocked_by) THEN
        RAISE EXCEPTION 'task % and its blocker % are on different machines', NEW.task_id, NEW.blocked_by;
    END IF;
    RETURN NEW;
END
$$;

CREATE TRIGGER task_links_same_machine BEFORE INSERT ON task_links
    FOR EACH ROW EXECUTE FUNCTION task_links_same_machine();

-- A parent is a task of the same machine, made before its child.
CREATE FUNCTION machine_tasks_parent() RETURNS trigger
LANGUAGE plpgsql AS $$
BEGIN
    IF NEW.parent_id IS NOT NULL AND (
        NEW.parent_id >= NEW.id
        OR (SELECT machine_id FROM machine_tasks WHERE id = NEW.parent_id) IS DISTINCT FROM NEW.machine_id
    ) THEN
        RAISE EXCEPTION 'task % cannot have % as its parent', NEW.id, NEW.parent_id;
    END IF;
    RETURN NEW;
END
$$;

CREATE TRIGGER machine_tasks_parent BEFORE INSERT ON machine_tasks
    FOR EACH ROW EXECUTE FUNCTION machine_tasks_parent();
