-- Several control-plane instances sharing this database (high availability).
--
-- Thread events: every stored event is announced on channel
-- `hearth_thread_events` as '<thread>:<seq>' when its transaction commits.
-- Each instance listens and relays new events to the browsers and AHP
-- connections attached to it, so a viewer sees a run whatever instance
-- executes it.
--
-- Activity leases: an open tunnel or agent session holds a row here, renewed
-- while it lasts. The idle sweep of every instance skips a machine with an
-- unexpired lease, and a lease of a crashed instance lapses on its own.
--
-- Identity: every instance must sign SSH certificates with the same user CA,
-- because machines trust only the CA they were created with. The first
-- instance records its CA's fingerprint; one with another CA refuses to serve.
--
-- Instances: each serving instance records itself and refreshes the row, for
-- monitoring (`hearth_control_instances` in /metrics).

CREATE FUNCTION thread_events_notify() RETURNS trigger
LANGUAGE plpgsql AS $$
BEGIN
    PERFORM pg_notify('hearth_thread_events', NEW.thread_id::text || ':' || NEW.seq::text);
    RETURN NULL;
END
$$;
CREATE TRIGGER thread_events_notify AFTER INSERT ON thread_events
    FOR EACH ROW EXECUTE FUNCTION thread_events_notify();

CREATE TABLE machine_activity_leases (
    id          uuid PRIMARY KEY,
    machine_id  uuid NOT NULL REFERENCES machines(id) ON DELETE CASCADE,
    holder      text NOT NULL CHECK (length(holder) BETWEEN 1 AND 200),
    expires_at  timestamptz NOT NULL
);
CREATE INDEX machine_activity_leases_machine ON machine_activity_leases (machine_id, expires_at);

CREATE TABLE control_plane_identity (
    singleton       boolean PRIMARY KEY DEFAULT true CHECK (singleton),
    user_ca_sha256  text NOT NULL CHECK (user_ca_sha256 ~ '^[0-9a-f]{64}$'),
    recorded_at     timestamptz NOT NULL DEFAULT clock_timestamp()
);

CREATE TABLE control_plane_instances (
    id            text PRIMARY KEY CHECK (length(id) BETWEEN 1 AND 200),
    hostname      text NOT NULL CHECK (length(hostname) <= 255),
    version       text NOT NULL CHECK (length(version) <= 100),
    started_at    timestamptz NOT NULL DEFAULT clock_timestamp(),
    last_seen_at  timestamptz NOT NULL DEFAULT clock_timestamp()
);
