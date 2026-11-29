-- Record time to first streamed text on the model call itself, so the team
-- benchmarks can separate prefill (dispatch to first delta) from decode (the
-- rest) without reading OpenTelemetry spans. Nullable: a call that produced
-- no text, and every row written before this migration, has no measurement.
ALTER TABLE model_calls
    ADD COLUMN first_delta_ms bigint
    CHECK (first_delta_ms IS NULL OR first_delta_ms >= 0);
