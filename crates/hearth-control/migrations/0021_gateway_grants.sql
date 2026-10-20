-- Native managed-session grants; bearer tokens and signing keys are never stored.
CREATE TABLE native_gateway_grants (
    jti uuid PRIMARY KEY,
    session_id uuid NOT NULL REFERENCES provider_runtime_sessions(id) ON DELETE RESTRICT,
    claims_digest text NOT NULL CHECK (claims_digest ~ '^[0-9a-f]{64}$'),
    issued_at timestamptz NOT NULL,
    expires_at timestamptz NOT NULL,
    created_at timestamptz NOT NULL DEFAULT clock_timestamp(),
    CHECK (expires_at>issued_at AND expires_at<=issued_at+interval '300 seconds')
);
CREATE INDEX native_gateway_grants_session ON native_gateway_grants(session_id);
CREATE TABLE native_gateway_grant_revocations (
    jti uuid PRIMARY KEY REFERENCES native_gateway_grants(jti) ON DELETE RESTRICT,
    reason text NOT NULL CHECK (octet_length(reason) BETWEEN 1 AND 2000),
    revoked_at timestamptz NOT NULL DEFAULT clock_timestamp()
);
CREATE TRIGGER native_gateway_grants_append_only BEFORE UPDATE OR DELETE ON native_gateway_grants
    FOR EACH ROW EXECUTE FUNCTION threads_append_only();
CREATE TRIGGER native_gateway_grants_no_truncate BEFORE TRUNCATE ON native_gateway_grants
    FOR EACH STATEMENT EXECUTE FUNCTION threads_append_only();
CREATE TRIGGER native_gateway_grant_revocations_append_only BEFORE UPDATE OR DELETE ON native_gateway_grant_revocations
    FOR EACH ROW EXECUTE FUNCTION threads_append_only();
CREATE TRIGGER native_gateway_grant_revocations_no_truncate BEFORE TRUNCATE ON native_gateway_grant_revocations
    FOR EACH STATEMENT EXECUTE FUNCTION threads_append_only();
