-- One journal-bound app and its narrowly scoped ingest credential.
CREATE TABLE apps (
    id uuid PRIMARY KEY,
    team_id uuid NOT NULL REFERENCES teams(id) ON DELETE RESTRICT,
    owner_id uuid NOT NULL REFERENCES users(id) ON DELETE RESTRICT,
    thread_id uuid NOT NULL REFERENCES threads(id) ON DELETE RESTRICT,
    name text NOT NULL CHECK (length(name) BETWEEN 1 AND 100),
    created_at timestamptz NOT NULL DEFAULT clock_timestamp(),
    UNIQUE (team_id, name)
);
CREATE TABLE app_ingest_grants (
    id uuid PRIMARY KEY,
    app_id uuid NOT NULL UNIQUE REFERENCES apps(id) ON DELETE RESTRICT,
    token_sha256 text NOT NULL UNIQUE CHECK (token_sha256 ~ '^[0-9a-f]{64}$'),
    scope text NOT NULL CHECK (scope = 'POST /ingest'),
    expires_at timestamptz NOT NULL,
    revoked_at timestamptz,
    created_at timestamptz NOT NULL DEFAULT clock_timestamp()
);

-- A capability does not come back when its issuer's access is restored.
CREATE FUNCTION revoke_app_grants_on_team_access_loss() RETURNS trigger
LANGUAGE plpgsql AS $$
BEGIN
    IF TG_OP = 'DELETE' OR (OLD.role = 'owner' AND NEW.role <> 'owner') THEN
        UPDATE app_ingest_grants g SET revoked_at = clock_timestamp()
          FROM apps a
         WHERE g.app_id = a.id AND a.team_id = OLD.team_id
           AND a.owner_id = OLD.user_id AND g.revoked_at IS NULL;
    END IF;
    RETURN NULL;
END
$$;
CREATE TRIGGER app_grants_team_access_loss
    AFTER UPDATE OF role OR DELETE ON team_members
    FOR EACH ROW EXECUTE FUNCTION revoke_app_grants_on_team_access_loss();

CREATE FUNCTION revoke_app_grants_on_machine_access_loss() RETURNS trigger
LANGUAGE plpgsql AS $$
BEGIN
    IF TG_OP = 'DELETE' OR (OLD.role IN ('owner', 'editor') AND NEW.role = 'viewer') THEN
        UPDATE app_ingest_grants g SET revoked_at = clock_timestamp()
          FROM apps a JOIN threads t ON t.id = a.thread_id
         WHERE g.app_id = a.id AND t.machine_id = OLD.machine_id
           AND a.owner_id = OLD.user_id AND g.revoked_at IS NULL;
    END IF;
    RETURN NULL;
END
$$;
CREATE TRIGGER app_grants_machine_access_loss
    AFTER UPDATE OF role OR DELETE ON machine_grants
    FOR EACH ROW EXECUTE FUNCTION revoke_app_grants_on_machine_access_loss();

CREATE FUNCTION revoke_app_grants_on_machine_quarantine() RETURNS trigger
LANGUAGE plpgsql AS $$
BEGIN
    IF NEW.reprovision_required AND NOT OLD.reprovision_required THEN
        UPDATE app_ingest_grants g SET revoked_at = clock_timestamp()
          FROM apps a JOIN threads t ON t.id = a.thread_id
         WHERE g.app_id = a.id AND t.machine_id = NEW.machine_id
           AND g.revoked_at IS NULL;
    END IF;
    RETURN NULL;
END
$$;
CREATE TRIGGER app_grants_machine_quarantine
    AFTER UPDATE OF reprovision_required ON machine_accounts
    FOR EACH ROW EXECUTE FUNCTION revoke_app_grants_on_machine_quarantine();
