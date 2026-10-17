-- Threads piece 7: the git worktrees subagents work in
-- (docs/plans/slice-threads.md T-D7, T-D14). One row per worktree Hearth
-- made; removing it records who and whether uncommitted changes were
-- discarded. The branch and its commits stay in the repository.

CREATE TABLE machine_worktrees (
    id           bigserial PRIMARY KEY,
    machine_id   uuid NOT NULL,
    team_id      uuid NOT NULL REFERENCES teams(id) ON DELETE RESTRICT,
    thread_id    uuid NOT NULL REFERENCES threads(id) ON DELETE RESTRICT,
    -- The repository's top level, the worktree's directory, its branch, and
    -- the commit it started from (the parent's HEAD at the time).
    repo         text NOT NULL CHECK (repo LIKE '/%'),
    path         text NOT NULL CHECK (path LIKE '/%'),
    branch       text NOT NULL CHECK (branch LIKE 'hearth/agent-%'),
    base         text NOT NULL CHECK (base ~ '^[0-9a-f]{7,64}$'),
    created_at   timestamptz NOT NULL DEFAULT clock_timestamp(),
    removed_at   timestamptz,
    removed_by   uuid REFERENCES users(id) ON DELETE RESTRICT,
    -- Uncommitted changes were discarded on removal.
    forced       boolean,
    UNIQUE (thread_id),
    CHECK ((removed_at IS NULL) = (removed_by IS NULL)),
    CHECK ((removed_at IS NULL) = (forced IS NULL))
);

CREATE INDEX machine_worktrees_machine ON machine_worktrees (machine_id, id) WHERE removed_at IS NULL;

-- Only the removal is ever written, and only once.
CREATE FUNCTION machine_worktrees_rules() RETURNS trigger
LANGUAGE plpgsql AS $$
BEGIN
    IF (NEW.id, NEW.machine_id, NEW.team_id, NEW.thread_id, NEW.repo, NEW.path, NEW.branch, NEW.base,
        NEW.created_at)
       IS DISTINCT FROM
       (OLD.id, OLD.machine_id, OLD.team_id, OLD.thread_id, OLD.repo, OLD.path, OLD.branch, OLD.base,
        OLD.created_at) THEN
        RAISE EXCEPTION 'a worktree record only gains its removal';
    END IF;
    IF OLD.removed_at IS NOT NULL THEN
        RAISE EXCEPTION 'worktree % was already removed', OLD.id;
    END IF;
    RETURN NEW;
END
$$;

CREATE TRIGGER machine_worktrees_rules BEFORE UPDATE ON machine_worktrees
    FOR EACH ROW EXECUTE FUNCTION machine_worktrees_rules();
CREATE TRIGGER machine_worktrees_no_delete BEFORE DELETE ON machine_worktrees
    FOR EACH ROW EXECUTE FUNCTION threads_append_only();
CREATE TRIGGER machine_worktrees_no_truncate BEFORE TRUNCATE ON machine_worktrees
    FOR EACH STATEMENT EXECUTE FUNCTION threads_append_only();
