-- Preserve every native attempt. Only authenticated root cleanup can retire an epoch.
ALTER TABLE provider_runtime_sessions DROP CONSTRAINT provider_runtime_sessions_state_check;
ALTER TABLE provider_runtime_sessions DROP CONSTRAINT provider_runtime_sessions_check;
ALTER TABLE provider_runtime_sessions ADD CONSTRAINT provider_runtime_sessions_state_check
    CHECK (state IN ('active','cleanup_uncertain','stopped'));
ALTER TABLE provider_runtime_sessions ADD CONSTRAINT provider_runtime_sessions_reason_check
    CHECK ((state='active' AND interrupted_reason IS NULL)
        OR (state IN ('cleanup_uncertain','stopped') AND interrupted_reason IS NOT NULL));

CREATE TABLE provider_runtime_launches (
    session_id uuid PRIMARY KEY REFERENCES provider_runtime_sessions(id) ON DELETE RESTRICT,
    machine_boot_id uuid NOT NULL,
    root_key_sha256 text NOT NULL CHECK (root_key_sha256 ~ '^[0-9a-f]{64}$'),
    binding_digest text NOT NULL CHECK (binding_digest ~ '^sha256:[0-9a-f]{64}$'),
    guest_binding jsonb NOT NULL CHECK (octet_length(guest_binding::text)<=32768),
    created_at timestamptz NOT NULL DEFAULT clock_timestamp()
);
CREATE TABLE provider_runtime_cleanup_receipts (
    session_id uuid PRIMARY KEY REFERENCES provider_runtime_sessions(id) ON DELETE RESTRICT,
    machine_boot_id uuid NOT NULL,
    receipt_digest text NOT NULL UNIQUE CHECK (receipt_digest ~ '^[0-9a-f]{64}$'),
    receipt bytea NOT NULL CHECK (octet_length(receipt) BETWEEN 1 AND 131072),
    report jsonb NOT NULL CHECK (octet_length(report::text)<=32768),
    created_at timestamptz NOT NULL DEFAULT clock_timestamp()
);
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
        SELECT 1 FROM provider_runtime_cleanup_receipts WHERE session_id=OLD.id) THEN
        RAISE EXCEPTION 'stopped requires its durable authenticated root receipt';
    END IF;
    IF (NEW.state='active' AND NEW.interrupted_reason IS NOT NULL)
       OR (NEW.state<>'active' AND NEW.interrupted_reason IS NULL) THEN
        RAISE EXCEPTION 'a provider interruption requires its durable reason';
    END IF;
    RETURN NEW;
END $$;

CREATE TABLE provider_native_permissions (
    id uuid PRIMARY KEY,
    session_id uuid NOT NULL REFERENCES provider_runtime_sessions(id) ON DELETE RESTRICT,
    request_id jsonb NOT NULL CHECK (jsonb_typeof(request_id) IN ('string','number') AND octet_length(request_id::text)<=1024),
    call_id text NOT NULL CHECK (octet_length(call_id) BETWEEN 1 AND 200),
    request_digest text NOT NULL CHECK (request_digest ~ '^sha256:[0-9a-f]{64}$'),
    request_payload jsonb NOT NULL CHECK (octet_length(request_payload::text)<=131072),
    deadline timestamptz NOT NULL,
    created_at timestamptz NOT NULL DEFAULT clock_timestamp(),
    UNIQUE(session_id,request_id)
);
CREATE INDEX provider_native_permissions_session ON provider_native_permissions(session_id);
CREATE TABLE provider_native_permission_decisions (
    permission_id uuid PRIMARY KEY REFERENCES provider_native_permissions(id) ON DELETE RESTRICT,
    approved boolean NOT NULL,
    option_id text NOT NULL CHECK (octet_length(option_id) BETWEEN 1 AND 200),
    decided_by uuid NOT NULL REFERENCES users(id) ON DELETE RESTRICT,
    created_at timestamptz NOT NULL DEFAULT clock_timestamp()
);
CREATE TABLE provider_native_permission_delivery_intents (
    permission_id uuid PRIMARY KEY REFERENCES provider_native_permission_decisions(permission_id) ON DELETE RESTRICT,
    owner text NOT NULL CHECK (octet_length(owner) BETWEEN 1 AND 128),
    created_at timestamptz NOT NULL DEFAULT clock_timestamp()
);
CREATE TABLE provider_native_permission_invalidations (
    permission_id uuid PRIMARY KEY REFERENCES provider_native_permissions(id) ON DELETE RESTRICT,
    reason text NOT NULL CHECK (octet_length(reason) BETWEEN 1 AND 2000),
    created_at timestamptz NOT NULL DEFAULT clock_timestamp()
);

