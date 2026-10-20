-- A gateway attempt has the same immutable model_calls identity and one
-- append-only finalization. Monetary conservative charges remain separate
-- from provider-measured usage/cost; uncertainty never becomes free usage.
ALTER TABLE model_calls DROP CONSTRAINT model_calls_purpose_check;
ALTER TABLE model_calls ADD CONSTRAINT model_calls_purpose_check
    CHECK (purpose IN ('turn','compress','gateway'));

CREATE TABLE gateway_budgets (
    team_id uuid NOT NULL REFERENCES teams(id) ON DELETE RESTRICT,
    person_id uuid REFERENCES users(id) ON DELETE RESTRICT,
    month date NOT NULL DEFAULT (date_trunc('month',clock_timestamp() AT TIME ZONE 'UTC'))::date,
    subject text GENERATED ALWAYS AS (coalesce(person_id::text,'team')) STORED,
    limit_micros bigint NOT NULL CHECK (limit_micros>=0),
    updated_at timestamptz NOT NULL DEFAULT clock_timestamp(),
    PRIMARY KEY(team_id,month,subject),
    CHECK (extract(day FROM month)=1)
);
CREATE TABLE gateway_reservations (
    id uuid PRIMARY KEY,
    model_call_id bigint NOT NULL UNIQUE REFERENCES model_calls(id) ON DELETE RESTRICT,
    session_id uuid NOT NULL,
    thread_id uuid NOT NULL,
    team_id uuid NOT NULL REFERENCES teams(id) ON DELETE RESTRICT,
    machine_id uuid NOT NULL REFERENCES machines(id) ON DELETE RESTRICT,
    person_id uuid NOT NULL REFERENCES users(id) ON DELETE RESTRICT,
    run_id uuid NOT NULL,
    epoch bigint NOT NULL CHECK (epoch>0),
    provider text NOT NULL CHECK (octet_length(provider) BETWEEN 1 AND 64),
    model_route text NOT NULL CHECK (octet_length(model_route) BETWEEN 1 AND 128),
    owner text NOT NULL CHECK (octet_length(owner) BETWEEN 1 AND 128),
    month date NOT NULL DEFAULT (date_trunc('month',clock_timestamp() AT TIME ZONE 'UTC'))::date,
    reserved_micros bigint NOT NULL CHECK (reserved_micros>0),
    idle_timeout_secs integer NOT NULL CHECK (idle_timeout_secs BETWEEN 1 AND 300),
    created_at timestamptz NOT NULL DEFAULT clock_timestamp(),
    last_activity_at timestamptz NOT NULL DEFAULT clock_timestamp(),
    FOREIGN KEY(session_id,thread_id) REFERENCES provider_runtime_sessions(id,thread_id) ON DELETE RESTRICT,
    FOREIGN KEY(session_id,epoch) REFERENCES provider_runtime_sessions(id,epoch) ON DELETE RESTRICT
);
CREATE INDEX gateway_reservations_budget ON gateway_reservations(team_id,month,person_id);
CREATE TABLE gateway_finalizations (
    reservation_id uuid PRIMARY KEY REFERENCES gateway_reservations(id) ON DELETE RESTRICT,
    kind text NOT NULL CHECK (kind IN ('exact','unknown','abandoned')),
    outcome text NOT NULL CHECK (outcome IN ('ok','error','cancelled','abandoned')),
    charged_micros bigint NOT NULL CHECK (charged_micros>=0),
    usage jsonb CHECK (usage IS NULL OR octet_length(usage::text)<=2048),
    created_at timestamptz NOT NULL DEFAULT clock_timestamp(),
    CHECK ((kind='abandoned')=(outcome='abandoned'))
);
CREATE TRIGGER gateway_finalizations_append_only BEFORE UPDATE OR DELETE ON gateway_finalizations
    FOR EACH ROW EXECUTE FUNCTION threads_append_only();
CREATE TRIGGER gateway_finalizations_no_truncate BEFORE TRUNCATE ON gateway_finalizations
    FOR EACH STATEMENT EXECUTE FUNCTION threads_append_only();
CREATE TRIGGER gateway_reservations_no_delete BEFORE DELETE ON gateway_reservations
    FOR EACH ROW EXECUTE FUNCTION threads_append_only();
CREATE TRIGGER gateway_reservations_no_truncate BEFORE TRUNCATE ON gateway_reservations
    FOR EACH STATEMENT EXECUTE FUNCTION threads_append_only();
CREATE FUNCTION gateway_reservation_fixed() RETURNS trigger LANGUAGE plpgsql AS $$
BEGIN
    IF (to_jsonb(NEW)-'last_activity_at') IS DISTINCT FROM (to_jsonb(OLD)-'last_activity_at')
       OR NEW.last_activity_at<OLD.last_activity_at
       OR EXISTS(SELECT 1 FROM gateway_finalizations WHERE reservation_id=OLD.id) THEN
        RAISE EXCEPTION 'gateway reservation identity and terminal activity are immutable';
    END IF;
    RETURN NEW;
END $$;
CREATE TRIGGER gateway_reservation_fixed BEFORE UPDATE ON gateway_reservations
    FOR EACH ROW EXECUTE FUNCTION gateway_reservation_fixed();

-- Deferred so API settlement can append evidence then finish the shared ledger
-- atomically. Legacy ledger abandonment must exclude gateway rows and invoke
-- GatewayAccounting::recover instead; a separate ledger finish fails closed.
CREATE FUNCTION gateway_accounting_consistent() RETURNS trigger LANGUAGE plpgsql AS $$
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
    IF s.id IS NULL OR (r.thread_id,r.team_id,r.machine_id,r.person_id,r.run_id,r.epoch,r.provider,r.model_route,r.owner)
       IS DISTINCT FROM (s.thread_id,s.team_id,s.machine_id,s.person_id,s.run_id,s.epoch,s.provider,s.model_route,s.owner) THEN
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
CREATE CONSTRAINT TRIGGER gateway_ledger_consistent AFTER INSERT OR UPDATE ON model_calls
    DEFERRABLE INITIALLY DEFERRED FOR EACH ROW EXECUTE FUNCTION gateway_accounting_consistent();
CREATE CONSTRAINT TRIGGER gateway_reservation_consistent AFTER INSERT ON gateway_reservations
    DEFERRABLE INITIALLY DEFERRED FOR EACH ROW EXECUTE FUNCTION gateway_accounting_consistent();
CREATE CONSTRAINT TRIGGER gateway_finalization_consistent AFTER INSERT ON gateway_finalizations
    DEFERRABLE INITIALLY DEFERRED FOR EACH ROW EXECUTE FUNCTION gateway_accounting_consistent();
