-- Evaluation funding is opt-in and separate from native session grants.
-- A reservation precedes dispatch. Interrupted or unknown calls retain their
-- entire reservation and stop further use of the grant until reviewed.
CREATE TABLE evaluation_grants (
    id uuid PRIMARY KEY,
    team_id uuid NOT NULL REFERENCES teams(id) ON DELETE RESTRICT,
    user_id uuid NOT NULL REFERENCES users(id) ON DELETE RESTRICT,
    -- A dedicated evaluation machine gets one grant for its lifetime, even
    -- after revocation: replacing authority must not reset the pilot ceiling.
    machine_id uuid NOT NULL UNIQUE REFERENCES machines(id) ON DELETE RESTRICT,
    model_binding text NOT NULL CHECK (length(model_binding) BETWEEN 1 AND 512),
    token_limit bigint NOT NULL CHECK (token_limit BETWEEN 1 AND 500000),
    thread_token_limit bigint NOT NULL CHECK (thread_token_limit BETWEEN 1 AND 50000
                                              AND thread_token_limit <= token_limit),
    created_at timestamptz NOT NULL DEFAULT clock_timestamp(),
    expires_at timestamptz NOT NULL,
    revoked_at timestamptz,
    CHECK (expires_at > created_at AND expires_at <= created_at + interval '24 hours'),
    CHECK (revoked_at IS NULL OR revoked_at >= created_at)
);

CREATE FUNCTION evaluation_grants_rules() RETURNS trigger LANGUAGE plpgsql AS $$
BEGIN
    IF (to_jsonb(NEW) - 'revoked_at') IS DISTINCT FROM (to_jsonb(OLD) - 'revoked_at')
       OR OLD.revoked_at IS NOT NULL OR NEW.revoked_at IS NULL THEN
        RAISE EXCEPTION 'evaluation grant authority is immutable; only revoke it once';
    END IF;
    RETURN NEW;
END $$;
CREATE TRIGGER evaluation_grants_rules BEFORE UPDATE ON evaluation_grants
    FOR EACH ROW EXECUTE FUNCTION evaluation_grants_rules();
CREATE TRIGGER evaluation_grants_no_delete BEFORE DELETE ON evaluation_grants
    FOR EACH ROW EXECUTE FUNCTION threads_append_only();
CREATE TRIGGER evaluation_grants_no_truncate BEFORE TRUNCATE ON evaluation_grants
    FOR EACH STATEMENT EXECUTE FUNCTION threads_append_only();

CREATE TABLE evaluation_reservations (
    id uuid PRIMARY KEY,
    grant_id uuid NOT NULL REFERENCES evaluation_grants(id) ON DELETE RESTRICT,
    thread_id uuid NOT NULL REFERENCES threads(id) ON DELETE RESTRICT,
    eval_run_id uuid REFERENCES eval_runs(id) ON DELETE RESTRICT,
    purpose text NOT NULL CHECK (purpose IN ('turn', 'compress', 'eval')),
    reserved_tokens bigint NOT NULL CHECK (reserved_tokens BETWEEN 1 AND 50000),
    state text NOT NULL DEFAULT 'reserved' CHECK (state IN ('reserved', 'settled', 'uncertain')),
    measured_tokens bigint CHECK (measured_tokens >= 0),
    reason text CHECK (reason IS NULL OR length(reason) <= 500),
    created_at timestamptz NOT NULL DEFAULT clock_timestamp(),
    finished_at timestamptz,
    CHECK ((purpose = 'eval') = (eval_run_id IS NOT NULL)),
    CHECK ((state = 'reserved') = (finished_at IS NULL)),
    CHECK (state <> 'settled' OR (measured_tokens IS NOT NULL AND measured_tokens <= reserved_tokens)),
    CHECK (state <> 'uncertain' OR reason IS NOT NULL)
);

-- The pilot deliberately serializes calls funded by one grant. A dropped
-- future leaves this entry, so a restart cannot spend around unknown usage.
CREATE UNIQUE INDEX evaluation_reservations_one_pending ON evaluation_reservations(grant_id)
    WHERE state <> 'settled';
CREATE INDEX evaluation_reservations_thread ON evaluation_reservations(thread_id);
CREATE INDEX evaluation_reservations_run ON evaluation_reservations(eval_run_id)
    WHERE eval_run_id IS NOT NULL;

CREATE FUNCTION evaluation_reservations_rules() RETURNS trigger LANGUAGE plpgsql AS $$
BEGIN
    IF TG_OP='INSERT' THEN
        IF NEW.state <> 'reserved' OR NEW.measured_tokens IS NOT NULL
           OR NEW.reason IS NOT NULL OR NEW.finished_at IS NOT NULL THEN
            RAISE EXCEPTION 'evaluation calls begin with a reservation and no claimed outcome';
        END IF;
        RETURN NEW;
    END IF;
    IF OLD.state <> 'reserved' OR NEW.state = 'reserved'
       OR (to_jsonb(NEW) - ARRAY['state', 'measured_tokens', 'reason', 'finished_at'])
          IS DISTINCT FROM
          (to_jsonb(OLD) - ARRAY['state', 'measured_tokens', 'reason', 'finished_at']) THEN
        RAISE EXCEPTION 'evaluation reservations settle once without changing identity or bound';
    END IF;
    RETURN NEW;
END $$;
CREATE TRIGGER evaluation_reservations_rules BEFORE INSERT OR UPDATE ON evaluation_reservations
    FOR EACH ROW EXECUTE FUNCTION evaluation_reservations_rules();
CREATE TRIGGER evaluation_reservations_no_delete BEFORE DELETE ON evaluation_reservations
    FOR EACH ROW EXECUTE FUNCTION threads_append_only();
CREATE TRIGGER evaluation_reservations_no_truncate BEFORE TRUNCATE ON evaluation_reservations
    FOR EACH STATEMENT EXECUTE FUNCTION threads_append_only();
