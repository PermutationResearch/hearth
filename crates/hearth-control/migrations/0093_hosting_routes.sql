-- Permanent hosting (docs/plans/permanent-hosting.md): a guest port published at
-- `<name>.<hosting domain>`. A route is public by intention, unlike a preview. It
-- has no console cookie, may have no expiry, and dies with its machine. Its name
-- stays taken until the row is gone, so a revoked app's links cannot be claimed.
CREATE TABLE hosting_routes (
    id          uuid PRIMARY KEY,
    name        text NOT NULL UNIQUE CHECK (name ~ '^[a-z]([a-z0-9-]{0,38}[a-z0-9])?$'),
    team_id     uuid NOT NULL REFERENCES teams(id) ON DELETE CASCADE,
    machine_id  uuid NOT NULL REFERENCES machines(id) ON DELETE CASCADE,
    thread_id   uuid REFERENCES threads(id) ON DELETE SET NULL,
    call_id     text CHECK (length(call_id) BETWEEN 1 AND 200),
    port        integer NOT NULL CHECK (port BETWEEN 1 AND 65535),
    -- Whose login on the machine the forwarding uses.
    owner_id    uuid NOT NULL REFERENCES users(id),
    visibility  text NOT NULL CHECK (visibility IN ('public', 'link')),
    created_at  timestamptz NOT NULL DEFAULT clock_timestamp(),
    expires_at  timestamptz,
    revoked_at  timestamptz,
    revoked_by  uuid REFERENCES users(id),
    CHECK (revoked_by IS NULL OR revoked_at IS NOT NULL),
    UNIQUE (thread_id, call_id)
);
CREATE INDEX hosting_routes_machine ON hosting_routes (machine_id);
CREATE INDEX hosting_routes_team ON hosting_routes (team_id);

-- A capability for a `link` route. Only its hash is kept, and it is never
-- journaled. It may be for one person and one session (the MCP card), or none.
CREATE TABLE hosting_links (
    id          uuid PRIMARY KEY,
    route_id    uuid NOT NULL REFERENCES hosting_routes(id) ON DELETE CASCADE,
    hash        text NOT NULL UNIQUE CHECK (hash ~ '^[0-9a-f]{64}$'),
    person_id   uuid REFERENCES users(id) ON DELETE CASCADE,
    created_at  timestamptz NOT NULL DEFAULT clock_timestamp(),
    expires_at  timestamptz NOT NULL,
    revoked_at  timestamptz
);
CREATE INDEX hosting_links_route ON hosting_links (route_id);