DO $$ DECLARE relation_name text; BEGIN
    FOREACH relation_name IN ARRAY ARRAY[
        'provider_runtime_launches','provider_runtime_cleanup_receipts',
        'provider_native_permissions','provider_native_permission_decisions',
        'provider_native_permission_delivery_intents','provider_native_permission_invalidations']
    LOOP
        EXECUTE format('CREATE TRIGGER %I BEFORE UPDATE OR DELETE ON %I FOR EACH ROW EXECUTE FUNCTION threads_append_only()', relation_name||'_append_only',relation_name);
        EXECUTE format('CREATE TRIGGER %I BEFORE TRUNCATE ON %I FOR EACH STATEMENT EXECUTE FUNCTION threads_append_only()', relation_name||'_no_truncate',relation_name);
    END LOOP;
END $$;

-- Reservation/ledger ownership identifies the accounting process; session ownership
-- identifies an immutable run. All other deferred consistency checks stay intact.
CREATE OR REPLACE FUNCTION gateway_accounting_consistent() RETURNS trigger LANGUAGE plpgsql AS $$
DECLARE
    r gateway_reservations; f gateway_finalizations; c model_calls;
    s provider_runtime_sessions; api text; measured_total bigint; expected_total numeric;
BEGIN
    IF TG_TABLE_NAME='model_calls' THEN
        SELECT * INTO c FROM model_calls WHERE id=NEW.id;
        IF c.purpose<>'gateway' THEN RETURN NULL; END IF;
        SELECT * INTO r FROM gateway_reservations WHERE model_call_id=c.id;
    ELSIF TG_TABLE_NAME='gateway_reservations' THEN
        SELECT * INTO r FROM gateway_reservations WHERE id=NEW.id;
        SELECT * INTO c FROM model_calls WHERE id=r.model_call_id;
    ELSE
        SELECT * INTO r FROM gateway_reservations WHERE id=NEW.reservation_id;
        SELECT * INTO c FROM model_calls WHERE id=r.model_call_id;
    END IF;
    IF r.id IS NULL OR c.id IS NULL OR c.purpose<>'gateway'
       OR (c.team_id,c.machine_id,c.user_id,c.thread_id,c.model,c.owner)
       IS DISTINCT FROM (r.team_id,r.machine_id,r.person_id,r.thread_id,r.model_route,r.owner) THEN
        RAISE EXCEPTION 'gateway attempt requires its matching reservation';
    END IF;
    IF r.created_at IS DISTINCT FROM c.started_at
       OR r.month IS DISTINCT FROM date_trunc('month',c.started_at AT TIME ZONE 'UTC')::date THEN
        RAISE EXCEPTION 'gateway admission instant and UTC budget month must match the ledger';
    END IF;
    SELECT * INTO s FROM provider_runtime_sessions WHERE id=r.session_id;
    IF s.id IS NULL OR (r.thread_id,r.team_id,r.machine_id,r.person_id,r.run_id,r.epoch,r.provider,r.model_route)
       IS DISTINCT FROM (s.thread_id,s.team_id,s.machine_id,s.person_id,s.run_id,s.epoch,s.provider,s.model_route) THEN
        RAISE EXCEPTION 'gateway reservation must match its immutable session';
    END IF;
    SELECT * INTO f FROM gateway_finalizations WHERE reservation_id=r.id;
    IF (c.outcome IS NULL) IS DISTINCT FROM (f.reservation_id IS NULL) THEN
        RAISE EXCEPTION 'gateway ledger and finalization must commit together';
    END IF;
    -- Pending measurements are unknown. In particular, a negative or zero
    -- provisional cost must never offset the separately held reservation.
    IF f.reservation_id IS NULL AND (c.input_tokens IS NOT NULL OR c.output_tokens IS NOT NULL
       OR c.cache_read_tokens IS NOT NULL OR c.cache_write_tokens IS NOT NULL OR c.cost_micros IS NOT NULL) THEN
        RAISE EXCEPTION 'pending gateway measurements require atomic finalization';
    END IF;
    IF f.reservation_id IS NOT NULL THEN
        IF c.outcome<>f.outcome OR (f.kind='exact' AND (c.cost_micros IS NULL OR c.cost_micros<>f.charged_micros))
           OR (f.kind<>'exact' AND (c.cost_micros IS NOT NULL OR f.charged_micros<>r.reserved_micros)) THEN
            RAISE EXCEPTION 'gateway measured cost and conservative charge must stay distinct';
        END IF;
        IF (c.input_tokens,c.output_tokens,c.cache_read_tokens,c.cache_write_tokens,c.cost_micros)
           IS DISTINCT FROM ((f.usage->>'input_tokens')::bigint,(f.usage->>'output_tokens')::bigint,
             (f.usage->>'cache_read_tokens')::bigint,(f.usage->>'cache_write_tokens')::bigint,(f.usage->>'cost_micros')::bigint)
           OR (f.kind='abandoned' AND f.usage IS NOT NULL) THEN
            RAISE EXCEPTION 'gateway ledger measurements must match retained terminal evidence';
        END IF;
        IF f.usage IS NOT NULL THEN
            measured_total := (f.usage->>'total_tokens')::bigint;
            api := s.binding_snapshot #>> '{snapshot,model_api}';
            IF jsonb_typeof(f.usage)<>'object' OR measured_total IS NULL OR measured_total<0
               OR coalesce(c.input_tokens,0)<0 OR coalesce(c.output_tokens,0)<0
               OR coalesce(c.cache_read_tokens,0)<0 OR coalesce(c.cache_write_tokens,0)<0
               OR api IS NULL OR api NOT IN ('openai_responses','openai_chat_completions','anthropic_messages')
               OR (f.kind='exact' AND (c.input_tokens IS NULL OR c.output_tokens IS NULL)) THEN
                RAISE EXCEPTION 'gateway measurement is incomplete, negative or has no pinned model API';
            END IF;
            expected_total := coalesce(c.input_tokens,0)::numeric+coalesce(c.output_tokens,0)::numeric;
            IF api='anthropic_messages' THEN
                expected_total := expected_total+coalesce(c.cache_read_tokens,0)::numeric+coalesce(c.cache_write_tokens,0)::numeric;
            ELSIF c.input_tokens IS NOT NULL AND coalesce(c.cache_read_tokens,0)::numeric+coalesce(c.cache_write_tokens,0)::numeric>c.input_tokens THEN
                RAISE EXCEPTION 'gateway cached input exceeds inclusive measured input';
            END IF;
            IF measured_total<expected_total
               OR (c.input_tokens IS NOT NULL AND c.output_tokens IS NOT NULL AND measured_total<>expected_total) THEN
                RAISE EXCEPTION 'gateway total must agree with its pinned model API';
            END IF;
        END IF;
    END IF;
    RETURN NULL;
END $$;

-- Root request nonces survive ingress/controller restarts. A signed request is
-- consumed before admission; failure never makes that old request replayable.
CREATE TABLE native_gateway_root_nonces (
    machine_id uuid NOT NULL REFERENCES machines(id) ON DELETE RESTRICT,
    machine_boot_id uuid NOT NULL,
    nonce text NOT NULL CHECK (nonce ~ '^[0-9a-f]{64}$'),
    session_id uuid NOT NULL REFERENCES provider_runtime_sessions(id) ON DELETE RESTRICT,
    request_digest text NOT NULL CHECK (request_digest ~ '^[0-9a-f]{64}$'),
    expires_at timestamptz NOT NULL,
    created_at timestamptz NOT NULL DEFAULT clock_timestamp(),
    PRIMARY KEY(machine_id,machine_boot_id,nonce)
);
CREATE TRIGGER native_gateway_root_nonces_append_only BEFORE UPDATE OR DELETE ON native_gateway_root_nonces FOR EACH ROW EXECUTE FUNCTION threads_append_only();
CREATE TRIGGER native_gateway_root_nonces_no_truncate BEFORE TRUNCATE ON native_gateway_root_nonces FOR EACH STATEMENT EXECUTE FUNCTION threads_append_only();
