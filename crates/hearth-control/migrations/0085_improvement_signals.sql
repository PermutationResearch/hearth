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
-- 0001 (teams, users), 0006 (threads, thread_events), 0034
-- (threads_append_only), and 0052 (Fleet evidence), not on 0079-0084.

-- The label is not evidence. Identity comes from the published Fleet run's
-- configured machine, repository path and target ref, not a remote URL.
-- Uniqueness within a team is enforced by serialized owner-managed
-- registration in the application, not an unmeasured secondary index.
CREATE TABLE improvement_repositories (
    id         uuid PRIMARY KEY,
    team_id    uuid NOT NULL REFERENCES teams (id) ON DELETE RESTRICT,
    repo_key   text NOT NULL CHECK (length(repo_key) BETWEEN 1 AND 200),
    default_ref text NOT NULL CHECK (length(default_ref) BETWEEN 1 AND 200),
    fleet_run_id uuid REFERENCES fleet_runs (id) ON DELETE RESTRICT,
    created_by uuid NOT NULL REFERENCES users (id) ON DELETE RESTRICT,
    created_at timestamptz NOT NULL DEFAULT clock_timestamp()
);

-- NULL until a published Fleet worker is matched to a registered Fleet
-- identity. The binding is set once and covers that worker's prior events.
-- hearth:mutable-column threads.repo_id: a verified Fleet association is set after publication.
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
-- Recheck the immutable Fleet publication and its attempt-bound receipts.
-- The configured machine/path/ref identifies the checkout, not a remote URL.
CREATE VIEW improvement_fleet_publications AS
SELECT g.id AS integration_id, a.worker_thread, run.id AS run_id,
       run.team_id, run.machine_id, run.repo, run.target_ref
FROM fleet_integrations g
JOIN fleet_attempts a ON a.id = g.attempt_id AND a.state = 'integrated'
JOIN fleet_items i ON i.id = a.item_id AND i.active_attempt = a.id AND i.state = 'integrated'
JOIN fleet_runs run ON run.id = i.run_id
JOIN threads t ON t.id = a.worker_thread AND t.id = a.id
  AND t.team_id = run.team_id AND t.machine_id = run.machine_id
  AND t.started_by = run.started_by AND t.parent_thread_id = run.coordinator
JOIN threads coordinator ON coordinator.id = run.coordinator
  AND coordinator.team_id = run.team_id AND coordinator.machine_id = run.machine_id
  AND coordinator.started_by = run.started_by
WHERE g.state = 'published' AND g.verification->>'status' = '0'
  AND a.base_head IS NOT NULL AND a.proposal_head IS NOT NULL
  AND a.receipt->>'attempt' = a.id::text AND a.receipt->>'epoch' = a.epoch::text
  AND (a.receipt->>'manifest_sha256') ~ '^[0-9a-f]{64}$'
  AND (a.receipt->>'bundle_sha256') ~ '^[0-9a-f]{64}$'
  AND g.verification#>>'{candidate,commit}' = g.candidate_head
  AND g.verification#>>'{candidate,parent}' = g.expected_head
  AND g.verification#>>'{candidate,proposal,head}' = a.proposal_head
  AND g.verification#>>'{candidate,proposal,base}' = a.base_head
  AND g.verification#>>'{candidate,proposal,attempt}' = a.id::text
  AND g.verification#>>'{candidate,proposal,epoch}' = a.epoch::text
  AND g.verification#>>'{candidate,manifest_sha256}' = a.receipt->>'manifest_sha256'
  AND g.verification#>>'{candidate,bundle_sha256}' = a.receipt->>'bundle_sha256';

-- An unanchored declaration or arbitrary thread.repo_id cannot contribute
-- attributed observations without a matching published Fleet worker.
CREATE VIEW improvement_verified_thread_repositories AS
SELECT DISTINCT t.id AS thread_id, ir.id AS repo_id
FROM threads t
JOIN improvement_repositories ir ON ir.id = t.repo_id AND ir.team_id = t.team_id
JOIN fleet_runs anchor ON anchor.id = ir.fleet_run_id AND anchor.team_id = ir.team_id
JOIN improvement_fleet_publications p ON p.worker_thread = t.id AND p.team_id = ir.team_id
  AND p.machine_id = anchor.machine_id AND p.repo = anchor.repo
  AND p.target_ref = anchor.target_ref AND p.target_ref = ir.default_ref;

CREATE VIEW improvement_signal_observations AS
SELECT
    t.team_id,
    t.machine_id AS machine_id,
    verified.repo_id AS repo_id,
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
LEFT JOIN improvement_verified_thread_repositories verified ON verified.thread_id = t.id
WHERE e.kind IN ('tool.result', 'improvement.run_outcome', 'improvement.keep_rate');
