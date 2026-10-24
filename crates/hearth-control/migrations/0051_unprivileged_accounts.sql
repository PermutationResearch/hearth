-- No legacy written roster has an unprivileged-v1 receipt. Even accounts
-- without a recorded sudo grant may retain inherited privileged groups or
-- unrestricted login/operator policy. Quarantine all previously written
-- accounts, plus historical privilege changes even if never written.
-- Only an explicit machine owner can release them by stopping the guest and
-- requesting a full audited unprivileged account rewrite.
ALTER TABLE machine_accounts
    ADD COLUMN reprovision_required boolean NOT NULL DEFAULT false;

UPDATE machine_accounts
   SET reprovision_required = true,
       last_written_at = NULL,
       locked_at = COALESCE(locked_at, clock_timestamp())
 WHERE last_written_at IS NOT NULL OR sudo OR sudo_changed_at IS NOT NULL;

ALTER TABLE machine_accounts
    DROP COLUMN sudo,
    DROP COLUMN sudo_changed_at,
    DROP COLUMN sudo_changed_by;
