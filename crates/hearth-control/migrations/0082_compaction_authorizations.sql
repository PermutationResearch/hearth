-- A deliberate decision permits future compaction; it does not start a call.
CREATE TABLE compaction_authorizations (
    model_call_id bigint PRIMARY KEY REFERENCES model_calls(id) ON DELETE RESTRICT,
    reconciliation_id uuid NOT NULL UNIQUE REFERENCES job_reconciliations(id) ON DELETE RESTRICT,
    authorized_by uuid NOT NULL REFERENCES users(id) ON DELETE RESTRICT,
    authorized_at timestamptz NOT NULL DEFAULT clock_timestamp()
);
CREATE TRIGGER compaction_authorizations_no_update BEFORE UPDATE ON compaction_authorizations
    FOR EACH ROW EXECUTE FUNCTION threads_append_only();
CREATE TRIGGER compaction_authorizations_no_delete BEFORE DELETE ON compaction_authorizations
    FOR EACH ROW EXECUTE FUNCTION threads_append_only();
CREATE TRIGGER compaction_authorizations_no_truncate BEFORE TRUNCATE ON compaction_authorizations
    FOR EACH STATEMENT EXECUTE FUNCTION threads_append_only();
