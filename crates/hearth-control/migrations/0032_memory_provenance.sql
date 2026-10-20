-- Where each memory summary came from. A summary is derived from the journal
-- (through the memory log); its digest covers what it was made from (a
-- leaf's message, or its two children's lines) and the line itself, so a
-- check can tell when a stored line no longer matches its sources. A line a
-- model call produced names that call (the ledger row holds the model and
-- its cost), and a compressor's line the digest of the prompts it ran under.
-- Rows stored before this migration keep NULLs: their provenance was never
-- recorded. The table stays insert-only (0006).

ALTER TABLE thread_memory_nodes
    ADD COLUMN digest        text CHECK (digest ~ '^[0-9a-f]{64}$'),
    ADD COLUMN model_call    bigint REFERENCES model_calls(id) ON DELETE RESTRICT,
    ADD COLUMN prompt_sha256 text CHECK (prompt_sha256 ~ '^[0-9a-f]{64}$'),
    ADD COLUMN made_at       timestamptz;

-- Only rows written from now on get a time.
ALTER TABLE thread_memory_nodes ALTER COLUMN made_at SET DEFAULT clock_timestamp();

ALTER TABLE thread_memory_nodes ADD CONSTRAINT thread_memory_nodes_compressor_made
    CHECK (digest IS NULL OR source <> 'compressor'
           OR (model_call IS NOT NULL AND prompt_sha256 IS NOT NULL));
