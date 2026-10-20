-- People's accounts on machines (docs/plans/slice-3-keyless-models.md K-D1 B,
-- piece 1). Every person gets one login and one uid, the same on every
-- machine, assigned on first use and never changed or reused. A machine has an
-- account for each person allowed `machine.ssh`; hearth-host writes them into
-- the disk at every start. Sudo is off until the machine's owner grants it.

CREATE SEQUENCE user_unix_uid AS integer START 2000 MINVALUE 2000 MAXVALUE 59999 NO CYCLE;

ALTER TABLE users
    ADD COLUMN unix_name text UNIQUE CHECK (unix_name ~ '^[a-z_][a-z0-9_-]{0,31}$'),
    ADD COLUMN unix_uid integer UNIQUE CHECK (unix_uid BETWEEN 2000 AND 59999),
    ADD CONSTRAINT users_unix_identity_pair CHECK ((unix_name IS NULL) = (unix_uid IS NULL));

-- A login never changes once assigned: homes and files on every machine
-- belong to it.
CREATE FUNCTION users_unix_identity_fixed() RETURNS trigger LANGUAGE plpgsql AS $$
BEGIN
    IF OLD.unix_name IS NOT NULL
       AND (NEW.unix_name IS DISTINCT FROM OLD.unix_name
            OR NEW.unix_uid IS DISTINCT FROM OLD.unix_uid) THEN
        RAISE EXCEPTION 'a login name and uid never change once assigned';
    END IF;
    RETURN NEW;
END $$;
CREATE TRIGGER users_unix_identity_fixed BEFORE UPDATE ON users
    FOR EACH ROW EXECUTE FUNCTION users_unix_identity_fixed();

CREATE TABLE machine_accounts (
    machine_id       uuid NOT NULL REFERENCES machines(id) ON DELETE CASCADE,
    user_id          uuid NOT NULL REFERENCES users(id) ON DELETE CASCADE,
    sudo             boolean NOT NULL DEFAULT false,
    sudo_changed_at  timestamptz,
    sudo_changed_by  uuid REFERENCES users(id) ON DELETE SET NULL,
    created_at       timestamptz NOT NULL DEFAULT clock_timestamp(),
    -- When a start last wrote this machine's accounts; NULL until the first.
    last_written_at  timestamptz,
    -- When a start locked the account (access lost); cleared when regained.
    locked_at        timestamptz,
    PRIMARY KEY (machine_id, user_id)
);

-- Work directories may name the acting person's home: `~` or `~/path`.
ALTER TABLE teammates DROP CONSTRAINT teammates_workdir_check,
    ADD CONSTRAINT teammates_workdir_check
        CHECK (workdir LIKE '/%' OR workdir = '~' OR workdir LIKE '~/%');
ALTER TABLE routines DROP CONSTRAINT routines_workdir_check,
    ADD CONSTRAINT routines_workdir_check
        CHECK (workdir LIKE '/%' OR workdir = '~' OR workdir LIKE '~/%');
-- The old default, root's home, becomes the acting person's home.
UPDATE teammates SET workdir = '~' WHERE workdir = '/root' AND removed_at IS NULL;
UPDATE routines SET workdir = '~' WHERE workdir = '/root' AND removed_at IS NULL;
