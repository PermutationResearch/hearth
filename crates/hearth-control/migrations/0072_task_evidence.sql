-- Task evidence links are separate from task history: task viewers can read
-- history even when they cannot read a linked personal note or thread.
-- Link and receipt insertions have no effect on the task or on memory.
CREATE TABLE task_evidence_links (
    id uuid PRIMARY KEY,
    task_id bigint NOT NULL REFERENCES machine_tasks(id) ON DELETE RESTRICT,
    note_id bigint REFERENCES notes(id) ON DELETE RESTRICT,
    thread_id uuid,
    memory_level integer,
    memory_idx bigint,
    source_seq bigint,
    linked_by uuid NOT NULL REFERENCES users(id) ON DELETE RESTRICT,
    linked_at timestamptz NOT NULL DEFAULT clock_timestamp(),
    FOREIGN KEY (thread_id, memory_level, memory_idx)
        REFERENCES thread_memory_nodes(thread_id, level, idx) ON DELETE RESTRICT,
    FOREIGN KEY (thread_id, source_seq)
        REFERENCES thread_events(thread_id, seq) ON DELETE RESTRICT,
    CHECK ((note_id IS NOT NULL AND thread_id IS NULL AND memory_level IS NULL AND memory_idx IS NULL AND source_seq IS NULL)
        OR (note_id IS NULL AND thread_id IS NOT NULL AND memory_level IS NOT NULL AND memory_idx IS NOT NULL AND source_seq IS NOT NULL))
);
CREATE INDEX task_evidence_links_task ON task_evidence_links(task_id, linked_at, id);

-- A separate receipt is required: evaluation runs and summary digests are
-- not factual verification. A receipt binds the exact claim bytes and names
-- both its verifier and a journal event containing the supporting evidence.
-- There is deliberately no receipt-creation API in this feature.
CREATE TABLE task_evidence_receipts (
    id uuid PRIMARY KEY,
    link_id uuid NOT NULL REFERENCES task_evidence_links(id) ON DELETE RESTRICT,
    claim_sha256 text NOT NULL CHECK (claim_sha256 ~ '^[0-9a-f]{64}$'),
    verified_by uuid NOT NULL REFERENCES users(id) ON DELETE RESTRICT,
    evidence_sha256 text NOT NULL CHECK (evidence_sha256 ~ '^[0-9a-f]{64}$'),
    evidence_thread uuid NOT NULL,
    evidence_seq bigint NOT NULL,
    verified_at timestamptz NOT NULL DEFAULT clock_timestamp(),
    FOREIGN KEY (evidence_thread, evidence_seq) REFERENCES thread_events(thread_id, seq) ON DELETE RESTRICT
);
CREATE INDEX task_evidence_receipts_link ON task_evidence_receipts(link_id);
CREATE TRIGGER task_evidence_links_append_only BEFORE UPDATE OR DELETE ON task_evidence_links
    FOR EACH ROW EXECUTE FUNCTION threads_append_only();
CREATE TRIGGER task_evidence_receipts_append_only BEFORE UPDATE OR DELETE ON task_evidence_receipts
    FOR EACH ROW EXECUTE FUNCTION threads_append_only();
CREATE TRIGGER task_evidence_links_no_truncate BEFORE TRUNCATE ON task_evidence_links
    FOR EACH STATEMENT EXECUTE FUNCTION threads_append_only();
CREATE TRIGGER task_evidence_receipts_no_truncate BEFORE TRUNCATE ON task_evidence_receipts
    FOR EACH STATEMENT EXECUTE FUNCTION threads_append_only();

-- The task history records the action without exposing a restricted source.
ALTER TABLE task_events DROP CONSTRAINT task_events_kind_check;
ALTER TABLE task_events ADD CONSTRAINT task_events_kind_check
    CHECK (kind IN ('created', 'claimed', 'released', 'closed', 'evidence_linked'));
