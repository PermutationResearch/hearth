-- A CLI token cannot approve; it gets a link a person opens in a browser.
-- One decision, one use, a short life. The token is stored only as a hash, and
-- holding it grants nothing: the browser session opening it must be allowed to
-- decide (docs/decisions/decisions-need-a-browser.md).
CREATE TABLE decision_links (
    id            uuid PRIMARY KEY,
    token_sha256  text NOT NULL UNIQUE,
    thread_id     uuid NOT NULL REFERENCES threads(id) ON DELETE CASCADE,
    kind          text NOT NULL CHECK (kind IN ('tool_call', 'provider_permission')),
    target        text NOT NULL,
    requested_by  uuid NOT NULL REFERENCES users(id) ON DELETE CASCADE,
    created_at    timestamptz NOT NULL DEFAULT clock_timestamp(),
    expires_at    timestamptz NOT NULL,
    used_at       timestamptz,
    used_by       uuid REFERENCES users(id) ON DELETE SET NULL
);

CREATE INDEX decision_links_decision ON decision_links (thread_id, kind, target);
