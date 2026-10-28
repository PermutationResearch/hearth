-- Upstream sync (docs/plans/upstream-sync.md). A grant is one person's standing
-- authority to merge one public upstream ref into one thread's repository
-- branch. Only its recorded basis (the newest upstream commit the branch is
-- known to contain) and a single revocation change after creation.
CREATE TABLE upstream_grants (
    id uuid PRIMARY KEY,
    team_id uuid NOT NULL REFERENCES teams(id) ON DELETE RESTRICT,
    machine_id uuid NOT NULL REFERENCES machines(id) ON DELETE RESTRICT,
    user_id uuid NOT NULL REFERENCES users(id) ON DELETE RESTRICT,
    -- The person-bound execution anchor: a thread this person started on the
    -- machine, whose working directory is the repository.
    thread_id uuid NOT NULL REFERENCES threads(id) ON DELETE RESTRICT,
    repository text NOT NULL CHECK (repository LIKE '/%' AND length(repository) BETWEEN 2 AND 4096),
    artifact_root text NOT NULL CHECK (artifact_root LIKE '/%' AND length(artifact_root) BETWEEN 2 AND 4096),
    upstream_url text NOT NULL CHECK (upstream_url LIKE 'https://%' AND length(upstream_url) <= 2048),
    upstream_ref text NOT NULL CHECK (
        (upstream_ref LIKE 'refs/heads/%' OR upstream_ref LIKE 'refs/tags/%')
        AND length(upstream_ref) <= 256),
    target_ref text NOT NULL CHECK (target_ref LIKE 'refs/heads/%' AND length(target_ref) <= 256),
    checks jsonb NOT NULL CHECK (jsonb_typeof(checks) = 'array'
                                 AND jsonb_array_length(checks) BETWEEN 1 AND 16),
    check_timeout_secs integer NOT NULL CHECK (check_timeout_secs BETWEEN 1 AND 3600),
    -- A 5-field cron in time_zone; NULL means only explicit "sync now" requests.
    schedule text CHECK (schedule IS NULL OR length(schedule) BETWEEN 9 AND 200),
    time_zone text NOT NULL DEFAULT 'UTC' CHECK (length(time_zone) BETWEEN 1 AND 64),
    basis text CHECK (basis ~ '^[0-9a-f]{40}([0-9a-f]{24})?$'),
    created_at timestamptz NOT NULL DEFAULT clock_timestamp(),
    revoked_at timestamptz,
    CHECK (revoked_at IS NULL OR revoked_at >= created_at),
    CHECK (artifact_root <> repository AND artifact_root NOT LIKE repository || '/%')
);
CREATE INDEX upstream_grants_by_thread ON upstream_grants (thread_id);

CREATE FUNCTION upstream_grants_rules() RETURNS trigger LANGUAGE plpgsql AS $$
BEGIN
    IF (to_jsonb(NEW) - 'revoked_at' - 'basis') IS DISTINCT FROM (to_jsonb(OLD) - 'revoked_at' - 'basis')
       OR (OLD.revoked_at IS NOT NULL AND NEW.revoked_at IS DISTINCT FROM OLD.revoked_at) THEN
        RAISE EXCEPTION 'upstream grant authority is immutable; only its basis and one revocation change';
    END IF;
    RETURN NEW;
END $$;
CREATE TRIGGER upstream_grants_rules BEFORE UPDATE ON upstream_grants
    FOR EACH ROW EXECUTE FUNCTION upstream_grants_rules();
CREATE TRIGGER upstream_grants_no_delete BEFORE DELETE ON upstream_grants
    FOR EACH ROW EXECUTE FUNCTION threads_append_only();
CREATE TRIGGER upstream_grants_no_truncate BEFORE TRUNCATE ON upstream_grants
    FOR EACH STATEMENT EXECUTE FUNCTION threads_append_only();

