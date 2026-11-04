-- A person's finding is evidence about the original job, not a new attempt.
CREATE TABLE job_reconciliations (
    id uuid PRIMARY KEY,
    job_type text NOT NULL CHECK (job_type IN ('teammate_ask', 'routine_firing')),
    job_id bigint NOT NULL,
    disposition text NOT NULL CHECK (disposition IN ('not_started', 'completed', 'partially_completed')),
    evidence text NOT NULL CHECK (length(evidence) BETWEEN 1 AND 2000),
    decided_by uuid NOT NULL REFERENCES users(id) ON DELETE RESTRICT,
    decided_at timestamptz NOT NULL DEFAULT clock_timestamp(),
    UNIQUE (job_type, job_id)
);
INSERT INTO redaction_stores (table_name, key_columns, key_types, text_columns, text_types, thread_column)
VALUES ('job_reconciliations', '{id}', '{uuid}', '{evidence}', '{text}', NULL);
CREATE TRIGGER job_reconciliations_no_update BEFORE UPDATE ON job_reconciliations FOR EACH ROW
    WHEN (NOT redaction_permits('job_reconciliations', to_jsonb(OLD), to_jsonb(NEW)))
    EXECUTE FUNCTION threads_append_only();
CREATE TRIGGER job_reconciliations_no_delete BEFORE DELETE ON job_reconciliations
    FOR EACH ROW EXECUTE FUNCTION threads_append_only();
CREATE TRIGGER job_reconciliations_no_truncate BEFORE TRUNCATE ON job_reconciliations
    FOR EACH STATEMENT EXECUTE FUNCTION threads_append_only();
