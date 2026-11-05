-- Automatic seven-day keep-rate observations (docs/operations/improvement-reporting.md).
--
-- PROVISIONAL NUMBER, not for a shared or production database. The candidate
-- order is 0085 improvement_signals and 0086 app_ingest. The shared checkout
-- also has an uncommitted 0085_model_first_delta, and an earlier proposal
-- renumbered that to 0087 too. Both claims on 0087 need reconciling with its
-- owner before any integration. Verify a fresh database and an upgrade from
-- the deployed schema with the final sequence.
--
-- A schedule is a team administrator's standing request, the same shape as a
-- routine (0011): the sweep observes as `runs_as`, and every observation
-- rechecks that person's current team role, machine grant, thread access and
-- the Fleet project policy. A refusal pauses the schedule; nothing widens.
CREATE TABLE improvement_keep_rate_schedules (
    repo_id       uuid PRIMARY KEY REFERENCES improvement_repositories (id) ON DELETE RESTRICT,
    team_id       uuid NOT NULL REFERENCES teams (id) ON DELETE RESTRICT,
    runs_as       uuid NOT NULL REFERENCES users (id) ON DELETE RESTRICT,
    enabled       boolean NOT NULL,
    -- Why the sweep paused it; cleared when a person enables it again.
    paused_reason text CHECK (paused_reason IS NULL OR length(paused_reason) <= 500),
    updated_by    uuid NOT NULL REFERENCES users (id) ON DELETE RESTRICT,
    updated_at    timestamptz NOT NULL DEFAULT clock_timestamp(),
    CHECK (NOT enabled OR paused_reason IS NULL)
);

-- One row per scheduled attempt. Open (outcome NULL) while the observation
-- runs, so no other sweeper takes the same integration; settled once. A
-- successful measurement is the worker journal's improvement.keep_rate event,
-- not this row. Retries are bounded by the attempt count and spacing in the
-- sweep, so an unavailable result is never retried every tick. `stopped`: the
-- schedule was disabled or reassigned while the observation ran, and its
-- result was discarded. It does not count toward the bounds.
CREATE TABLE improvement_keep_rate_attempts (
    id             bigserial PRIMARY KEY,
    integration_id uuid NOT NULL REFERENCES fleet_integrations (id) ON DELETE RESTRICT,
    repo_id        uuid NOT NULL REFERENCES improvement_repositories (id) ON DELETE RESTRICT,
    runs_as        uuid NOT NULL REFERENCES users (id) ON DELETE RESTRICT,
    started_at     timestamptz NOT NULL DEFAULT clock_timestamp(),
    outcome        text CHECK (outcome IN ('recorded', 'unavailable', 'skipped_access', 'failed', 'uncertain', 'stopped')),
    detail         text CHECK (detail IS NULL OR length(detail) <= 500),
    settled_at     timestamptz,
    CHECK ((outcome IS NULL) = (settled_at IS NULL))
);

-- An attempt's identity never changes and it settles at most once.
CREATE FUNCTION improvement_keep_rate_attempts_settle_once() RETURNS trigger
LANGUAGE plpgsql AS $$
BEGIN
    IF OLD.outcome IS NOT NULL
       OR (NEW.id, NEW.integration_id, NEW.repo_id, NEW.runs_as, NEW.started_at)
          IS DISTINCT FROM
          (OLD.id, OLD.integration_id, OLD.repo_id, OLD.runs_as, OLD.started_at) THEN
        RAISE EXCEPTION 'a keep-rate attempt keeps its identity and settles once';
    END IF;
    RETURN NEW;
END $$;
CREATE TRIGGER improvement_keep_rate_attempts_settle_once
    BEFORE UPDATE ON improvement_keep_rate_attempts
    FOR EACH ROW EXECUTE FUNCTION improvement_keep_rate_attempts_settle_once();
CREATE TRIGGER improvement_keep_rate_attempts_no_delete
    BEFORE DELETE ON improvement_keep_rate_attempts
    FOR EACH ROW EXECUTE FUNCTION threads_append_only();
CREATE TRIGGER improvement_keep_rate_attempts_no_truncate
    BEFORE TRUNCATE ON improvement_keep_rate_attempts
    FOR EACH STATEMENT EXECUTE FUNCTION threads_append_only();
