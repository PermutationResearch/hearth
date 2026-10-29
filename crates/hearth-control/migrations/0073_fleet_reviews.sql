-- A landing review gate (docs/plans/fleet-landing-review.md): a received
-- proposal parks once its worker environment is destroyed, and lands only when
-- a person with current editor/owner access approves it. `integrate_received`
-- publishes with nobody in the loop, so the park is what makes a hundred
-- parallel workers safe.
ALTER TABLE fleet_runs ADD COLUMN require_review boolean NOT NULL DEFAULT true;

ALTER TABLE fleet_attempts DROP CONSTRAINT fleet_attempts_state_check;
ALTER TABLE fleet_attempts ADD CONSTRAINT fleet_attempts_state_check
 CHECK(state IN ('provisioning','executing','submitted','verifying','awaiting_review','integrated','failed','cancelled','uncertain'));

ALTER TABLE fleet_items DROP CONSTRAINT fleet_items_state_check;
ALTER TABLE fleet_items ADD CONSTRAINT fleet_items_state_check
 CHECK(state IN ('queued','provisioning','executing','submitted','verifying','awaiting_review','integrated','failed','cancelled','uncertain'));

-- One decision per attempt epoch, append-only: a decision is evidence, and a
-- second approval for the same epoch would mean the first was overwritten.
CREATE TABLE fleet_reviews (
 id uuid PRIMARY KEY,
 attempt_id uuid NOT NULL REFERENCES fleet_attempts(id) ON DELETE RESTRICT,
 epoch bigint NOT NULL CHECK(epoch>0),
 decided_by uuid NOT NULL REFERENCES users(id) ON DELETE RESTRICT,
 decision text NOT NULL CHECK(decision IN ('approved','rejected')),
 reason text CHECK(length(reason)<=2000),
 decided_at timestamptz NOT NULL DEFAULT clock_timestamp(),
 UNIQUE(attempt_id,epoch)
);
CREATE TRIGGER fleet_reviews_append_only BEFORE UPDATE OR DELETE ON fleet_reviews
 FOR EACH ROW EXECUTE FUNCTION threads_append_only();
CREATE TRIGGER fleet_reviews_no_truncate BEFORE TRUNCATE ON fleet_reviews
 FOR EACH STATEMENT EXECUTE FUNCTION threads_append_only();
