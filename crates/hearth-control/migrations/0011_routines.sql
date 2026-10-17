-- Routines: scheduled prompts (docs/plans/slice-threads.md T-D16). A
-- routine is a stored spawn payload (T-D13) and a schedule; each firing
-- starts a fresh thread as the person the routine runs as. Firings are kept;
-- a removed routine is kept too, so its threads still say where they came
-- from.

CREATE TABLE routines (
    id             uuid PRIMARY KEY,
    team_id        uuid NOT NULL REFERENCES teams(id) ON DELETE RESTRICT,
    machine_id     uuid NOT NULL,
    name           text NOT NULL CHECK (length(name) BETWEEN 1 AND 100),
    -- Five-field cron or a shorthand, in an IANA time zone.
    schedule       text NOT NULL CHECK (length(schedule) BETWEEN 1 AND 200),
    time_zone      text NOT NULL CHECK (length(time_zone) BETWEEN 1 AND 200),
    -- What each firing starts a thread with.
    message        text NOT NULL CHECK (length(message) >= 1),
    model          text,
    mode           text NOT NULL CHECK (mode IN ('ask', 'auto')),
    workdir        text NOT NULL CHECK (workdir LIKE '/%'),
    verify         text,
    token_budget   bigint NOT NULL CHECK (token_budget > 0),
    -- Firings run as whoever last created, changed or resumed the routine.
    runs_as        uuid NOT NULL REFERENCES users(id) ON DELETE RESTRICT,
    enabled        boolean NOT NULL DEFAULT true,
    paused_reason  text CHECK (paused_reason IS NULL OR length(paused_reason) <= 500),
    -- When it fires next; none while paused or removed.
    next_due_at    timestamptz,
    created_by     uuid NOT NULL REFERENCES users(id) ON DELETE RESTRICT,
    created_at     timestamptz NOT NULL DEFAULT clock_timestamp(),
    updated_at     timestamptz NOT NULL DEFAULT clock_timestamp(),
    removed_at     timestamptz,
    removed_by     uuid REFERENCES users(id) ON DELETE RESTRICT,
    CHECK ((removed_at IS NULL) = (removed_by IS NULL)),
    CHECK (next_due_at IS NULL OR (enabled AND removed_at IS NULL)),
    CHECK (paused_reason IS NULL OR NOT enabled)
);

CREATE UNIQUE INDEX routines_name ON routines (machine_id, lower(name)) WHERE removed_at IS NULL;
CREATE INDEX routines_due ON routines (next_due_at) WHERE next_due_at IS NOT NULL;

CREATE TABLE routine_firings (
    id          bigserial PRIMARY KEY,
    routine_id  uuid NOT NULL REFERENCES routines(id) ON DELETE RESTRICT,
    -- The time it was due; for a person's "run now", when they asked.
    due_at      timestamptz NOT NULL,
    -- The person who asked, for "run now"; none for a scheduled firing.
    manual_by   uuid REFERENCES users(id) ON DELETE RESTRICT,
    fired_at    timestamptz NOT NULL DEFAULT clock_timestamp(),
    -- None while the thread is being started.
    outcome     text CHECK (outcome IN ('started', 'skipped_busy', 'skipped_access', 'failed')),
    detail      text CHECK (detail IS NULL OR length(detail) <= 500),
    -- A scheduled time fires at most once.
    UNIQUE (routine_id, due_at)
);

CREATE INDEX routine_firings_routine ON routine_firings (routine_id, id DESC);

-- The thread a firing started. Kept on the thread, so a firing and its
-- thread cannot disagree.
ALTER TABLE threads ADD COLUMN routine_firing_id bigint UNIQUE
    REFERENCES routine_firings(id) ON DELETE RESTRICT;

-- A routine's identity never changes, and a removed routine stays removed.
CREATE FUNCTION routines_rules() RETURNS trigger
LANGUAGE plpgsql AS $$
BEGIN
    IF (NEW.id, NEW.team_id, NEW.machine_id, NEW.created_by, NEW.created_at)
       IS DISTINCT FROM
       (OLD.id, OLD.team_id, OLD.machine_id, OLD.created_by, OLD.created_at) THEN
        RAISE EXCEPTION 'a routine keeps its identity';
    END IF;
    IF OLD.removed_at IS NOT NULL THEN
        RAISE EXCEPTION 'routine % was removed', OLD.id;
    END IF;
    RETURN NEW;
END
$$;

-- A firing's outcome is written once, after the start.
CREATE FUNCTION routine_firings_settle_once() RETURNS trigger
LANGUAGE plpgsql AS $$
BEGIN
    IF (NEW.id, NEW.routine_id, NEW.due_at, NEW.manual_by, NEW.fired_at)
       IS DISTINCT FROM
       (OLD.id, OLD.routine_id, OLD.due_at, OLD.manual_by, OLD.fired_at) THEN
        RAISE EXCEPTION 'a firing only gains its outcome';
    END IF;
    IF OLD.outcome IS NOT NULL OR NEW.outcome IS NULL THEN
        RAISE EXCEPTION 'firing % is settled once', OLD.id;
    END IF;
    RETURN NEW;
END
$$;

CREATE TRIGGER routines_rules BEFORE UPDATE ON routines
    FOR EACH ROW EXECUTE FUNCTION routines_rules();
CREATE TRIGGER routines_no_delete BEFORE DELETE ON routines
    FOR EACH ROW EXECUTE FUNCTION threads_append_only();
CREATE TRIGGER routines_no_truncate BEFORE TRUNCATE ON routines
    FOR EACH STATEMENT EXECUTE FUNCTION threads_append_only();
CREATE TRIGGER routine_firings_settle_once BEFORE UPDATE ON routine_firings
    FOR EACH ROW EXECUTE FUNCTION routine_firings_settle_once();
CREATE TRIGGER routine_firings_no_delete BEFORE DELETE ON routine_firings
    FOR EACH ROW EXECUTE FUNCTION threads_append_only();
CREATE TRIGGER routine_firings_no_truncate BEFORE TRUNCATE ON routine_firings
    FOR EACH STATEMENT EXECUTE FUNCTION threads_append_only();
