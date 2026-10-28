-- A host-confirmed machine stop retires a provider session as surely as root
-- cleanup does: no process of any earlier guest boot outlives its VMM. The
-- fence keeps the host's evidence and the launch incarnation it retired.
CREATE TABLE provider_runtime_fences (
    session_id uuid PRIMARY KEY REFERENCES provider_runtime_sessions(id) ON DELETE RESTRICT,
    machine_id uuid NOT NULL REFERENCES machines(id) ON DELETE RESTRICT,
    -- The launch's pinned guest boot and root key; NULL when none was recorded.
    machine_boot_id uuid,
    root_key_sha256 text CHECK (root_key_sha256 ~ '^[0-9a-f]{64}$'),
    stop_outcome text NOT NULL CHECK (stop_outcome IN ('clean','forced','already_stopped')),
    host_report jsonb NOT NULL CHECK (octet_length(host_report::text)<=32768),
    created_at timestamptz NOT NULL DEFAULT clock_timestamp(),
    CHECK ((machine_boot_id IS NULL) = (root_key_sha256 IS NULL))
);
CREATE TRIGGER provider_runtime_fences_append_only BEFORE UPDATE OR DELETE ON provider_runtime_fences
    FOR EACH ROW EXECUTE FUNCTION threads_append_only();
CREATE TRIGGER provider_runtime_fences_no_truncate BEFORE TRUNCATE ON provider_runtime_fences
    FOR EACH STATEMENT EXECUTE FUNCTION threads_append_only();

CREATE OR REPLACE FUNCTION provider_runtime_session_fixed() RETURNS trigger LANGUAGE plpgsql AS $$
BEGIN
    IF (NEW.id,NEW.thread_id,NEW.team_id,NEW.machine_id,NEW.person_id,NEW.login,NEW.uid,
        NEW.workspace,NEW.provider,NEW.model_route,NEW.binding_digest,NEW.binding_snapshot,
        NEW.run_id,NEW.run_seq,NEW.epoch,NEW.owner,NEW.created_at)
       IS DISTINCT FROM
       (OLD.id,OLD.thread_id,OLD.team_id,OLD.machine_id,OLD.person_id,OLD.login,OLD.uid,
        OLD.workspace,OLD.provider,OLD.model_route,OLD.binding_digest,OLD.binding_snapshot,
        OLD.run_id,OLD.run_seq,OLD.epoch,OLD.owner,OLD.created_at) THEN
        RAISE EXCEPTION 'a provider session keeps its Hearth-derived identity';
    END IF;
    IF OLD.state='stopped' OR (OLD.state='cleanup_uncertain' AND NEW.state<>'stopped') THEN
        RAISE EXCEPTION 'a retired or uncertain provider session cannot resume';
    END IF;
    IF NEW.state='stopped' AND NOT EXISTS (
        SELECT 1 FROM provider_runtime_cleanup_receipts WHERE session_id=OLD.id)
       AND NOT EXISTS (
        SELECT 1 FROM provider_runtime_fences WHERE session_id=OLD.id AND machine_id=OLD.machine_id) THEN
        RAISE EXCEPTION 'stopped requires its durable authenticated root receipt or host fence';
    END IF;
    IF (NEW.state='active' AND NEW.interrupted_reason IS NOT NULL)
       OR (NEW.state<>'active' AND NEW.interrupted_reason IS NULL) THEN
        RAISE EXCEPTION 'a provider interruption requires its durable reason';
    END IF;
    RETURN NEW;
END $$;
