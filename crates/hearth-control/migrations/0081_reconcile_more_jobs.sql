-- The existing numeric keys remain unchanged; other workers have UUID or
-- composite identifiers. A finding never changes or requeues the original job.
ALTER TABLE job_reconciliations DROP CONSTRAINT job_reconciliations_job_type_check;
ALTER TABLE job_reconciliations ALTER COLUMN job_id DROP NOT NULL;
ALTER TABLE job_reconciliations ADD COLUMN job_key text;
ALTER TABLE job_reconciliations ADD CONSTRAINT job_reconciliations_target_check CHECK (
    (job_type IN ('teammate_ask', 'routine_firing') AND job_id IS NOT NULL AND job_key IS NULL)
    OR (job_type IN ('evaluation', 'compaction', 'redaction_shard', 'redaction_sweep')
        AND job_id IS NULL AND job_key IS NOT NULL AND length(job_key) BETWEEN 1 AND 100)
);
ALTER TABLE job_reconciliations ADD CONSTRAINT job_reconciliations_job_key_unique UNIQUE (job_type, job_key);
