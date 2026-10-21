-- Curated notes (docs/plans/notes.md, phase 1): short entries people keep
-- for every thread of a team, or for every thread one person starts. A
-- thread is given its notes once, as it starts (`thread_notes`), so a note
-- added later reaches the next thread, not that one.

CREATE TABLE notes (
    id          bigserial PRIMARY KEY,
    kind        text NOT NULL CHECK (kind IN ('team', 'person')),
    team_id     uuid REFERENCES teams (id) ON DELETE RESTRICT,
    person_id   uuid REFERENCES users (id) ON DELETE RESTRICT,
    -- One line: a line break would let an entry pose as a header.
    text        text NOT NULL CHECK (length(text) BETWEEN 1 AND 300 AND text !~ '[[:cntrl:]]'),
    -- NULL for the local admin.
    created_by  uuid REFERENCES users (id) ON DELETE RESTRICT,
    created_at  timestamptz NOT NULL DEFAULT clock_timestamp(),
    removed_at  timestamptz,
    removed_by  uuid REFERENCES users (id) ON DELETE RESTRICT,
    CHECK ((kind = 'team') = (team_id IS NOT NULL)),
    CHECK ((kind = 'person') = (person_id IS NOT NULL)),
    CHECK (removed_by IS NULL OR removed_at IS NOT NULL)
);

CREATE INDEX notes_team ON notes (team_id, created_at) WHERE kind = 'team' AND removed_at IS NULL;
CREATE INDEX notes_person ON notes (person_id, created_at) WHERE kind = 'person' AND removed_at IS NULL;

-- The caps hold all of one team's, or one person's, active entries
-- together: 2,200 and 1,375 characters. One writer per owner at a time, so
-- two entries added at once cannot both fit by each seeing the other
-- missing.
CREATE FUNCTION notes_cap() RETURNS trigger
LANGUAGE plpgsql AS $$
DECLARE
    owner uuid := coalesce(NEW.team_id, NEW.person_id);
    cap integer := CASE NEW.kind WHEN 'team' THEN 2200 ELSE 1375 END;
    used integer;
BEGIN
    PERFORM pg_advisory_xact_lock(hashtextextended('hearth-notes:' || owner::text, 0));
    SELECT coalesce(sum(length(text)), 0) INTO used FROM notes
     WHERE kind = NEW.kind AND coalesce(team_id, person_id) = owner AND removed_at IS NULL;
    IF used + length(NEW.text) > cap THEN
        RAISE EXCEPTION '% notes hold at most % characters and % are used: remove one first',
            NEW.kind, cap, used USING ERRCODE = 'check_violation';
    END IF;
    RETURN NEW;
END
$$;

CREATE TRIGGER notes_cap BEFORE INSERT ON notes
    FOR EACH ROW EXECUTE FUNCTION notes_cap();

-- A note's text never changes: it is removed, once, and another added.
-- A redaction may still replace its text (redaction_permits, migration 37).
CREATE FUNCTION notes_rules() RETURNS trigger
LANGUAGE plpgsql AS $$
BEGIN
    IF OLD.removed_at IS NOT NULL THEN
        RAISE EXCEPTION 'note % was removed', OLD.id;
    END IF;
    IF (NEW.id, NEW.kind, NEW.team_id, NEW.person_id, NEW.text, NEW.created_by, NEW.created_at)
       IS DISTINCT FROM
       (OLD.id, OLD.kind, OLD.team_id, OLD.person_id, OLD.text, OLD.created_by, OLD.created_at) THEN
        RAISE EXCEPTION 'a note does not change: remove it and add another';
    END IF;
    RETURN NEW;
END
$$;

CREATE TRIGGER notes_rules BEFORE UPDATE ON notes FOR EACH ROW
    WHEN (NOT redaction_permits('notes', to_jsonb(OLD), to_jsonb(NEW)))
    EXECUTE FUNCTION notes_rules();
CREATE TRIGGER notes_no_delete BEFORE DELETE ON notes
    FOR EACH ROW EXECUTE FUNCTION threads_append_only();
CREATE TRIGGER notes_no_truncate BEFORE TRUNCATE ON notes
    FOR EACH STATEMENT EXECUTE FUNCTION threads_append_only();

-- What a thread was given as it started, written with the thread; its
-- digest is in the thread's `thread.created` event. A thread with no notes
-- has no row. The longest block (every entry one character) is under 16,000.
CREATE TABLE thread_notes (
    thread_id uuid PRIMARY KEY REFERENCES threads (id) ON DELETE RESTRICT,
    text      text NOT NULL CHECK (length(text) BETWEEN 1 AND 16000)
);

CREATE TRIGGER thread_notes_append_only BEFORE DELETE ON thread_notes
    FOR EACH ROW EXECUTE FUNCTION threads_append_only();
CREATE TRIGGER thread_notes_append_only_update BEFORE UPDATE ON thread_notes FOR EACH ROW
    WHEN (NOT redaction_permits('thread_notes', to_jsonb(OLD), to_jsonb(NEW)))
    EXECUTE FUNCTION threads_append_only();
CREATE TRIGGER thread_notes_no_truncate BEFORE TRUNCATE ON thread_notes
    FOR EACH STATEMENT EXECUTE FUNCTION threads_append_only();

-- Both hold text people wrote: historical redaction covers them.
INSERT INTO redaction_stores
    (table_name, key_columns, key_types, text_columns, text_types, thread_column)
VALUES
    ('notes', '{id}', '{bigint}', '{text}', '{text}', NULL),
    ('thread_notes', '{thread_id}', '{uuid}', '{text}', '{text}', 'thread_id');
