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
