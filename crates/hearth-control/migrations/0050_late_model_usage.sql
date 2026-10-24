-- Recovery may abandon a call before its original owner can persist an already
-- received response. Keep that terminal row immutable and append measured usage
-- to the existing integrity-chained journal. One call can be observed only once.
CREATE UNIQUE INDEX thread_events_late_model_usage
    ON thread_events (((payload->>'model_call')::bigint))
    WHERE kind = 'model.usage_observed';

CREATE FUNCTION late_model_usage_valid() RETURNS trigger
LANGUAGE plpgsql AS $$
DECLARE
    c model_calls;
    field text;
    measured jsonb;
BEGIN
    IF TG_OP = 'UPDATE' THEN
        IF OLD.kind = 'model.usage_observed' OR NEW.kind = 'model.usage_observed' THEN
            RAISE EXCEPTION 'late model usage is immutable';
        END IF;
        RETURN NEW;
    END IF;
    IF NEW.kind <> 'model.usage_observed' THEN RETURN NEW; END IF;
    SELECT * INTO c FROM model_calls WHERE id = (NEW.payload->>'model_call')::bigint;
    IF c.id IS NULL OR c.thread_id <> NEW.thread_id OR c.outcome IS DISTINCT FROM 'abandoned'
       OR c.purpose NOT IN ('turn', 'compress') OR NEW.actor_kind <> 'system'
       OR c.input_tokens IS NOT NULL OR c.output_tokens IS NOT NULL
       OR c.cache_read_tokens IS NOT NULL OR c.cache_write_tokens IS NOT NULL
       OR c.cost_micros IS NOT NULL THEN
        RAISE EXCEPTION 'late usage must identify an abandoned, unmeasured model call';
    END IF;
    measured := NEW.payload->'usage';
    IF jsonb_typeof(NEW.payload->'model_call') IS DISTINCT FROM 'number'
       OR NEW.payload - 'model_call' - 'usage' <> '{}'::jsonb
       OR jsonb_typeof(measured) IS DISTINCT FROM 'object'
       OR measured - 'total_tokens' - 'input_tokens' - 'output_tokens'
                   - 'cache_read_tokens' - 'cache_write_tokens' - 'cost_micros' <> '{}'::jsonb
       OR jsonb_typeof(measured->'total_tokens') IS DISTINCT FROM 'number'
       OR (measured->>'total_tokens')::bigint < 0 THEN
        RAISE EXCEPTION 'late usage requires numeric measurements only';
    END IF;
    FOREACH field IN ARRAY ARRAY['input_tokens', 'output_tokens', 'cache_read_tokens', 'cache_write_tokens', 'cost_micros'] LOOP
        IF NOT (measured ? field) OR (measured->field <> 'null'::jsonb AND
           (jsonb_typeof(measured->field) <> 'number' OR (measured->>field)::bigint < 0)) THEN
            RAISE EXCEPTION 'invalid late usage measurement %', field;
        END IF;
    END LOOP;
    RETURN NEW;
END $$;
CREATE TRIGGER late_model_usage_valid BEFORE INSERT OR UPDATE ON thread_events
    FOR EACH ROW EXECUTE FUNCTION late_model_usage_valid();

-- The original outcome, attribution and settlement time stay authoritative.
-- Readers see late measured cost/tokens without counting another model attempt.
CREATE VIEW model_calls_accounted AS
SELECT c.id, c.started_at, c.finished_at, c.thread_id, c.team_id, c.machine_id,
       c.user_id, c.purpose, c.model, c.owner, c.outcome,
       coalesce(c.input_tokens, (e.payload->'usage'->>'input_tokens')::bigint) AS input_tokens,
       coalesce(c.output_tokens, (e.payload->'usage'->>'output_tokens')::bigint) AS output_tokens,
       coalesce(c.cache_read_tokens, (e.payload->'usage'->>'cache_read_tokens')::bigint) AS cache_read_tokens,
       coalesce(c.cache_write_tokens, (e.payload->'usage'->>'cache_write_tokens')::bigint) AS cache_write_tokens,
       coalesce(c.cost_micros, (e.payload->'usage'->>'cost_micros')::bigint) AS cost_micros,
       c.error
FROM model_calls c LEFT JOIN thread_events e
  ON e.kind = 'model.usage_observed' AND e.thread_id = c.thread_id
 AND CASE WHEN e.kind = 'model.usage_observed' THEN (e.payload->>'model_call')::bigint END = c.id;
