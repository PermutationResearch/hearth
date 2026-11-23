-- One explicit owner decision for completed historical usage whose price was not recorded.
CREATE TABLE gateway_unpriced_baselines (
    team_id uuid PRIMARY KEY REFERENCES teams(id) ON DELETE RESTRICT,
    approved_by uuid NOT NULL REFERENCES users(id) ON DELETE RESTRICT,
    cutoff timestamptz NOT NULL DEFAULT clock_timestamp(),
    unpriced_calls bigint NOT NULL CHECK (unpriced_calls >= 0)
);
CREATE TRIGGER gateway_unpriced_baselines_immutable BEFORE UPDATE OR DELETE ON gateway_unpriced_baselines
    FOR EACH ROW EXECUTE FUNCTION threads_append_only();
CREATE TRIGGER gateway_unpriced_baselines_no_truncate BEFORE TRUNCATE ON gateway_unpriced_baselines
    FOR EACH STATEMENT EXECUTE FUNCTION threads_append_only();
