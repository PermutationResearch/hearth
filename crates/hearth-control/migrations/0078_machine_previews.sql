-- Port previews (docs/plans/machine-aware-tools.md, slice 3): `expose_port`
-- opens a server on a guest port to the people who may view the machine, at
-- `<token>.<preview domain>`. The control plane forwards each request over
-- `ssh -W` as the person who started the thread. A preview ends at
-- `expires_at` or when someone revokes it; either way every request checks.
CREATE TABLE machine_previews (
    id          uuid PRIMARY KEY,
    -- The preview's host name label: 26 base32 letters, so it is one DNS
    -- label in any case-folding resolver.
    token       text NOT NULL UNIQUE CHECK (token ~ '^[a-z2-7]{26}$'),
    team_id     uuid NOT NULL REFERENCES teams(id) ON DELETE CASCADE,
    machine_id  uuid NOT NULL REFERENCES machines(id) ON DELETE CASCADE,
    thread_id   uuid NOT NULL REFERENCES threads(id) ON DELETE CASCADE,
    call_id     text NOT NULL CHECK (length(call_id) BETWEEN 1 AND 200),
    port        integer NOT NULL CHECK (port BETWEEN 1 AND 65535),
    -- Whose login on the machine the forwarding uses: the thread's starter.
    started_by  uuid NOT NULL REFERENCES users(id),
    created_at  timestamptz NOT NULL DEFAULT clock_timestamp(),
    expires_at  timestamptz NOT NULL,
    revoked_at  timestamptz,
    revoked_by  uuid REFERENCES users(id),
    CHECK (expires_at > created_at),
    CHECK (revoked_by IS NULL OR revoked_at IS NOT NULL),
    -- One preview per call: recovery finds a lost call's preview by it.
    UNIQUE (thread_id, call_id)
);
CREATE INDEX machine_previews_machine ON machine_previews (machine_id, expires_at DESC);

-- A one-time code the console mints for one person to enter one preview.
-- Only its hash is kept. It works once, within a minute, on the preview's own
-- host, and binds the preview session to the console session that minted it.
CREATE TABLE preview_entries (
    code_sha256 text PRIMARY KEY,
    preview_id  uuid NOT NULL REFERENCES machine_previews(id) ON DELETE CASCADE,
    session_id  uuid NOT NULL REFERENCES sessions(id) ON DELETE CASCADE,
    expires_at  timestamptz NOT NULL,
    used_at     timestamptz
);

-- What the preview's own `__Host-` cookie stands for: one person's console
-- session on one preview. Signing out of the console ends it.
CREATE TABLE preview_sessions (
    token_sha256 text PRIMARY KEY,
    preview_id   uuid NOT NULL REFERENCES machine_previews(id) ON DELETE CASCADE,
    session_id   uuid NOT NULL REFERENCES sessions(id) ON DELETE CASCADE,
    created_at   timestamptz NOT NULL DEFAULT clock_timestamp()
);
CREATE INDEX preview_sessions_preview ON preview_sessions (preview_id);
