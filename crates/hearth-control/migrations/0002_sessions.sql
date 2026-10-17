-- Sign-in. A CLI login has three legs:
--   1. login_requests: the CLI asked to log in; we sent the browser to the
--      provider with this state, nonce and our own PKCE verifier.
--   2. login_codes: the provider vouched for a user; the CLI's loopback got a
--      one-time code, redeemable only with the CLI's PKCE verifier.
--   3. sessions: what the CLI holds afterwards.
-- Codes and session tokens are stored as SHA-256 hashes only.

CREATE TABLE login_requests (
    state               text PRIMARY KEY,
    nonce               text NOT NULL,
    idp_code_verifier   text NOT NULL,
    cli_redirect_uri    text NOT NULL,
    cli_state           text NOT NULL,
    cli_code_challenge  text NOT NULL,
    created_at          timestamptz NOT NULL DEFAULT clock_timestamp(),
    expires_at          timestamptz NOT NULL,
    consumed_at         timestamptz
);

CREATE TABLE login_codes (
    code_sha256         text PRIMARY KEY,
    user_id             uuid NOT NULL REFERENCES users(id) ON DELETE CASCADE,
    cli_code_challenge  text NOT NULL,
    created_at          timestamptz NOT NULL DEFAULT clock_timestamp(),
    expires_at          timestamptz NOT NULL,
    used_at             timestamptz
);

CREATE TABLE sessions (
    id            uuid PRIMARY KEY,
    user_id       uuid NOT NULL REFERENCES users(id) ON DELETE CASCADE,
    token_sha256  text NOT NULL UNIQUE,
    created_at    timestamptz NOT NULL DEFAULT clock_timestamp(),
    expires_at    timestamptz NOT NULL,
    revoked_at    timestamptz,
    user_agent    text
);

CREATE INDEX sessions_user ON sessions (user_id);
