-- Every SSH certificate the control plane signs. Certificates live five
-- minutes and carry one principal (the machine), so this table answers "who
-- could log in where, when" after the fact. Append-only, like audit_events.

CREATE TABLE ssh_certificates (
    id               uuid PRIMARY KEY,
    serial           bigint NOT NULL UNIQUE,
    user_id          uuid NOT NULL,
    machine_id       uuid NOT NULL,
    principal        text NOT NULL,
    key_id           text NOT NULL,
    key_fingerprint  text NOT NULL,
    valid_after      timestamptz NOT NULL,
    valid_before     timestamptz NOT NULL,
    issued_at        timestamptz NOT NULL DEFAULT clock_timestamp(),
    CHECK (valid_before > valid_after)
);

CREATE INDEX ssh_certificates_machine ON ssh_certificates (machine_id, issued_at DESC);
CREATE INDEX ssh_certificates_user ON ssh_certificates (user_id, issued_at DESC);

CREATE FUNCTION ssh_certificates_append_only() RETURNS trigger
LANGUAGE plpgsql AS $$
BEGIN
    RAISE EXCEPTION 'ssh_certificates is append-only';
END
$$;

CREATE TRIGGER ssh_certificates_no_update_or_delete
    BEFORE UPDATE OR DELETE ON ssh_certificates
    FOR EACH ROW EXECUTE FUNCTION ssh_certificates_append_only();

CREATE TRIGGER ssh_certificates_no_truncate
    BEFORE TRUNCATE ON ssh_certificates
    FOR EACH STATEMENT EXECUTE FUNCTION ssh_certificates_append_only();
