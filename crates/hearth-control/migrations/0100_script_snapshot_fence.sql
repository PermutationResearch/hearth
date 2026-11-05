-- Activation is deliberately separate from migration. Operators must first
-- deploy reservation-aware writers everywhere; old writers are then fenced
-- at journal insertion, even if their host upload is still in flight.
CREATE TABLE script_snapshot_gc_fence (
    id boolean PRIMARY KEY DEFAULT true CHECK (id),
    enabled boolean NOT NULL DEFAULT false
);
INSERT INTO script_snapshot_gc_fence (id) VALUES (true);

CREATE FUNCTION script_snapshot_gc_fence_one_way() RETURNS trigger
LANGUAGE plpgsql AS $$
BEGIN
    IF TG_OP = 'DELETE' THEN
        RAISE EXCEPTION 'snapshot publication fence cannot be deleted';
    END IF;
    IF OLD.enabled AND NOT NEW.enabled OR NEW.id IS DISTINCT FROM OLD.id THEN
        RAISE EXCEPTION 'snapshot publication fence cannot be disabled';
    END IF;
    RETURN NEW;
END
$$;
CREATE TRIGGER script_snapshot_gc_fence_one_way
    BEFORE UPDATE OR DELETE ON script_snapshot_gc_fence
    FOR EACH ROW EXECUTE FUNCTION script_snapshot_gc_fence_one_way();

CREATE FUNCTION activate_script_snapshot_fence() RETURNS void
LANGUAGE sql SECURITY DEFINER SET search_path = public, pg_temp AS $$
    UPDATE script_snapshot_gc_fence SET enabled = true WHERE id = true
$$;
REVOKE ALL ON FUNCTION activate_script_snapshot_fence() FROM PUBLIC;

CREATE FUNCTION script_snapshot_fence_guard() RETURNS trigger
LANGUAGE plpgsql SECURITY DEFINER SET search_path = public, pg_temp AS $$
DECLARE fenced boolean;
BEGIN
    -- This lock remains held through the event transaction. Activation must
    -- wait for earlier writers, while later writers observe the enabled row.
    SELECT enabled INTO STRICT fenced FROM script_snapshot_gc_fence WHERE id = true FOR UPDATE;
    IF NOT fenced THEN RETURN NEW; END IF;
    IF NOT script_snapshot_reference_valid(NEW.payload) THEN
        RAISE EXCEPTION 'invalid fenced snapshot reference';
    END IF;
    IF NEW.payload->'host' = 'null'::jsonb THEN RETURN NEW; END IF;
    IF NOT EXISTS (
        SELECT 1 FROM script_snapshot_publications p JOIN threads t ON t.id = p.thread_id
        WHERE p.thread_id = NEW.thread_id
          AND p.host_id::text = NEW.payload->>'host'
          AND p.sha256 = NEW.payload->>'sha256'
          AND p.run_seq::text = NEW.payload->>'run_seq'
          AND p.invocation::text = NEW.payload->>'invocation'
          AND t.state = 'running' AND t.lease_owner = p.lease_owner
          AND t.lease_expires_at > clock_timestamp()
    ) THEN
        RAISE EXCEPTION 'snapshot publication has no active reservation';
    END IF;
    RETURN NEW;
END
$$;
CREATE TRIGGER script_snapshot_fence_guard BEFORE INSERT ON thread_events
    FOR EACH ROW WHEN (NEW.kind = 'script.snapshot.published')
    EXECUTE FUNCTION script_snapshot_fence_guard();
