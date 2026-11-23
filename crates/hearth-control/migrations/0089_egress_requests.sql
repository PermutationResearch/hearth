-- Guest egress (docs/plans/guest-egress.md, E-6, E-7): what a machine's proxy
-- and resolver did, ingested from the host's request log. One row per log line.
-- Attribution is machine and person, never thread: a proxy cannot see a thread.
--
-- The ids are plain values, as in audit_events: a row must still make sense
-- after its machine, team or person is gone. A slot with no machine at ingest
-- leaves them null and keeps the slot.
--
-- The unique key is the ingest's idempotence: a tick re-read after a crash
-- inserts nothing new. No other index until a measured query needs one.
CREATE TABLE egress_requests (
    id             bigint GENERATED ALWAYS AS IDENTITY PRIMARY KEY,
    host_id        uuid NOT NULL,
    slot           integer NOT NULL CHECK (slot > 0),
    machine_id     uuid,
    team_id        uuid,
    person_id      uuid,
    at             timestamptz NOT NULL,
    kind           text NOT NULL CHECK (kind IN ('request', 'dns')),
    -- CONNECT or the HTTP method; for DNS, the transport.
    method         text NOT NULL CHECK (length(method) <= 32),
    -- The host name asked for; for DNS, the name looked up.
    host           text NOT NULL CHECK (length(host) <= 1024),
    port           integer NOT NULL CHECK (port BETWEEN 0 AND 65535),
    -- The HTTP status, or for DNS the response code.
    status         integer NOT NULL,
    bytes_up       bigint NOT NULL CHECK (bytes_up >= 0),
    bytes_down     bigint NOT NULL CHECK (bytes_down >= 0),
    ms             bigint NOT NULL CHECK (ms >= 0),
    denied_reason  text CHECK (length(denied_reason) <= 32),
    file_identity  text NOT NULL,
    byte_offset    bigint NOT NULL CHECK (byte_offset >= 0),
    UNIQUE (host_id, file_identity, byte_offset)
);

CREATE TRIGGER egress_requests_append_only BEFORE UPDATE OR DELETE ON egress_requests
    FOR EACH ROW EXECUTE FUNCTION threads_append_only();
CREATE TRIGGER egress_requests_no_truncate BEFORE TRUNCATE ON egress_requests
    FOR EACH STATEMENT EXECUTE FUNCTION threads_append_only();

-- How far each host's log has been read. Per host, not per process: any
-- instance may run the tick, and the cursor moves in the tick's transaction.
CREATE TABLE egress_log_cursors (
    host_id        uuid PRIMARY KEY REFERENCES hosts(id) ON DELETE CASCADE,
    file_name      text NOT NULL,
    file_identity  text NOT NULL,
    byte_offset    bigint NOT NULL CHECK (byte_offset >= 0),
    advanced_at    timestamptz NOT NULL DEFAULT clock_timestamp()
);
