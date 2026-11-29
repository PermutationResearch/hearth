-- Routine wake checks and the budget gate (docs/plans/routine-wake-check.md).
-- Before a scheduled firing starts its thread, the routine may read Hearth's
-- own records: a firing that finds nothing new settles as `skipped_quiet`.
-- A firing the person's monthly budget refuses settles as `skipped_budget`.
-- Neither starts a thread, calls a model or wakes the machine.

-- hearth:mutable-column routines.wake_check: a person changes it with the rest of what the routine does, as with message or verify
ALTER TABLE routines ADD COLUMN wake_check text
    CHECK (wake_check IS NULL OR wake_check IN ('ready_tasks', 'machine_activity'));

-- The machine event number (`thread_events.machine_seq`) a `machine_activity`
-- check read up to. Only a check that ran records one, and it is written with
-- the outcome, so the settle-once rule below freezes it with the outcome.
ALTER TABLE routine_firings ADD COLUMN wake_seen bigint
    CHECK (wake_seen IS NULL OR (wake_seen >= 0 AND outcome IN ('started', 'skipped_quiet')));

ALTER TABLE routine_firings DROP CONSTRAINT routine_firings_outcome_check;
ALTER TABLE routine_firings ADD CONSTRAINT routine_firings_outcome_check
    CHECK (outcome IN ('started', 'skipped_busy', 'skipped_access', 'skipped_quiet',
                       'skipped_budget', 'failed', 'uncertain'));

-- Unchanged from migration 0011, revisited for `wake_seen`: a firing only
-- gains its outcome, once. `wake_seen` is not frozen before then because it
-- is written in that same settling update; after it, no update is allowed.
CREATE OR REPLACE FUNCTION routine_firings_settle_once() RETURNS trigger
LANGUAGE plpgsql AS $$
BEGIN
    IF (NEW.id, NEW.routine_id, NEW.due_at, NEW.manual_by, NEW.fired_at)
       IS DISTINCT FROM
       (OLD.id, OLD.routine_id, OLD.due_at, OLD.manual_by, OLD.fired_at) THEN
        RAISE EXCEPTION 'a firing only gains its outcome';
    END IF;
    IF OLD.outcome IS NOT NULL OR NEW.outcome IS NULL THEN
        RAISE EXCEPTION 'firing % is settled once', OLD.id;
    END IF;
    RETURN NEW;
END
$$;
