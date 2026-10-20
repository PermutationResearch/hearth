-- Hearth-derived identity and process epochs. No cleanup attestation exists yet;
-- active/uncertain sessions cannot be replaced or silently revived.
CREATE TABLE provider_runtime_sessions (
    id uuid PRIMARY KEY,
    thread_id uuid NOT NULL REFERENCES threads(id) ON DELETE RESTRICT,
    team_id uuid NOT NULL REFERENCES teams(id) ON DELETE RESTRICT,
    machine_id uuid NOT NULL REFERENCES machines(id) ON DELETE RESTRICT,
    person_id uuid NOT NULL REFERENCES users(id) ON DELETE RESTRICT,
    login text NOT NULL CHECK (login ~ '^[a-z_][a-z0-9_-]{0,31}$'),
    uid integer NOT NULL CHECK (uid BETWEEN 2000 AND 59999),
    workspace text NOT NULL CHECK (workspace LIKE '/%' AND octet_length(workspace)<=1024),
    provider text NOT NULL CHECK (octet_length(provider) BETWEEN 1 AND 64),
    model_route text NOT NULL CHECK (octet_length(model_route) BETWEEN 1 AND 128),
    binding_digest text NOT NULL CHECK (binding_digest ~ '^sha256:[0-9a-f]{64}$'),
    binding_snapshot jsonb NOT NULL,
    run_id uuid NOT NULL UNIQUE,
    run_seq bigint NOT NULL CHECK (run_seq>0),
    epoch bigint NOT NULL CHECK (epoch>0),
    owner text NOT NULL CHECK (octet_length(owner) BETWEEN 1 AND 128),
    state text NOT NULL DEFAULT 'active' CHECK (state IN ('active','cleanup_uncertain')),
    expires_at timestamptz NOT NULL,
    interrupted_reason text CHECK (octet_length(interrupted_reason) BETWEEN 1 AND 2000),
    created_at timestamptz NOT NULL DEFAULT clock_timestamp(),
    updated_at timestamptz NOT NULL DEFAULT clock_timestamp(),
    CHECK ((state='active' AND interrupted_reason IS NULL)
        OR (state='cleanup_uncertain' AND interrupted_reason IS NOT NULL)),
    UNIQUE(thread_id,epoch), UNIQUE(id,thread_id), UNIQUE(id,epoch),
    FOREIGN KEY(thread_id,run_seq) REFERENCES thread_events(thread_id,seq) ON DELETE RESTRICT
);
CREATE UNIQUE INDEX provider_runtime_sessions_unresolved ON provider_runtime_sessions(thread_id)
    WHERE state IN ('active','cleanup_uncertain');

CREATE FUNCTION provider_runtime_session_fixed() RETURNS trigger LANGUAGE plpgsql AS $$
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
    IF OLD.state='cleanup_uncertain' THEN
        RAISE EXCEPTION 'provider cleanup is uncertain and cannot be reset';
    END IF;
    IF (NEW.state='active' AND NEW.interrupted_reason IS NOT NULL)
       OR (NEW.state='cleanup_uncertain' AND NEW.interrupted_reason IS NULL) THEN
        RAISE EXCEPTION 'a provider interruption requires its durable reason';
    END IF;
    RETURN NEW;
END $$;
CREATE TRIGGER provider_runtime_session_fixed BEFORE UPDATE ON provider_runtime_sessions
    FOR EACH ROW EXECUTE FUNCTION provider_runtime_session_fixed();
CREATE TRIGGER provider_runtime_sessions_no_delete BEFORE DELETE ON provider_runtime_sessions
    FOR EACH ROW EXECUTE FUNCTION threads_append_only();
CREATE TRIGGER provider_runtime_sessions_no_truncate BEFORE TRUNCATE ON provider_runtime_sessions
    FOR EACH STATEMENT EXECUTE FUNCTION threads_append_only();

CREATE TABLE provider_runtime_observations (
    session_id uuid NOT NULL,
    thread_id uuid NOT NULL,
    epoch bigint NOT NULL,
    event_id text NOT NULL CHECK (octet_length(event_id) BETWEEN 1 AND 200),
    payload_digest text NOT NULL CHECK (payload_digest ~ '^sha256:[0-9a-f]{64}$'),
    -- The typed API enforces 64KiB serialized input. JSONB's whitespace can grow;
    -- this independent database ceiling stays bounded without rejecting a valid
    -- near-limit payload merely because PostgreSQL pretty-spaced its object.
    payload jsonb NOT NULL CHECK (octet_length(payload::text)<=131072),
    journal_seq bigint NOT NULL,
    created_at timestamptz NOT NULL DEFAULT clock_timestamp(),
    PRIMARY KEY(session_id,event_id),
    UNIQUE(thread_id,journal_seq),
    FOREIGN KEY(session_id,thread_id) REFERENCES provider_runtime_sessions(id,thread_id) ON DELETE RESTRICT,
    FOREIGN KEY(session_id,epoch) REFERENCES provider_runtime_sessions(id,epoch) ON DELETE RESTRICT,
    FOREIGN KEY(thread_id,journal_seq) REFERENCES thread_events(thread_id,seq) ON DELETE RESTRICT
);
CREATE TRIGGER provider_runtime_observations_append_only BEFORE UPDATE OR DELETE ON provider_runtime_observations
    FOR EACH ROW EXECUTE FUNCTION threads_append_only();
CREATE TRIGGER provider_runtime_observations_no_truncate BEFORE TRUNCATE ON provider_runtime_observations
    FOR EACH STATEMENT EXECUTE FUNCTION threads_append_only();
