-- Teammates phase 2 (docs/plans/teammates.md TM-D8..TM-D10): where an ask
-- came from, and notifications for people.

-- The thread an ask came from (a mention, or an agent's ask_teammate), and
-- how it was made.
ALTER TABLE teammate_asks ADD COLUMN source_thread uuid REFERENCES threads(id) ON DELETE RESTRICT;
ALTER TABLE teammate_asks ADD COLUMN via text NOT NULL DEFAULT 'person'
    CHECK (via IN ('person', 'mention', 'agent'));
ALTER TABLE teammate_asks ADD CONSTRAINT teammate_asks_source
    CHECK ((via = 'person') = (source_thread IS NULL));

-- An ask still changes only its state; where it came from is fixed too.
CREATE OR REPLACE FUNCTION teammate_asks_forward() RETURNS trigger
LANGUAGE plpgsql AS $$
BEGIN
    IF (NEW.id, NEW.teammate_id, NEW.asked_by, NEW.message, NEW.title, NEW.created_at,
        NEW.source_thread, NEW.via)
       IS DISTINCT FROM
       (OLD.id, OLD.teammate_id, OLD.asked_by, OLD.message, OLD.title, OLD.created_at,
        OLD.source_thread, OLD.via) THEN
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

-- What needs or concerns a person (TM-D10). Written with the event it
-- describes; one unread per person, thread and kind.
CREATE TABLE notifications (
    id           bigserial PRIMARY KEY,
    user_id      uuid NOT NULL REFERENCES users(id) ON DELETE RESTRICT,
    team_id      uuid REFERENCES teams(id) ON DELETE RESTRICT,
    kind         text NOT NULL CHECK (kind IN ('approval', 'budget', 'failed', 'access', 'done',
                                               'ask_failed', 'routine_paused')),
    title        text NOT NULL CHECK (length(title) BETWEEN 1 AND 300),
    body         text NOT NULL DEFAULT '' CHECK (length(body) <= 600),
    thread_id    uuid REFERENCES threads(id) ON DELETE RESTRICT,
    teammate_id  uuid REFERENCES teammates(id) ON DELETE RESTRICT,
    routine_id   uuid REFERENCES routines(id) ON DELETE RESTRICT,
    created_at   timestamptz NOT NULL DEFAULT clock_timestamp(),
    read_at      timestamptz
);

CREATE INDEX notifications_user ON notifications (user_id, id DESC);
CREATE UNIQUE INDEX notifications_one_unread ON notifications (user_id, thread_id, kind)
    WHERE read_at IS NULL AND thread_id IS NOT NULL;

-- A notification only gains its read time, once.
CREATE FUNCTION notifications_read_once() RETURNS trigger
LANGUAGE plpgsql AS $$
BEGIN
    IF OLD.read_at IS NOT NULL THEN
        RAISE EXCEPTION 'notification % was already read', OLD.id;
    END IF;
    IF (NEW.id, NEW.user_id, NEW.team_id, NEW.kind, NEW.thread_id, NEW.teammate_id, NEW.routine_id)
       IS DISTINCT FROM
       (OLD.id, OLD.user_id, OLD.team_id, OLD.kind, OLD.thread_id, OLD.teammate_id, OLD.routine_id) THEN
        RAISE EXCEPTION 'a notification keeps what it is about';
    END IF;
    RETURN NEW;
END
$$;

CREATE TRIGGER notifications_read_once BEFORE UPDATE ON notifications
    FOR EACH ROW EXECUTE FUNCTION notifications_read_once();
