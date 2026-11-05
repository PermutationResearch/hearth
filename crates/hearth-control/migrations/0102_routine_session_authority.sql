-- A schedule may act only while the exact authorizing login remains live.
-- hearth:mutable-column routines.authority_session_id: explicit reauthorization binds the routine to the current live session
ALTER TABLE routines ADD COLUMN authority_session_id uuid REFERENCES sessions(id) ON DELETE RESTRICT;
ALTER TABLE routine_firings ADD COLUMN authority_session_id uuid REFERENCES sessions(id) ON DELETE RESTRICT;

-- Historical schedules have no trustworthy session binding. Pause them and
-- record the migration decision; a person may explicitly resume under a session.
WITH paused AS (
    UPDATE routines SET enabled = false, next_due_at = NULL,
        paused_reason = 'Reauthorize this routine under a live session', updated_at = clock_timestamp()
    WHERE removed_at IS NULL AND enabled
    RETURNING id, team_id, machine_id
)
INSERT INTO audit_events (actor_kind, action, team_id, machine_id, outcome, detail)
SELECT 'system', 'routine.session_authority.migration_pause', team_id, machine_id, 'ok',
       jsonb_build_object('routine', id, 'reason', 'missing authorizing session')
FROM paused ORDER BY id;

-- A pending firing may gain its outcome, never a different authority.
CREATE OR REPLACE FUNCTION routine_firings_settle_once() RETURNS trigger
LANGUAGE plpgsql AS $$
BEGIN
    IF (NEW.id, NEW.routine_id, NEW.due_at, NEW.manual_by, NEW.fired_at, NEW.authority_session_id)
       IS DISTINCT FROM
       (OLD.id, OLD.routine_id, OLD.due_at, OLD.manual_by, OLD.fired_at, OLD.authority_session_id) THEN
        RAISE EXCEPTION 'a firing only gains its outcome';
    END IF;
    IF OLD.outcome IS NOT NULL OR NEW.outcome IS NULL THEN
        RAISE EXCEPTION 'firing % is settled once', OLD.id;
    END IF;
    RETURN NEW;
END
$$;
