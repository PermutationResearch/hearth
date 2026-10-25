-- Commerce records authorize no financial execution by themselves.
CREATE TABLE commerce_allowances (
    id uuid PRIMARY KEY,
    person_id uuid NOT NULL REFERENCES users(id) ON DELETE RESTRICT,
    thread_id uuid NOT NULL REFERENCES threads(id) ON DELETE RESTRICT,
    team_id uuid NOT NULL REFERENCES teams(id) ON DELETE RESTRICT,
    -- Historical identity survives machine deletion, as it does for threads.
    machine_id uuid NOT NULL,
    protocol text NOT NULL CHECK (protocol IN ('x402','mpp')),
    network text NOT NULL CHECK (length(network) BETWEEN 1 AND 200),
    asset text NOT NULL CHECK (length(asset) BETWEEN 1 AND 200),
    recipient text NOT NULL CHECK (length(recipient) BETWEEN 1 AND 200),
    limit_units bigint NOT NULL CHECK (limit_units > 0),
    expires_at bigint NOT NULL CHECK (expires_at > 0),
    revoked_at timestamptz,
    created_at timestamptz NOT NULL DEFAULT clock_timestamp()
);

CREATE FUNCTION commerce_allowance_fixed() RETURNS trigger LANGUAGE plpgsql AS $$
BEGIN
    IF to_jsonb(NEW)-'revoked_at' IS DISTINCT FROM to_jsonb(OLD)-'revoked_at'
       OR OLD.revoked_at IS NOT NULL OR NEW.revoked_at IS NULL THEN
        RAISE EXCEPTION 'commerce allowance identity and revocation are immutable';
    END IF;
    RETURN NEW;
END $$;
CREATE TRIGGER commerce_allowance_fixed BEFORE UPDATE ON commerce_allowances
    FOR EACH ROW EXECUTE FUNCTION commerce_allowance_fixed();
CREATE TRIGGER commerce_allowance_no_delete BEFORE DELETE ON commerce_allowances
    FOR EACH ROW EXECUTE FUNCTION threads_append_only();
CREATE TRIGGER commerce_allowance_no_truncate BEFORE TRUNCATE ON commerce_allowances
    FOR EACH STATEMENT EXECUTE FUNCTION threads_append_only();

CREATE TABLE commerce_purchases (
    id uuid PRIMARY KEY,
    allowance_id uuid NOT NULL REFERENCES commerce_allowances(id) ON DELETE RESTRICT,
    person_id uuid NOT NULL REFERENCES users(id) ON DELETE RESTRICT,
    thread_id uuid NOT NULL REFERENCES threads(id) ON DELETE RESTRICT,
    quote jsonb NOT NULL,
    amount_units bigint NOT NULL CHECK (amount_units > 0),
    created_at timestamptz NOT NULL DEFAULT clock_timestamp(),
    CHECK (jsonb_typeof(quote) = 'object'),
    CHECK (amount_units = (quote->>'amount')::bigint)
);
CREATE INDEX commerce_purchase_allowance ON commerce_purchases(allowance_id);
CREATE TRIGGER commerce_purchase_immutable BEFORE UPDATE OR DELETE ON commerce_purchases
    FOR EACH ROW EXECUTE FUNCTION threads_append_only();
CREATE TRIGGER commerce_purchase_no_truncate BEFORE TRUNCATE ON commerce_purchases
    FOR EACH STATEMENT EXECUTE FUNCTION threads_append_only();

CREATE TABLE commerce_events (
    id bigserial PRIMARY KEY,
    purchase_id uuid NOT NULL REFERENCES commerce_purchases(id) ON DELETE RESTRICT,
    payment_state text NOT NULL CHECK (payment_state IN ('reserved','submitted','uncertain','settled')),
    fulfillment_state text NOT NULL CHECK (fulfillment_state IN ('not_started','succeeded','failed','uncertain')),
    evidence_reference text CHECK (evidence_reference IS NULL OR length(evidence_reference) BETWEEN 1 AND 500),
    created_at timestamptz NOT NULL DEFAULT clock_timestamp()
);
CREATE INDEX commerce_events_purchase ON commerce_events(purchase_id,id DESC);
CREATE TRIGGER commerce_event_append_only BEFORE UPDATE OR DELETE ON commerce_events
    FOR EACH ROW EXECUTE FUNCTION threads_append_only();
CREATE TRIGGER commerce_event_no_truncate BEFORE TRUNCATE ON commerce_events
    FOR EACH STATEMENT EXECUTE FUNCTION threads_append_only();

CREATE TABLE commerce_entries (
    purchase_id uuid NOT NULL REFERENCES commerce_purchases(id) ON DELETE RESTRICT,
    kind text NOT NULL CHECK (kind IN ('reserve','release','spend')),
    units bigint NOT NULL CHECK (units >= 0),
    created_at timestamptz NOT NULL DEFAULT clock_timestamp(),
    PRIMARY KEY(purchase_id,kind),
    CHECK (kind <> 'reserve' OR units > 0)
);
CREATE TRIGGER commerce_entry_append_only BEFORE UPDATE OR DELETE ON commerce_entries
    FOR EACH ROW EXECUTE FUNCTION threads_append_only();
CREATE TRIGGER commerce_entry_no_truncate BEFORE TRUNCATE ON commerce_entries
    FOR EACH STATEMENT EXECUTE FUNCTION threads_append_only();

CREATE TABLE commerce_settlements (
    purchase_id uuid PRIMARY KEY REFERENCES commerce_purchases(id) ON DELETE RESTRICT,
    network text NOT NULL,
    evidence_reference text NOT NULL CHECK (length(evidence_reference) BETWEEN 1 AND 500),
    amount_units bigint NOT NULL CHECK (amount_units >= 0),
    created_at timestamptz NOT NULL DEFAULT clock_timestamp(),
    UNIQUE(network,evidence_reference)
);
CREATE TRIGGER commerce_settlement_append_only BEFORE UPDATE OR DELETE ON commerce_settlements
    FOR EACH ROW EXECUTE FUNCTION threads_append_only();
CREATE TRIGGER commerce_settlement_no_truncate BEFORE TRUNCATE ON commerce_settlements
    FOR EACH STATEMENT EXECUTE FUNCTION threads_append_only();

-- Serving has no UPDATE on immutable purchases. Like gateway grant locking
-- (migration 49), this function locks only; it never changes purchase history.
CREATE FUNCTION commerce_purchase_lock(p_id uuid, p_person uuid)
RETURNS SETOF commerce_purchases
LANGUAGE plpgsql SECURITY DEFINER SET search_path = public, pg_temp AS $$
BEGIN
    RETURN QUERY SELECT * FROM commerce_purchases
        WHERE id = p_id AND person_id = p_person FOR UPDATE;
END
$$;
REVOKE ALL ON FUNCTION commerce_purchase_lock(uuid, uuid) FROM PUBLIC;
