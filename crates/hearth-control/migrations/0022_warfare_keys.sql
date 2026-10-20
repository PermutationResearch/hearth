-- Public inventory only. Device names are self-reported, not hardware attestations.
CREATE TABLE warfare_keys (
    id uuid PRIMARY KEY,
    user_id uuid NOT NULL REFERENCES users(id) ON DELETE CASCADE,
    device_name text NOT NULL CHECK (length(device_name) BETWEEN 1 AND 100),
    public_key text NOT NULL CHECK (public_key LIKE 'ecdsa-sha2-nistp256 %'),
    fingerprint text NOT NULL,
    created_at timestamptz NOT NULL DEFAULT clock_timestamp(),
    revoked_at timestamptz,
    UNIQUE (user_id, public_key)
);

-- Keep identity and revoked tombstones immutable, including for direct SQL clients.
CREATE FUNCTION preserve_warfare_key() RETURNS trigger LANGUAGE plpgsql AS $$
BEGIN
    IF TG_OP = 'DELETE' THEN
        -- User deletion owns the inventory lifecycle; its FK cascade is allowed.
        IF NOT EXISTS (SELECT 1 FROM users WHERE id = OLD.user_id) THEN
            RETURN OLD;
        END IF;
        RAISE EXCEPTION 'Warfare keys retain revocation history';
    END IF;
    IF (NEW.id, NEW.user_id, NEW.device_name, NEW.public_key, NEW.fingerprint, NEW.created_at)
        IS DISTINCT FROM
       (OLD.id, OLD.user_id, OLD.device_name, OLD.public_key, OLD.fingerprint, OLD.created_at)
       OR (OLD.revoked_at IS NOT NULL AND NEW.revoked_at IS DISTINCT FROM OLD.revoked_at)
    THEN
        RAISE EXCEPTION 'Warfare key identity and revocation history are immutable';
    END IF;
    RETURN NEW;
END;
$$;
CREATE TRIGGER warfare_key_immutable BEFORE UPDATE OR DELETE ON warfare_keys
    FOR EACH ROW EXECUTE FUNCTION preserve_warfare_key();
