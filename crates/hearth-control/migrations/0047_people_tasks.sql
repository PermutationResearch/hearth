-- People write tasks too (docs/plans/tasks-surface.md TS-D1): a task is
-- created by a thread or by a person, and a closed task was closed by one of
-- them. Its text and links still never change, and it stays closed.

ALTER TABLE machine_tasks
    ADD COLUMN created_by_user uuid REFERENCES users(id) ON DELETE RESTRICT,
    ADD COLUMN closed_by_user uuid REFERENCES users(id) ON DELETE RESTRICT,
    ADD CONSTRAINT machine_tasks_one_creator
        CHECK ((created_by_thread IS NULL) <> (created_by_user IS NULL)),
    ADD CONSTRAINT machine_tasks_one_closer
        CHECK (CASE WHEN status = 'open'
                    THEN closed_by_thread IS NULL AND closed_by_user IS NULL
                    ELSE (closed_by_thread IS NULL) <> (closed_by_user IS NULL)
               END);

-- `created_by_user` joins what never changes. `closed_by_user` is set once,
-- when the task closes; a closed task refuses every change after that.
CREATE OR REPLACE FUNCTION machine_tasks_rules() RETURNS trigger
LANGUAGE plpgsql AS $$
BEGIN
    IF (NEW.id, NEW.machine_id, NEW.team_id, NEW.title, NEW.detail, NEW.parent_id,
        NEW.created_by_thread, NEW.created_by_user, NEW.created_at)
       IS DISTINCT FROM
       (OLD.id, OLD.machine_id, OLD.team_id, OLD.title, OLD.detail, OLD.parent_id,
        OLD.created_by_thread, OLD.created_by_user, OLD.created_at) THEN
        RAISE EXCEPTION 'a task only changes its claim and status';
    END IF;
    IF OLD.status <> 'open' THEN
        RAISE EXCEPTION 'task % is closed', OLD.id;
    END IF;
    RETURN NEW;
END
$$;
