-- Comparison calls are distinct ledger entries, not ordinary agent turns.
ALTER TABLE model_calls DROP CONSTRAINT model_calls_purpose_check;
ALTER TABLE model_calls ADD CONSTRAINT model_calls_purpose_check
    CHECK (purpose IN ('turn', 'compress', 'gateway', 'eval', 'comparison'));

CREATE TABLE comparison_reservations (
    model_call_id bigint PRIMARY KEY REFERENCES model_calls(id) ON DELETE RESTRICT,
    reserved_micros bigint NOT NULL CHECK (reserved_micros > 0),
    month date NOT NULL CHECK (extract(day FROM month) = 1)
);
CREATE TRIGGER comparison_reservations_immutable BEFORE UPDATE OR DELETE ON comparison_reservations
    FOR EACH ROW EXECUTE FUNCTION threads_append_only();
CREATE TRIGGER comparison_reservations_no_truncate BEFORE TRUNCATE ON comparison_reservations
    FOR EACH STATEMENT EXECUTE FUNCTION threads_append_only();

CREATE FUNCTION comparison_accounting_consistent() RETURNS trigger LANGUAGE plpgsql AS $$
DECLARE c model_calls; r comparison_reservations;
BEGIN
    IF TG_TABLE_NAME = 'model_calls' THEN
        SELECT * INTO c FROM model_calls WHERE id = NEW.id;
        IF c.purpose <> 'comparison' THEN RETURN NULL; END IF;
        SELECT * INTO r FROM comparison_reservations WHERE model_call_id = c.id;
    ELSE
        SELECT * INTO r FROM comparison_reservations WHERE model_call_id = NEW.model_call_id;
        SELECT * INTO c FROM model_calls WHERE id = r.model_call_id;
    END IF;
    IF c.id IS NULL OR r.model_call_id IS NULL OR c.purpose <> 'comparison'
       OR r.month <> date_trunc('month', c.started_at AT TIME ZONE 'UTC')::date THEN
        RAISE EXCEPTION 'comparison ledger call requires its matching monthly reservation';
    END IF;
    RETURN NULL;
END $$;
CREATE CONSTRAINT TRIGGER comparison_ledger_consistent AFTER INSERT OR UPDATE ON model_calls
    DEFERRABLE INITIALLY DEFERRED FOR EACH ROW EXECUTE FUNCTION comparison_accounting_consistent();
CREATE CONSTRAINT TRIGGER comparison_reservation_consistent AFTER INSERT ON comparison_reservations
    DEFERRABLE INITIALLY DEFERRED FOR EACH ROW EXECUTE FUNCTION comparison_accounting_consistent();
