-- The self-improvement critic on parked Fleet proposals
-- (docs/decisions/self-improvement-eval-gate-and-critic.md, owner decision
-- 2026-11-03: shape A with D fallback, reject or escalate only).
--
-- PROVISIONAL NUMBER, not for a shared or production database. It follows
-- the candidate's provisional 0085-0087. The shared checkout's uncommitted
-- 0085_model_first_delta, and the earlier proposal that moved it to 0087,
-- must be reconciled with this sequence before any integration. Verify a
-- fresh database and an upgrade from the deployed schema with the final
-- sequence.

-- 1. A critic call is its own ledger purpose, on the coordinator thread of
-- the person who started the run, so it counts against that thread's budget
-- and is never mistaken for a turn, compaction, gateway or eval call. Late
-- usage (0050) stays limited to turns and compactions.
ALTER TABLE model_calls DROP CONSTRAINT model_calls_purpose_check;
ALTER TABLE model_calls ADD CONSTRAINT model_calls_purpose_check
    CHECK (purpose IN ('turn', 'compress', 'gateway', 'eval', 'critic'));

-- 2. Which runs the critic reviews: only those that carry improvement
-- proposals, set when the run is created. No API sets it yet; the producer
-- of improvement proposals will. A run's row is otherwise immutable
-- (fleet_history_rules compares the whole row), so this cannot change later.
-- Expiry of unanswered reviews also applies only to these runs.
ALTER TABLE fleet_runs ADD COLUMN improvement_critic boolean NOT NULL DEFAULT false;

-- 3. One critic review per parked attempt and epoch. Open (route NULL) while
-- the critic runs, so no other sweeper takes it; settled once.
--   rejected: the critic rejected it, and the attempt failed without a person.
--   person_review: the critic approved or was unsure; a person decides.
--   superseded: a person decided while the critic ran; the person's decision
--     stands, and the critic's answer is kept only for the record.
-- decided_by is not a column: the critic is never a person, and a person's
-- decision is a fleet_reviews row of its own.
CREATE TABLE fleet_critic_reviews (
    id            bigserial PRIMARY KEY,
    attempt_id    uuid NOT NULL REFERENCES fleet_attempts (id) ON DELETE RESTRICT,
    epoch         bigint NOT NULL CHECK (epoch > 0),
    started_at    timestamptz NOT NULL DEFAULT clock_timestamp(),
    bundle_sha256 text CHECK (bundle_sha256 IS NULL OR bundle_sha256 ~ '^sha256:[0-9a-f]{64}$'),
    prompt_sha256 text CHECK (prompt_sha256 IS NULL OR prompt_sha256 ~ '^sha256:[0-9a-f]{64}$'),
    verdict       text CHECK (verdict IN ('approve', 'reject', 'unsure')),
    conforming    boolean,
    reasons       jsonb CHECK (reasons IS NULL OR jsonb_typeof(reasons) = 'array'),
    route         text CHECK (route IN ('rejected', 'person_review', 'superseded')),
    settled_at    timestamptz,
    UNIQUE (attempt_id, epoch),
    CHECK ((route IS NULL) = (settled_at IS NULL)),
    CHECK (route IS NULL OR (verdict IS NOT NULL AND conforming IS NOT NULL AND reasons IS NOT NULL)),
    CHECK (route IS DISTINCT FROM 'rejected' OR verdict = 'reject')
);

CREATE FUNCTION fleet_critic_reviews_settle_once() RETURNS trigger
LANGUAGE plpgsql AS $$
BEGIN
    IF OLD.route IS NOT NULL
       OR (NEW.id, NEW.attempt_id, NEW.epoch, NEW.started_at)
          IS DISTINCT FROM (OLD.id, OLD.attempt_id, OLD.epoch, OLD.started_at) THEN
        RAISE EXCEPTION 'a critic review keeps its identity and settles once';
    END IF;
    RETURN NEW;
END $$;
CREATE TRIGGER fleet_critic_reviews_settle_once
    BEFORE UPDATE ON fleet_critic_reviews
    FOR EACH ROW EXECUTE FUNCTION fleet_critic_reviews_settle_once();
CREATE TRIGGER fleet_critic_reviews_no_delete
    BEFORE DELETE ON fleet_critic_reviews
    FOR EACH ROW EXECUTE FUNCTION threads_append_only();
CREATE TRIGGER fleet_critic_reviews_no_truncate
    BEFORE TRUNCATE ON fleet_critic_reviews
    FOR EACH STATEMENT EXECUTE FUNCTION threads_append_only();