-- One attempt to bring the grant's upstream into its branch. A scheduled sync
-- names its time (at most once per grant and time); a requested one names its
-- person. A settled sync never changes again.
CREATE TABLE upstream_syncs (
    id uuid PRIMARY KEY,
    grant_id uuid NOT NULL REFERENCES upstream_grants(id) ON DELETE RESTRICT,
    requested_by uuid REFERENCES users(id) ON DELETE RESTRICT,
    scheduled_for timestamptz,
    state text NOT NULL DEFAULT 'pending' CHECK (state IN (
        'pending', 'fetching', 'merging', 'verifying', 'publishing',
        'published', 'up_to_date', 'conflict', 'check_failed', 'failed', 'uncertain',
        -- A scheduled time that fired while the grant's previous sync still ran.
        'skipped')),
    epoch bigint NOT NULL DEFAULT 0 CHECK (epoch >= 0),
    lease_owner uuid,
    lease_expires_at timestamptz,
    upstream_commit text CHECK (upstream_commit ~ '^[0-9a-f]{40}([0-9a-f]{24})?$'),
    basis text CHECK (basis ~ '^[0-9a-f]{40}([0-9a-f]{24})?$'),
    bundle_sha256 text CHECK (bundle_sha256 ~ '^[0-9a-f]{64}$'),
    parent text CHECK (parent ~ '^[0-9a-f]{40}([0-9a-f]{24})?$'),
    candidate text CHECK (candidate ~ '^[0-9a-f]{40}([0-9a-f]{24})?$'),
    verification_sha256 text CHECK (verification_sha256 ~ '^[0-9a-f]{64}$'),
    published_target text CHECK (published_target ~ '^[0-9a-f]{40}([0-9a-f]{24})?$'),
    detail text NOT NULL DEFAULT '' CHECK (length(detail) <= 2000),
    created_at timestamptz NOT NULL DEFAULT clock_timestamp(),
    updated_at timestamptz NOT NULL DEFAULT clock_timestamp(),
    finished_at timestamptz,
    CHECK ((requested_by IS NULL) <> (scheduled_for IS NULL)),
    CHECK ((finished_at IS NULL) = (state IN ('pending', 'fetching', 'merging', 'verifying', 'publishing'))),
    CHECK ((lease_owner IS NULL) = (lease_expires_at IS NULL)),
    UNIQUE (grant_id, scheduled_for)
);
-- At most one unsettled sync per grant: a firing while one runs is skipped.
CREATE UNIQUE INDEX upstream_syncs_one_active ON upstream_syncs (grant_id)
    WHERE state IN ('pending', 'fetching', 'merging', 'verifying', 'publishing');
CREATE INDEX upstream_syncs_by_grant ON upstream_syncs (grant_id, created_at DESC);

CREATE FUNCTION upstream_syncs_rules() RETURNS trigger LANGUAGE plpgsql AS $$
BEGIN
    IF OLD.state NOT IN ('pending', 'fetching', 'merging', 'verifying', 'publishing') THEN
        RAISE EXCEPTION 'a settled upstream sync is immutable';
    END IF;
    IF NEW.id IS DISTINCT FROM OLD.id OR NEW.grant_id IS DISTINCT FROM OLD.grant_id
       OR NEW.requested_by IS DISTINCT FROM OLD.requested_by
       OR NEW.scheduled_for IS DISTINCT FROM OLD.scheduled_for
       OR NEW.created_at IS DISTINCT FROM OLD.created_at
       OR NEW.epoch < OLD.epoch THEN
        RAISE EXCEPTION 'an upstream sync keeps its identity and never lowers its epoch';
    END IF;
    RETURN NEW;
END $$;
CREATE TRIGGER upstream_syncs_rules BEFORE UPDATE ON upstream_syncs
    FOR EACH ROW EXECUTE FUNCTION upstream_syncs_rules();
CREATE TRIGGER upstream_syncs_no_delete BEFORE DELETE ON upstream_syncs
    FOR EACH ROW EXECUTE FUNCTION threads_append_only();
CREATE TRIGGER upstream_syncs_no_truncate BEFORE TRUNCATE ON upstream_syncs
    FOR EACH STATEMENT EXECUTE FUNCTION threads_append_only();
