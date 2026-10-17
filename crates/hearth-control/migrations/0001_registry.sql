-- Registry: who exists, which teams, which hosts, which machines, who may use
-- them, and an append-only record of what was asked and what happened.

CREATE TABLE users (
    id            uuid PRIMARY KEY,
    oidc_issuer   text NOT NULL,
    oidc_subject  text NOT NULL,
    email         text,
    display_name  text,
    created_at    timestamptz NOT NULL DEFAULT clock_timestamp(),
    UNIQUE (oidc_issuer, oidc_subject)
);

CREATE TABLE teams (
    id          uuid PRIMARY KEY,
    slug        text NOT NULL UNIQUE CHECK (slug ~ '^[a-z]([a-z0-9-]{0,38}[a-z0-9])?$'),
    name        text NOT NULL CHECK (length(name) BETWEEN 1 AND 200),
    created_at  timestamptz NOT NULL DEFAULT clock_timestamp()
);

CREATE TABLE team_members (
    team_id   uuid NOT NULL REFERENCES teams(id) ON DELETE CASCADE,
    user_id   uuid NOT NULL REFERENCES users(id) ON DELETE CASCADE,
    role      text NOT NULL CHECK (role IN ('member', 'admin', 'owner')),
    added_at  timestamptz NOT NULL DEFAULT clock_timestamp(),
    PRIMARY KEY (team_id, user_id)
);

CREATE TABLE hosts (
    id               uuid PRIMARY KEY,
    name             text NOT NULL UNIQUE CHECK (name ~ '^[a-z]([a-z0-9-]{0,38}[a-z0-9])?$'),
    ssh_user         text NOT NULL CHECK (ssh_user ~ '^[a-z_][a-z0-9_-]{0,31}$'),
    ssh_address      text NOT NULL CHECK (ssh_address ~ '^[A-Za-z0-9.:-]{1,253}$'),
    ssh_port         integer NOT NULL CHECK (ssh_port BETWEEN 1 AND 65535),
    -- Pinned at enrollment; every RPC connection must present exactly this key.
    ssh_host_key     text NOT NULL,
    region           text NOT NULL CHECK (region ~ '^[a-z0-9-]{1,40}$'),
    arch             text NOT NULL CHECK (arch IN ('aarch64', 'x86_64')),
    enrolled_at      timestamptz NOT NULL DEFAULT clock_timestamp(),
    last_checked_at  timestamptz
);

CREATE TABLE machines (
    id                 uuid PRIMARY KEY,
    team_id            uuid NOT NULL REFERENCES teams(id) ON DELETE RESTRICT,
    name               text NOT NULL CHECK (name ~ '^[a-z]([a-z0-9-]{0,38}[a-z0-9])?$'),
    host_id            uuid NOT NULL REFERENCES hosts(id) ON DELETE RESTRICT,
    -- The machine's name on its host: m-<12 hex of id>, so two teams can both
    -- have a machine called "dev".
    host_machine_name  text NOT NULL CHECK (host_machine_name ~ '^m-[0-9a-f]{12}$'),
    image              text NOT NULL,
    vcpus              integer NOT NULL CHECK (vcpus BETWEEN 1 AND 32),
    mem_mib            integer NOT NULL CHECK (mem_mib >= 128),
    disk_gib           integer CHECK (disk_gib >= 1),
    -- A cache of what the host last reported. Every action asks the host.
    state              text NOT NULL CHECK (state IN ('creating', 'running', 'stopped')),
    last_stop          text,
    guest_ip           text,
    guest_host_key     text,
    idle_stop_minutes  integer NOT NULL DEFAULT 30 CHECK (idle_stop_minutes > 0),
    cloned_from        uuid REFERENCES machines(id) ON DELETE SET NULL,
    created_by         uuid REFERENCES users(id) ON DELETE SET NULL,
    created_at         timestamptz NOT NULL DEFAULT clock_timestamp(),
    state_checked_at   timestamptz,
    UNIQUE (team_id, name),
    UNIQUE (host_id, host_machine_name)
);

CREATE TABLE machine_grants (
    machine_id  uuid NOT NULL REFERENCES machines(id) ON DELETE CASCADE,
    user_id     uuid NOT NULL REFERENCES users(id) ON DELETE CASCADE,
    role        text NOT NULL CHECK (role IN ('viewer', 'editor', 'owner')),
    granted_at  timestamptz NOT NULL DEFAULT clock_timestamp(),
    PRIMARY KEY (machine_id, user_id)
);

-- No foreign keys: the record must outlive the users, teams, hosts and
-- machines it mentions.
CREATE TABLE audit_events (
    id             bigserial PRIMARY KEY,
    at             timestamptz NOT NULL DEFAULT clock_timestamp(),
    actor_kind     text NOT NULL CHECK (actor_kind IN ('user', 'local_admin', 'system')),
    actor_user_id  uuid,
    action         text NOT NULL,
    team_id        uuid,
    machine_id     uuid,
    host_id        uuid,
    outcome        text NOT NULL CHECK (outcome IN ('ok', 'denied', 'failed')),
    detail         jsonb NOT NULL DEFAULT '{}'::jsonb,
    CHECK ((actor_kind = 'user') = (actor_user_id IS NOT NULL))
);

CREATE INDEX audit_events_team_at ON audit_events (team_id, at DESC);
CREATE INDEX audit_events_machine_at ON audit_events (machine_id, at DESC);

CREATE FUNCTION audit_events_append_only() RETURNS trigger
LANGUAGE plpgsql AS $$
BEGIN
    RAISE EXCEPTION 'audit_events is append-only';
END
$$;

CREATE TRIGGER audit_events_no_update_or_delete
    BEFORE UPDATE OR DELETE ON audit_events
    FOR EACH ROW EXECUTE FUNCTION audit_events_append_only();

CREATE TRIGGER audit_events_no_truncate
    BEFORE TRUNCATE ON audit_events
    FOR EACH STATEMENT EXECUTE FUNCTION audit_events_append_only();
