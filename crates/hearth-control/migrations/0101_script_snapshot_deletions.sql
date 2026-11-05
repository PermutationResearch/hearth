-- A row persists until the host confirms the matching generation. In
-- particular, losing a database connection during the host RPC cannot make
-- a digest eligible for publication again.
CREATE TABLE script_snapshot_deletions (
    id bigint GENERATED ALWAYS AS IDENTITY PRIMARY KEY,
    host_id uuid NOT NULL REFERENCES hosts(id) ON DELETE RESTRICT,
    sha256 text NOT NULL CHECK (sha256 ~ '^[0-9a-f]{64}$'),
    created_at timestamptz NOT NULL DEFAULT clock_timestamp(),
    UNIQUE (host_id, sha256)
);

CREATE FUNCTION script_snapshot_publication_excludes_deletion() RETURNS trigger
LANGUAGE plpgsql AS $$
BEGIN
    PERFORM pg_advisory_xact_lock_shared(hashtextextended('hearth-script-snapshot-gc', 0));
    IF EXISTS (SELECT 1 FROM script_snapshot_deletions d
               WHERE d.host_id=NEW.host_id AND d.sha256=NEW.sha256) THEN
        RAISE EXCEPTION 'snapshot is being collected';
    END IF;
    RETURN NEW;
END
$$;
CREATE TRIGGER script_snapshot_publication_excludes_deletion
    BEFORE INSERT OR UPDATE OF host_id, sha256 ON script_snapshot_publications
    FOR EACH ROW EXECUTE FUNCTION script_snapshot_publication_excludes_deletion();

-- The exclusive transaction lock serializes the liveness check with every
-- publication reservation. Returning an existing generation makes retry
-- safe after a lost host response.
CREATE FUNCTION reserve_script_snapshot_deletion(target_host uuid, target_hash text)
RETURNS bigint LANGUAGE plpgsql AS $$
DECLARE
    deletion_id bigint;
    fenced boolean;
BEGIN
    IF target_host IS NULL OR target_hash IS NULL OR target_hash !~ '^[0-9a-f]{64}$' THEN
        RAISE EXCEPTION 'invalid snapshot deletion target';
    END IF;
    PERFORM pg_advisory_xact_lock(hashtextextended('hearth-script-snapshot-gc', 0));
    SELECT enabled INTO STRICT fenced FROM script_snapshot_gc_fence WHERE id=true;
    IF NOT fenced THEN RAISE EXCEPTION 'snapshot publication fence is not active'; END IF;
    IF EXISTS (SELECT 1 FROM script_snapshot_references WHERE uncertain) THEN
        RAISE EXCEPTION 'snapshot references contain unresolved entries';
    END IF;
    IF EXISTS (SELECT 1 FROM script_snapshot_references
               WHERE host=target_host::text AND sha256=target_hash)
       OR EXISTS (SELECT 1 FROM script_snapshot_publications
                  WHERE host_id=target_host AND sha256=target_hash) THEN
        RETURN NULL;
    END IF;
    SELECT id INTO deletion_id FROM script_snapshot_deletions
        WHERE host_id=target_host AND sha256=target_hash;
    IF deletion_id IS NULL THEN
        INSERT INTO script_snapshot_deletions (host_id,sha256)
            VALUES (target_host,target_hash) RETURNING id INTO deletion_id;
    END IF;
    RETURN deletion_id;
END
$$;
