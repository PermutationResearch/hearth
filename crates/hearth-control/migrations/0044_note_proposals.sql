-- Curated notes, phase 2 (docs/plans/notes.md): an agent proposes a note
-- with the `note` tool, and a person accepts or declines it. A proposal is
-- never part of a prompt: only an accepted note is, and only in threads
-- started after it was accepted.

CREATE TABLE note_proposals (
    id          bigserial PRIMARY KEY,
    kind        text NOT NULL CHECK (kind IN ('team', 'person')),
    -- The team of the thread that proposed it; for a person's note, also
    -- whose notes it is about.
    team_id     uuid NOT NULL REFERENCES teams (id) ON DELETE RESTRICT,
    person_id   uuid REFERENCES users (id) ON DELETE RESTRICT,
    op          text NOT NULL CHECK (op IN ('add', 'replace', 'remove')),
    -- The entry a replace or remove is about.
    target_id   bigint REFERENCES notes (id) ON DELETE RESTRICT,
    -- The entry an add or replace proposes, as the agent wrote it.
    text        text CHECK (text IS NULL OR (length(text) BETWEEN 1 AND 300 AND text !~ '[[:cntrl:]]')),
    -- Where it came from: the thread, the tool call, and the reply that
    -- made the call.
    thread_id   uuid NOT NULL REFERENCES threads (id) ON DELETE RESTRICT,
    call_id     text NOT NULL,
    seq         bigint NOT NULL,
    proposed_at timestamptz NOT NULL DEFAULT clock_timestamp(),
    state       text NOT NULL DEFAULT 'proposed' CHECK (state IN ('proposed', 'accepted', 'declined')),
    decided_by  uuid REFERENCES users (id) ON DELETE RESTRICT,
    decided_at  timestamptz,
    -- The entry accepting it added (an add or a replace).
    note_id     bigint REFERENCES notes (id) ON DELETE RESTRICT,
    UNIQUE (thread_id, call_id),
    CHECK ((kind = 'person') = (person_id IS NOT NULL)),
    CHECK ((op = 'add') = (target_id IS NULL)),
    CHECK ((op = 'remove') = (text IS NULL)),
    CHECK ((state = 'proposed') = (decided_at IS NULL)),
    CHECK (note_id IS NULL OR (state = 'accepted' AND op <> 'remove'))
);

CREATE INDEX note_proposals_open ON note_proposals (team_id, kind, proposed_at)
    WHERE state = 'proposed';
CREATE INDEX note_proposals_thread ON note_proposals (thread_id);

-- A proposal is decided once: proposed, then accepted or declined, and
-- nothing about it changes but that. A redaction may still replace its text.
CREATE FUNCTION note_proposals_decide_once() RETURNS trigger
LANGUAGE plpgsql AS $$
BEGIN
    IF OLD.state <> 'proposed' THEN
        RAISE EXCEPTION 'proposal % was % already', OLD.id, OLD.state;
    END IF;
    IF NEW.state NOT IN ('accepted', 'declined') THEN
        RAISE EXCEPTION 'a proposal is accepted or declined';
    END IF;
    IF (NEW.id, NEW.kind, NEW.team_id, NEW.person_id, NEW.op, NEW.target_id, NEW.text,
        NEW.thread_id, NEW.call_id, NEW.seq, NEW.proposed_at)
       IS DISTINCT FROM
       (OLD.id, OLD.kind, OLD.team_id, OLD.person_id, OLD.op, OLD.target_id, OLD.text,
        OLD.thread_id, OLD.call_id, OLD.seq, OLD.proposed_at) THEN
        RAISE EXCEPTION 'a proposal does not change: accept or decline it';
    END IF;
    RETURN NEW;
END
$$;

CREATE TRIGGER note_proposals_decide_once BEFORE UPDATE ON note_proposals FOR EACH ROW
    WHEN (NOT redaction_permits('note_proposals', to_jsonb(OLD), to_jsonb(NEW)))
    EXECUTE FUNCTION note_proposals_decide_once();
CREATE TRIGGER note_proposals_no_delete BEFORE DELETE ON note_proposals
    FOR EACH ROW EXECUTE FUNCTION threads_append_only();
CREATE TRIGGER note_proposals_no_truncate BEFORE TRUNCATE ON note_proposals
    FOR EACH STATEMENT EXECUTE FUNCTION threads_append_only();

-- The people who may decide a proposal hear of it in their inbox.
ALTER TABLE notifications DROP CONSTRAINT notifications_kind_check;
ALTER TABLE notifications ADD CONSTRAINT notifications_kind_check CHECK (kind IN (
    'approval', 'budget', 'failed', 'access', 'done', 'ask_failed', 'routine_paused',
    'team_note_proposal', 'person_note_proposal'));

-- What an agent wrote: historical redaction covers it, with its thread.
INSERT INTO redaction_stores
    (table_name, key_columns, key_types, text_columns, text_types, thread_column)
VALUES
    ('note_proposals', '{id}', '{bigint}', '{text}', '{text}', 'thread_id');
