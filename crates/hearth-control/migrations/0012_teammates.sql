-- Teammates: named agents with a home machine, a brief and an inbox
-- (docs/plans/teammates.md). A teammate holds no authority of its own:
-- every thread it runs acts as a person (TM-D1). Nothing here is deleted; a
-- removed teammate is kept so its threads still say whose work they were.

CREATE TABLE teammates (
    id            uuid PRIMARY KEY,
    team_id       uuid NOT NULL REFERENCES teams(id) ON DELETE RESTRICT,
    handle        text NOT NULL CHECK (handle ~ '^[a-z][a-z0-9-]{0,30}$'),
    name          text NOT NULL CHECK (length(name) BETWEEN 1 AND 100),
    -- Its home: one teammate per machine (TM-D2).
    machine_id    uuid NOT NULL,
    brief         text NOT NULL CHECK (length(brief) BETWEEN 1 AND 4000),
    -- The rest of its definition (T-D13): what each of its threads starts with.
    model         text,
    mode          text NOT NULL CHECK (mode IN ('ask', 'auto')),
    workdir       text NOT NULL CHECK (workdir LIKE '/%'),
    verify        text,
    token_budget  bigint NOT NULL CHECK (token_budget > 0),
    created_by    uuid NOT NULL REFERENCES users(id) ON DELETE RESTRICT,
    created_at    timestamptz NOT NULL DEFAULT clock_timestamp(),
    updated_at    timestamptz NOT NULL DEFAULT clock_timestamp(),
    removed_at    timestamptz,
    removed_by    uuid REFERENCES users(id) ON DELETE RESTRICT,
    CHECK ((removed_at IS NULL) = (removed_by IS NULL))
);

CREATE UNIQUE INDEX teammates_handle ON teammates (team_id, handle) WHERE removed_at IS NULL;
CREATE UNIQUE INDEX teammates_home ON teammates (machine_id) WHERE removed_at IS NULL;

-- Work people hand a teammate, taken one at a time (TM-D5).
CREATE TABLE teammate_asks (
    id           bigserial PRIMARY KEY,
    teammate_id  uuid NOT NULL REFERENCES teammates(id) ON DELETE RESTRICT,
    asked_by     uuid NOT NULL REFERENCES users(id) ON DELETE RESTRICT,
    message      text NOT NULL CHECK (length(message) >= 1),
    title        text CHECK (title IS NULL OR length(title) BETWEEN 1 AND 200),
    state        text NOT NULL DEFAULT 'queued'
                 CHECK (state IN ('queued', 'starting', 'started', 'cancelled', 'failed')),
    -- Why it failed, or who cancelled it.
    detail       text CHECK (detail IS NULL OR length(detail) <= 500),
    created_at   timestamptz NOT NULL DEFAULT clock_timestamp(),
    -- When it last moved to `starting`, then `started`.
    started_at   timestamptz
);

CREATE INDEX teammate_asks_queue ON teammate_asks (teammate_id, id) WHERE state IN ('queued', 'starting');

ALTER TABLE threads ADD COLUMN teammate_id uuid REFERENCES teammates(id) ON DELETE RESTRICT;
ALTER TABLE threads ADD COLUMN teammate_ask_id bigint UNIQUE REFERENCES teammate_asks(id) ON DELETE RESTRICT;
-- The teammate's brief and memory as the thread started (TM-D3, TM-D4):
-- part of its system prompt and of its profile digest.
ALTER TABLE threads ADD COLUMN preamble text;
ALTER TABLE threads ADD CONSTRAINT threads_ask_is_teammate_work
    CHECK (teammate_ask_id IS NULL OR teammate_id IS NOT NULL);

CREATE INDEX threads_teammate ON threads (teammate_id, created_at DESC) WHERE teammate_id IS NOT NULL;

ALTER TABLE routines ADD COLUMN teammate_id uuid REFERENCES teammates(id) ON DELETE RESTRICT;

-- A teammate keeps its identity and home; once removed it stays removed.
CREATE FUNCTION teammates_rules() RETURNS trigger
LANGUAGE plpgsql AS $$
BEGIN
    IF (NEW.id, NEW.team_id, NEW.handle, NEW.machine_id, NEW.created_by, NEW.created_at)
       IS DISTINCT FROM
       (OLD.id, OLD.team_id, OLD.handle, OLD.machine_id, OLD.created_by, OLD.created_at) THEN
        RAISE EXCEPTION 'a teammate keeps its handle and home';
    END IF;
    IF OLD.removed_at IS NOT NULL THEN
        RAISE EXCEPTION 'teammate % was removed', OLD.id;
    END IF;
    RETURN NEW;
END
$$;

-- An ask changes only its state (forward, or a cut-off start back to the
-- queue), its detail and when it started.
CREATE FUNCTION teammate_asks_forward() RETURNS trigger
LANGUAGE plpgsql AS $$
BEGIN
    IF (NEW.id, NEW.teammate_id, NEW.asked_by, NEW.message, NEW.title, NEW.created_at)
       IS DISTINCT FROM
       (OLD.id, OLD.teammate_id, OLD.asked_by, OLD.message, OLD.title, OLD.created_at) THEN
        RAISE EXCEPTION 'an ask only changes its state';
    END IF;
    IF NOT ((OLD.state, NEW.state) IN (('queued', 'starting'), ('starting', 'started'),
                                        ('starting', 'queued'), ('queued', 'cancelled'),
                                        ('queued', 'failed'), ('starting', 'failed'))) THEN
        RAISE EXCEPTION 'ask % cannot go from % to %', OLD.id, OLD.state, NEW.state;
    END IF;
    RETURN NEW;
END
$$;

CREATE TRIGGER teammates_rules BEFORE UPDATE ON teammates
    FOR EACH ROW EXECUTE FUNCTION teammates_rules();
CREATE TRIGGER teammates_no_delete BEFORE DELETE ON teammates
    FOR EACH ROW EXECUTE FUNCTION threads_append_only();
CREATE TRIGGER teammates_no_truncate BEFORE TRUNCATE ON teammates
    FOR EACH STATEMENT EXECUTE FUNCTION threads_append_only();
CREATE TRIGGER teammate_asks_forward BEFORE UPDATE ON teammate_asks
    FOR EACH ROW EXECUTE FUNCTION teammate_asks_forward();
CREATE TRIGGER teammate_asks_no_delete BEFORE DELETE ON teammate_asks
    FOR EACH ROW EXECUTE FUNCTION threads_append_only();
CREATE TRIGGER teammate_asks_no_truncate BEFORE TRUNCATE ON teammate_asks
    FOR EACH STATEMENT EXECUTE FUNCTION threads_append_only();
