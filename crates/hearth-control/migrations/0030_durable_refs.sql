-- pi-durable (spec 5.2): durable application and workspace state on a
-- machine's own disk, owned by a person's Unix account. The control plane
-- keeps references only: machine, owner, path, kind and, when a thread made
-- it, the thread. Never the contents. Thread worktrees are already recorded
-- in machine_worktrees and are listed with these.
--
-- A check logs in as the owner and records what is at the path now, so a
-- reference never claims more than the owner's own permissions show.

CREATE TABLE durable_refs (
    id             uuid PRIMARY KEY,
    machine_id     uuid NOT NULL REFERENCES machines(id) ON DELETE CASCADE,
    team_id        uuid NOT NULL REFERENCES teams(id) ON DELETE RESTRICT,
    owner_id       uuid NOT NULL REFERENCES users(id) ON DELETE RESTRICT,
    thread_id      uuid REFERENCES threads(id) ON DELETE SET NULL,
    kind           text NOT NULL CHECK (kind IN ('file', 'directory', 'agent_data', 'artifact')),
    path           text NOT NULL CHECK (
                       path LIKE '/%' AND length(path) <= 4096
                       AND path !~ '[[:cntrl:]]' AND path !~ '(^|/)\.\.?(/|$)' AND path !~ '//'),
    -- Plain comparisons, not BETWEEN: a dump and restore reproduces them exactly.
    label          text CHECK (length(label) >= 1 AND length(label) <= 200 AND label !~ '[[:cntrl:]]'),
    -- What the owner's login saw at the last check.
    observed       text CHECK (observed IN ('file', 'directory', 'other', 'missing')),
    size_bytes     bigint CHECK (size_bytes >= 0),
    sha256         text CHECK (sha256 ~ '^[0-9a-f]{64}$'),
    checked_at     timestamptz,
    created_at     timestamptz NOT NULL DEFAULT clock_timestamp(),
    removed_at     timestamptz,
    removed_by     uuid REFERENCES users(id) ON DELETE RESTRICT,
    CHECK ((removed_at IS NULL) = (removed_by IS NULL))
);

-- One live reference per owner and path on a machine.
CREATE UNIQUE INDEX durable_refs_live ON durable_refs (machine_id, owner_id, path) WHERE removed_at IS NULL;
CREATE INDEX durable_refs_thread ON durable_refs (thread_id) WHERE thread_id IS NOT NULL;
