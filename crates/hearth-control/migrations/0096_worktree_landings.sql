-- Landing a subagent's worktree (docs/plans/agent-workflow.md, slice 1): a person
-- merges its branch into the branch its parent was on when the worktree was made.
-- target_ref is NULL for a worktree made before this, or from a detached HEAD;
-- neither can land.
ALTER TABLE machine_worktrees
    ADD COLUMN target_ref text CHECK (target_ref LIKE 'refs/heads/%');

CREATE OR REPLACE FUNCTION machine_worktrees_rules() RETURNS trigger
LANGUAGE plpgsql AS $$
BEGIN
    IF (NEW.id, NEW.machine_id, NEW.team_id, NEW.thread_id, NEW.repo, NEW.path, NEW.branch, NEW.base,
        NEW.created_at, NEW.target_ref)
       IS DISTINCT FROM
       (OLD.id, OLD.machine_id, OLD.team_id, OLD.thread_id, OLD.repo, OLD.path, OLD.branch, OLD.base,
        OLD.created_at, OLD.target_ref) THEN
        RAISE EXCEPTION 'a worktree record only gains its removal';
    END IF;
    IF OLD.removed_at IS NOT NULL THEN
        RAISE EXCEPTION 'worktree % was already removed', OLD.id;
    END IF;
    RETURN NEW;
END
$$;

-- One row per try. While one is live, both threads are held: every run start
-- refuses. 'reserved' lapses at reserved_until if its control plane stopped.
-- 'publishing' never lapses: the merge may have happened, so only observing the
-- branch settles it. The check is kept by digest, since commands can hold secrets.
CREATE TABLE worktree_landings (
    id             uuid PRIMARY KEY,
    worktree_id    bigint NOT NULL REFERENCES machine_worktrees(id) ON DELETE RESTRICT,
    child_thread   uuid NOT NULL REFERENCES threads(id) ON DELETE RESTRICT,
    parent_thread  uuid NOT NULL REFERENCES threads(id) ON DELETE RESTRICT,
    person         uuid NOT NULL REFERENCES users(id) ON DELETE RESTRICT,
    target_ref     text NOT NULL CHECK (target_ref LIKE 'refs/heads/%'),
    base           text NOT NULL CHECK (base ~ '^[0-9a-f]{40,64}$'),
    check_sha256   text NOT NULL CHECK (check_sha256 ~ '^[0-9a-f]{64}$'),
    state          text NOT NULL CHECK (state IN ('reserved', 'publishing', 'published', 'refused', 'lapsed')),
    reserved_until timestamptz NOT NULL,
    head           text CHECK (head ~ '^[0-9a-f]{40,64}$'),
    receipt        jsonb,
    evidence       jsonb,
    publishing_at  timestamptz,
    landed_commit  text CHECK (landed_commit ~ '^[0-9a-f]{40,64}$'),
    reason         text,
    created_at     timestamptz NOT NULL DEFAULT clock_timestamp(),
    finished_at    timestamptz,
    CHECK ((state = 'published') = (landed_commit IS NOT NULL)),
    CHECK ((state IN ('reserved', 'publishing')) = (finished_at IS NULL)),
    CHECK (state NOT IN ('publishing', 'published')
           OR (head IS NOT NULL AND receipt IS NOT NULL AND evidence IS NOT NULL AND publishing_at IS NOT NULL))
);
CREATE UNIQUE INDEX worktree_landings_live_child ON worktree_landings (child_thread)
    WHERE state IN ('reserved', 'publishing');
CREATE UNIQUE INDEX worktree_landings_live_parent ON worktree_landings (parent_thread)
    WHERE state IN ('reserved', 'publishing');
CREATE INDEX worktree_landings_worktree ON worktree_landings (worktree_id, created_at DESC);

CREATE FUNCTION worktree_landings_rules() RETURNS trigger
LANGUAGE plpgsql AS $$
BEGIN
    IF (NEW.id, NEW.worktree_id, NEW.child_thread, NEW.parent_thread, NEW.person, NEW.target_ref,
        NEW.base, NEW.check_sha256, NEW.created_at)
       IS DISTINCT FROM
       (OLD.id, OLD.worktree_id, OLD.child_thread, OLD.parent_thread, OLD.person, OLD.target_ref,
        OLD.base, OLD.check_sha256, OLD.created_at) THEN
        RAISE EXCEPTION 'a landing keeps what it was started with';
    END IF;
    IF NOT ((OLD.state = 'reserved' AND NEW.state IN ('reserved', 'publishing', 'refused', 'lapsed'))
         OR (OLD.state = 'publishing' AND NEW.state IN ('published', 'refused'))) THEN
        RAISE EXCEPTION 'a landing cannot go from % to %', OLD.state, NEW.state;
    END IF;
    RETURN NEW;
END
$$;
CREATE TRIGGER worktree_landings_rules BEFORE UPDATE ON worktree_landings
    FOR EACH ROW EXECUTE FUNCTION worktree_landings_rules();
CREATE TRIGGER worktree_landings_no_delete BEFORE DELETE ON worktree_landings
    FOR EACH ROW EXECUTE FUNCTION threads_append_only();
CREATE TRIGGER worktree_landings_no_truncate BEFORE TRUNCATE ON worktree_landings
    FOR EACH STATEMENT EXECUTE FUNCTION threads_append_only();
