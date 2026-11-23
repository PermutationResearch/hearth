-- An interrupted start is retained for reconciliation, never requeued.
ALTER TABLE teammate_asks DROP CONSTRAINT teammate_asks_state_check;
ALTER TABLE teammate_asks ADD CONSTRAINT teammate_asks_state_check
    CHECK (state IN ('queued', 'starting', 'started', 'cancelled', 'failed', 'uncertain'));

CREATE OR REPLACE FUNCTION teammate_asks_forward() RETURNS trigger
LANGUAGE plpgsql AS $$
BEGIN
    IF (NEW.id, NEW.teammate_id, NEW.asked_by, NEW.message, NEW.title, NEW.created_at,
        NEW.source_thread, NEW.via)
       IS DISTINCT FROM
       (OLD.id, OLD.teammate_id, OLD.asked_by, OLD.message, OLD.title, OLD.created_at,
        OLD.source_thread, OLD.via) THEN
        RAISE EXCEPTION 'an ask only changes its state';
    END IF;
    IF NOT ((OLD.state, NEW.state) IN (('queued', 'starting'), ('starting', 'started'),
                                        ('queued', 'cancelled'), ('queued', 'failed'),
                                        ('starting', 'failed'), ('starting', 'uncertain'))) THEN
        RAISE EXCEPTION 'ask % cannot go from % to %', OLD.id, OLD.state, NEW.state;
    END IF;
    RETURN NEW;
END
$$;

ALTER TABLE redaction_shards DROP CONSTRAINT redaction_shards_state_check;
ALTER TABLE redaction_shards ADD CONSTRAINT redaction_shards_state_check
    CHECK (state IN ('queued', 'running', 'completed', 'failed', 'cancelled', 'uncertain'));

CREATE OR REPLACE FUNCTION redaction_shards_moves() RETURNS trigger
LANGUAGE plpgsql AS $$
BEGIN
    IF (NEW.run_id, NEW.pass, NEW.idx, NEW.kind, NEW.table_name, NEW.lo, NEW.hi)
       IS DISTINCT FROM (OLD.run_id, OLD.pass, OLD.idx, OLD.kind, OLD.table_name, OLD.lo, OLD.hi) THEN
        RAISE EXCEPTION 'a redaction shard keeps what it covers';
    END IF;
    IF OLD.state IN ('completed', 'failed', 'cancelled', 'uncertain') THEN
        RAISE EXCEPTION 'redaction shard %/%/% is finished', OLD.run_id, OLD.pass, OLD.idx;
    END IF;
    IF NEW.state IS DISTINCT FROM OLD.state AND NOT (
        (OLD.state = 'queued' AND NEW.state IN ('running', 'cancelled'))
        OR (OLD.state = 'running' AND NEW.state IN ('queued', 'completed', 'failed', 'cancelled', 'uncertain'))
    ) THEN
        RAISE EXCEPTION 'a redaction shard cannot go from % to %', OLD.state, NEW.state;
    END IF;
    RETURN NEW;
END
$$;

ALTER TABLE eval_runs DROP CONSTRAINT eval_runs_state_check;
ALTER TABLE eval_runs ADD CONSTRAINT eval_runs_state_check
    CHECK (state IN ('queued', 'running', 'passed', 'failed', 'stopped', 'uncertain'));
ALTER TABLE eval_runs DROP CONSTRAINT eval_runs_check;
ALTER TABLE eval_runs ADD CONSTRAINT eval_runs_check
    CHECK ((state IN ('passed', 'failed', 'stopped', 'uncertain')) = (finished_at IS NOT NULL));

ALTER TABLE routine_firings DROP CONSTRAINT routine_firings_outcome_check;
ALTER TABLE routine_firings ADD CONSTRAINT routine_firings_outcome_check
    CHECK (outcome IN ('started', 'skipped_busy', 'skipped_access', 'failed', 'uncertain'));

ALTER TABLE redaction_deferred ADD COLUMN sweep_state text NOT NULL DEFAULT 'pending'
    CHECK (sweep_state IN ('pending', 'running', 'completed', 'uncertain'));
ALTER TABLE redaction_deferred ADD COLUMN sweep_started_at timestamptz;
ALTER TABLE redaction_deferred ADD COLUMN sweep_owner text;
UPDATE redaction_deferred SET sweep_state = 'completed' WHERE swept_at IS NOT NULL;

-- The previous scheduler did not record an ownership boundary for every
-- deferred sweep. An unswept row may already have written; retain it for
-- reconciliation instead of treating it as fresh work after upgrade.
UPDATE redaction_deferred SET sweep_state = 'uncertain' WHERE swept_at IS NULL;
UPDATE redaction_runs r
   SET state = CASE WHEN r.state = 'running' THEN 'paused' ELSE r.state END,
       generation = r.generation + 1
 WHERE r.state IN ('running', 'paused') AND EXISTS (
       SELECT 1 FROM redaction_shards s WHERE s.run_id = r.id AND s.state = 'running');
UPDATE redaction_shards SET state = 'uncertain', lease_owner = NULL,
       lease_expires_at = NULL, error = 'upgrade interrupted this batch; reconciliation required'
 WHERE state = 'running';
UPDATE eval_runs SET state = 'uncertain', finished_at = clock_timestamp(),
       lease_owner = NULL, lease_expires_at = NULL,
       reason = 'upgrade interrupted this evaluation; reconciliation required'
 WHERE state = 'running';
UPDATE teammate_asks a
   SET state = CASE WHEN EXISTS (SELECT 1 FROM threads t JOIN thread_events e ON e.thread_id = t.id
                                 WHERE t.teammate_ask_id = a.id AND e.kind = 'user.message')
                    THEN 'started' ELSE 'uncertain' END,
       detail = CASE WHEN EXISTS (SELECT 1 FROM threads t JOIN thread_events e ON e.thread_id = t.id
                                  WHERE t.teammate_ask_id = a.id AND e.kind = 'user.message')
                     THEN NULL ELSE 'upgrade interrupted this start; reconciliation required' END
 WHERE a.state = 'starting';
UPDATE routine_firings f
   SET outcome = CASE WHEN EXISTS (SELECT 1 FROM threads t JOIN thread_events e ON e.thread_id = t.id
                                   WHERE t.routine_firing_id = f.id AND e.kind = 'user.message')
                      THEN 'started' ELSE 'uncertain' END,
       detail = CASE WHEN EXISTS (SELECT 1 FROM threads t JOIN thread_events e ON e.thread_id = t.id
                                  WHERE t.routine_firing_id = f.id AND e.kind = 'user.message')
                     THEN NULL ELSE 'upgrade interrupted this firing; reconciliation required' END
 WHERE f.outcome IS NULL;
