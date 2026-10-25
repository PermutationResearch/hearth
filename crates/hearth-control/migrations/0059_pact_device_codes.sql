-- Ciphertexts are AEAD-bound to person and Brand; tokens are never returned
-- to the browser or recorded in audit. The installation PACT key is required.
CREATE TABLE pact_device_codes (
    id uuid PRIMARY KEY,
    person_id uuid NOT NULL REFERENCES users(id) ON DELETE RESTRICT,
    brand_id uuid NOT NULL REFERENCES pact_brands(id) ON DELETE RESTRICT,
    requested_scopes text[] NOT NULL,
    granted_scopes text[] NOT NULL DEFAULT '{}',
    state text NOT NULL CHECK (state IN ('pending','granted','denied','expired')),
    credential bytea,
    authorization_info jsonb NOT NULL,
    expires_at bigint NOT NULL,
    interval_secs bigint NOT NULL CHECK (interval_secs >= 1),
    next_poll_at bigint NOT NULL,
    created_at timestamptz NOT NULL DEFAULT clock_timestamp(),
    CHECK ((state IN ('pending','granted')) = (credential IS NOT NULL))
);
CREATE INDEX pact_device_codes_person ON pact_device_codes(person_id,brand_id);
