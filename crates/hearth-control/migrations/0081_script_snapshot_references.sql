-- Preserve the host/content reference recorded at event insertion. Journal
-- payload redaction can later replace text, so collection must not infer
-- liveness solely from the current payload. The foreign key acquires a
-- write-conflicting lock on thread_events before the backfill, held until this
-- migration commits and the insert trigger is installed.
CREATE TABLE script_snapshot_references (
    thread_id uuid NOT NULL,
    seq bigint NOT NULL,
    host text,
    sha256 text,
    uncertain boolean NOT NULL,
    PRIMARY KEY (thread_id, seq),
    FOREIGN KEY (thread_id, seq) REFERENCES thread_events(thread_id, seq) ON DELETE RESTRICT
);
CREATE INDEX script_snapshot_references_by_blob
    ON script_snapshot_references (host, sha256) WHERE host IS NOT NULL;
CREATE INDEX script_snapshot_references_uncertain
    ON script_snapshot_references (thread_id, seq) WHERE uncertain;

CREATE FUNCTION script_snapshot_reference_valid(p jsonb) RETURNS boolean
LANGUAGE sql IMMUTABLE PARALLEL SAFE AS $$
    SELECT coalesce(jsonb_typeof(p) = 'object'
        AND p ? 'host'
        AND (jsonb_typeof(p->'host') = 'null' OR
             (jsonb_typeof(p->'host') = 'string' AND
              p->>'host' ~ '^[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12}$'))
        AND jsonb_typeof(p->'sha256') = 'string'
        AND p->>'sha256' ~ '^[0-9a-f]{64}$'
        AND p->>'store_key' = p->>'sha256', false)
$$;

-- A pre-existing redaction may already have removed a reference. Preserve the
-- fact that it is unknown; do not guess the original content identity.
INSERT INTO script_snapshot_references (thread_id, seq, host, sha256, uncertain)
SELECT e.thread_id, e.seq,
       CASE WHEN e.payload->>'host' ~ '^[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12}$' THEN e.payload->>'host' END,
       CASE WHEN e.payload->>'sha256' ~ '^[0-9a-f]{64}$' THEN e.payload->>'sha256' END,
       NOT script_snapshot_reference_valid(e.payload) OR EXISTS (
           SELECT 1 FROM thread_event_redactions r WHERE r.thread_id=e.thread_id AND r.seq=e.seq
       )
FROM thread_events e WHERE e.kind='script.snapshot.published';

CREATE FUNCTION script_snapshot_reference_insert() RETURNS trigger LANGUAGE plpgsql AS $$
BEGIN
    INSERT INTO script_snapshot_references (thread_id, seq, host, sha256, uncertain)
    VALUES (NEW.thread_id, NEW.seq,
        CASE WHEN NEW.payload->>'host' ~ '^[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12}$' THEN NEW.payload->>'host' END,
        CASE WHEN NEW.payload->>'sha256' ~ '^[0-9a-f]{64}$' THEN NEW.payload->>'sha256' END,
        NOT script_snapshot_reference_valid(NEW.payload));
    RETURN NEW;
END
$$;
CREATE TRIGGER script_snapshot_reference_insert AFTER INSERT ON thread_events
    FOR EACH ROW WHEN (NEW.kind='script.snapshot.published')
    EXECUTE FUNCTION script_snapshot_reference_insert();
CREATE TRIGGER script_snapshot_references_append_only
    BEFORE UPDATE OR DELETE ON script_snapshot_references
    FOR EACH ROW EXECUTE FUNCTION threads_append_only();
CREATE TRIGGER script_snapshot_references_no_truncate
    BEFORE TRUNCATE ON script_snapshot_references
    FOR EACH STATEMENT EXECUTE FUNCTION threads_append_only();
