-- Measured self-improvement loop, slice 2: Fleet-verified repository
-- attribution (docs/operations/improvement-reporting.md). Migration 0085 is
-- applied and checksummed, so what the keep-rate observer needs is added here.
-- Versions 87-88 are reserved for this work (docs/decisions/guest-egress.md).
--
-- Depends on 0052 (Fleet evidence) and 0085 (improvement_repositories,
-- threads.repo_id, improvement_signal_keys, improvement_signal_observations).

-- The label is not evidence. Identity comes from a published Fleet run's
-- configured machine, repository path and target ref, not a remote URL. NULL
-- until the first published Fleet worker is associated; the application then
-- anchors the label to that run, and later associations must match it.
-- improvement_repositories has no column-list guard trigger, so no
-- hearth:mutable-column declaration is needed for this column.
ALTER TABLE improvement_repositories
    ADD COLUMN fleet_run_id uuid REFERENCES fleet_runs (id) ON DELETE RESTRICT;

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

-- The observation view of 0085, unchanged except that repo_id now comes from
-- the verified association, never from the event payload or an unverified
-- threads.repo_id. Column names, types and order are those of 0085, as
-- CREATE OR REPLACE VIEW requires; its redaction filters are kept as is.
CREATE OR REPLACE VIEW improvement_signal_observations AS
SELECT
    t.team_id,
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
WHERE e.kind IN ('tool.result', 'improvement.run_outcome', 'improvement.keep_rate')
  AND NOT EXISTS (
      SELECT 1 FROM thread_event_redactions r
       WHERE r.thread_id = e.thread_id AND r.seq = e.seq
  )
  AND NOT EXISTS (
      SELECT 1 FROM improvement_signal_keys k
      JOIN thread_event_redactions r ON r.thread_id = k.thread_id AND r.seq = k.source_seq
       WHERE k.thread_id = e.thread_id AND k.signal_seq = e.seq
  )
  AND NOT EXISTS (
      SELECT 1 FROM redaction_records r
       WHERE e.kind = 'tool.result' AND r.table_name = 'thread_tool_calls'
         AND r.key->>'thread_id' = e.thread_id::text
         AND r.key->>'call_id' = e.payload->>'call_id'
  );
