-- In-flight publication reservations are distinct from committed journal
-- references. A collector must preserve either kind of reference.
CREATE TABLE script_snapshot_publications (
    id uuid PRIMARY KEY,
    thread_id uuid NOT NULL REFERENCES threads(id) ON DELETE RESTRICT,
    parent_call_id text NOT NULL,
    run_seq bigint NOT NULL CHECK (run_seq > 0),
    invocation bigint NOT NULL CHECK (invocation > 0),
    lease_owner text NOT NULL,
    host_id uuid NOT NULL,
    sha256 text NOT NULL CHECK (sha256 ~ '^[0-9a-f]{64}$'),
    created_at timestamptz NOT NULL DEFAULT clock_timestamp()
);
CREATE INDEX script_snapshot_publications_by_blob
    ON script_snapshot_publications (host_id, sha256);
CREATE INDEX script_snapshot_publications_by_thread
    ON script_snapshot_publications (thread_id);
