-- Measured self-improvement loop, slice 1 (docs/plans/self-improvement.md):
-- repository registration, signal idempotency, and the read-only observation
-- view. Postgres and the journal remain the single source of truth; these are
-- new kinds of journal state, not a second store or cache.
--
-- PR 1 of two. Lessons, proposals, the eval gate and the critic are PR 2.

-- PROVISIONAL NUMBER, not for a shared or production database. This file is
-- numbered 0085 only so it can be tested in an isolated candidate built on
-- commit 66e8730 (which ends at 0078). The shared checkout's migrations
-- 0079-0084 are uncommitted and may still change; their content and final
-- numbers are not fixed. At integration, renumber this file after those, and
-- verify a fresh database and an upgrade from the deployed schema with the
-- actual final migration sequence. This migration depends only on migrations
-- 0001 (teams, users), 0006 (threads, thread_events) and 0034
-- (threads_append_only), not on 0079-0084.

-- A team's stable opaque repository identity. Not a path, not a credential.
-- Uniqueness within a team is enforced by serialized owner-managed
-- registration in the application, not an unmeasured secondary index.
CREATE TABLE improvement_repositories (
    id         uuid PRIMARY KEY,
    team_id    uuid NOT NULL REFERENCES teams (id) ON DELETE RESTRICT,
    repo_key   text NOT NULL CHECK (length(repo_key) BETWEEN 1 AND 200),
    default_ref text NOT NULL CHECK (length(default_ref) BETWEEN 1 AND 200),
    created_by uuid NOT NULL REFERENCES users (id) ON DELETE RESTRICT,
    created_at timestamptz NOT NULL DEFAULT clock_timestamp()
);

-- A thread's repository association, declared by a team admin and checked only
-- for team ownership of both rows. NULL until the application records it; it
-- is never inferred from a working-directory path, and it does not inspect the
-- machine's repository contents. A repository deleted later clears it.
-- hearth:mutable-column threads.repo_id: team administrators can update the repository association.
ALTER TABLE threads
    ADD COLUMN repo_id uuid REFERENCES improvement_repositories (id) ON DELETE SET NULL;

-- One delayed signal for a source event, kind and detector version. A
-- contemporaneous signal (a `tool.result` carrying its own failure_class)
-- needs no row: it is the same journal event. A delayed signal (a run
-- outcome or a keep-rate observation) appends its own event and this key in
-- one transaction, so a crash rolls both back and a duplicate key makes a
-- retry fail closed. A newer observation may supersede an earlier one by
-- appending a new signal event for a different source; history is never
-- rewritten.
CREATE TABLE improvement_signal_keys (
    thread_id        uuid NOT NULL,
    source_seq       bigint NOT NULL,
    signal_kind      text NOT NULL CHECK (length(signal_kind) BETWEEN 1 AND 100),
    detector_version integer NOT NULL CHECK (detector_version > 0),
    signal_seq       bigint NOT NULL CHECK (signal_seq > source_seq),
    PRIMARY KEY (thread_id, source_seq, signal_kind, detector_version),
    FOREIGN KEY (thread_id, source_seq) REFERENCES thread_events (thread_id, seq) ON DELETE RESTRICT,
    FOREIGN KEY (thread_id, signal_seq) REFERENCES thread_events (thread_id, seq) ON DELETE RESTRICT
);
CREATE TRIGGER improvement_signal_keys_no_change
    BEFORE UPDATE OR DELETE ON improvement_signal_keys
    FOR EACH ROW EXECUTE FUNCTION threads_append_only();
CREATE TRIGGER improvement_signal_keys_no_truncate
    BEFORE TRUNCATE ON improvement_signal_keys
    FOR EACH STATEMENT EXECUTE FUNCTION threads_append_only();

-- Read-only, non-materialized projection of the signals, for the weekly
-- report. It is neither a table nor a cache: it re-reads the journal every
-- time, and the report must run it in a REPEATABLE READ READ ONLY snapshot
-- with an explicit, pre-authorized team and repo scope. Columns:
--   team_id, machine_id, repo_id, observed_at, signal_kind, thread_id, run_seq, tool,
--   model_binding, detector_version, failure_class, tool_failed, pattern_key,
--   kept, eligible_lines, unavailable_reason.
-- A row with a NULL repo_id (no declared repository association) or a NULL
-- failure_class (unclassified) is shown as unknown, never attributed.
CREATE VIEW improvement_signal_observations AS
SELECT
    t.team_id,
    t.machine_id AS machine_id,
    (e.payload->>'repo_id')::uuid AS repo_id,
    e.at AS observed_at,
    e.kind AS signal_kind,
    e.thread_id,
    COALESCE(
        (e.payload->>'run_seq')::bigint,
        (SELECT max(se.seq) FROM thread_events se
          WHERE se.thread_id = e.thread_id AND se.seq <= e.seq AND se.kind = 'turn.started')
    ) AS run_seq,
    e.payload->>'tool' AS tool,
    e.payload->>'model_binding' AS model_binding,
    (e.payload->>'detector_version')::integer AS detector_version,
    e.payload->>'failure_class' AS failure_class,
    COALESCE((e.payload->>'is_error')::boolean, false) AS tool_failed,
    e.payload->>'pattern_key' AS pattern_key,
    (e.payload->>'kept')::bigint AS kept,
    (e.payload->>'eligible_lines')::bigint AS eligible_lines,
    e.payload->>'unavailable_reason' AS unavailable_reason
FROM thread_events e
JOIN threads t ON t.id = e.thread_id
WHERE e.kind IN ('tool.result', 'improvement.run_outcome', 'improvement.keep_rate');
