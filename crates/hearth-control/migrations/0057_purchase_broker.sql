-- Durable foreground purchase identity; protocol material is private to serving.
CREATE TABLE payment_requests (
    id uuid PRIMARY KEY,
    person_id uuid NOT NULL REFERENCES users(id) ON DELETE RESTRICT,
    thread_id uuid NOT NULL REFERENCES threads(id) ON DELETE RESTRICT,
    wallet_id uuid NOT NULL REFERENCES wallet_links(id) ON DELETE RESTRICT,
    wallet_address text NOT NULL,
    chain_id bigint NOT NULL,
    service jsonb NOT NULL CHECK (jsonb_typeof(service)='object'),
    arguments jsonb NOT NULL CHECK (jsonb_typeof(arguments)='object'),
    state text NOT NULL CHECK (state IN ('preparing','quoted','approved','submitted','uncertain','completed','failed','cancelled')),
    quote jsonb,
    prepared jsonb,
    signing jsonb,
    payment_required jsonb,
    retail jsonb,
    allowance_id uuid REFERENCES commerce_allowances(id) ON DELETE RESTRICT,
    wallet_armed boolean NOT NULL DEFAULT false,
    dispatch_claimed boolean NOT NULL DEFAULT false,
    fulfillment_claimed boolean NOT NULL DEFAULT false,
    result jsonb,
    receipt jsonb,
    error text,
    created_at timestamptz NOT NULL DEFAULT clock_timestamp(),
    updated_at timestamptz NOT NULL DEFAULT clock_timestamp()
);
CREATE INDEX payment_requests_person_thread ON payment_requests(person_id,thread_id,created_at,id);
CREATE FUNCTION payment_request_fixed() RETURNS trigger LANGUAGE plpgsql AS $$
BEGIN
    IF (to_jsonb(NEW)-ARRAY['state','quote','prepared','signing','payment_required','retail','allowance_id','wallet_armed','dispatch_claimed','fulfillment_claimed','result','receipt','error','updated_at'])
       IS DISTINCT FROM (to_jsonb(OLD)-ARRAY['state','quote','prepared','signing','payment_required','retail','allowance_id','wallet_armed','dispatch_claimed','fulfillment_claimed','result','receipt','error','updated_at'])
       OR (OLD.quote IS NOT NULL AND ROW(NEW.quote,NEW.prepared,NEW.signing,NEW.payment_required,NEW.retail) IS DISTINCT FROM ROW(OLD.quote,OLD.prepared,OLD.signing,OLD.payment_required,OLD.retail))
       OR (OLD.allowance_id IS NOT NULL AND NEW.allowance_id IS DISTINCT FROM OLD.allowance_id)
       OR (OLD.wallet_armed AND NOT NEW.wallet_armed)
       OR (OLD.dispatch_claimed AND NOT NEW.dispatch_claimed)
       OR (OLD.fulfillment_claimed AND NOT NEW.fulfillment_claimed) THEN
        RAISE EXCEPTION 'purchase identity and execution claims are immutable';
    END IF;
    IF NEW.state <> OLD.state AND NOT (
        (OLD.state='preparing' AND NEW.state IN ('quoted','failed','cancelled')) OR
        (OLD.state='quoted' AND (NEW.state IN ('approved','cancelled') OR (NEW.state='submitted' AND NEW.wallet_armed))) OR
        (OLD.state='approved' AND NEW.state IN ('submitted','uncertain','cancelled')) OR
        (OLD.state='submitted' AND NEW.state IN ('uncertain','completed','failed')) OR
        (OLD.state='uncertain' AND NEW.state IN ('submitted','completed','failed'))
    ) THEN RAISE EXCEPTION 'purchase state cannot be rewound'; END IF;
    RETURN NEW;
END $$;
CREATE TRIGGER payment_request_fixed BEFORE UPDATE ON payment_requests FOR EACH ROW EXECUTE FUNCTION payment_request_fixed();
CREATE TRIGGER payment_request_no_delete BEFORE DELETE ON payment_requests FOR EACH ROW EXECUTE FUNCTION threads_append_only();
CREATE TRIGGER payment_request_no_truncate BEFORE TRUNCATE ON payment_requests FOR EACH STATEMENT EXECUTE FUNCTION threads_append_only();

ALTER TABLE commerce_events DROP CONSTRAINT commerce_events_payment_state_check;
ALTER TABLE commerce_events ADD CONSTRAINT commerce_events_payment_state_check CHECK (payment_state IN ('reserved','submitted','uncertain','settled','cancelled'));

CREATE TABLE commerce_retail_accounting (
    purchase_id uuid PRIMARY KEY REFERENCES commerce_purchases(id) ON DELETE RESTRICT,
    retail_units bigint NOT NULL CHECK (retail_units > 0),
    quoted_wholesale_units bigint NOT NULL CHECK (quoted_wholesale_units >= 0),
    wholesale_units bigint CHECK (wholesale_units >= 0),
    fulfillment text NOT NULL CHECK (fulfillment IN ('succeeded','failed','uncertain')),
    created_at timestamptz NOT NULL DEFAULT clock_timestamp()
);
CREATE TRIGGER commerce_retail_accounting_immutable BEFORE UPDATE OR DELETE ON commerce_retail_accounting FOR EACH ROW EXECUTE FUNCTION threads_append_only();
CREATE TRIGGER commerce_retail_accounting_no_truncate BEFORE TRUNCATE ON commerce_retail_accounting FOR EACH STATEMENT EXECUTE FUNCTION threads_append_only();
