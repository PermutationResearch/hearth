-- Stop old control-plane processes before applying this migration. Preserve
-- commands and history, but never execute an inherited pre-owner-policy command.
ALTER TABLE teammates ADD COLUMN requires_verify_review boolean NOT NULL DEFAULT false;
ALTER TABLE threads ADD COLUMN requires_verify_review boolean NOT NULL DEFAULT false;
ALTER TABLE routines ADD COLUMN requires_verify_review boolean NOT NULL DEFAULT false;

UPDATE teammates SET requires_verify_review = true WHERE verify IS NOT NULL AND removed_at IS NULL;
UPDATE threads SET requires_verify_review = true
 WHERE teammate_id IS NOT NULL AND verify IS NOT NULL;
UPDATE routines SET requires_verify_review = true, enabled = false, next_due_at = NULL,
    paused_reason = 'Review and explicitly save the verification command before running this routine.'
 WHERE teammate_id IS NOT NULL AND verify IS NOT NULL AND removed_at IS NULL;
