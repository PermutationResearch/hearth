-- Skills (docs/plans/skills.md, phases 1 and 2): a team's procedures for a
-- kind of task, kept as versions people write. A version is published only
-- with a passing `improve` eval run whose candidate adds it, and a thread is
-- given the team's published index once, as it starts: the index joins its
-- frozen notes block (`thread_notes`) and `thread_skills` names the versions.

CREATE TABLE skills (
    id            uuid PRIMARY KEY,
    team_id       uuid NOT NULL REFERENCES teams (id) ON DELETE RESTRICT,
    -- Agent Skills' name rule: lower case, digits and single hyphens.
    name          text NOT NULL CHECK (length(name) <= 64 AND name ~ '^[a-z0-9]+(-[a-z0-9]+)*$'),
    version       integer NOT NULL CHECK (version >= 1),
    -- One line, saying when to use it: the index shows it to every thread.
    description   text NOT NULL CHECK (length(description) BETWEEN 1 AND 200 AND description !~ '[[:cntrl:]]'),
    body          text NOT NULL CHECK (length(body) BETWEEN 1 AND 20000),
    state         text NOT NULL DEFAULT 'draft' CHECK (state IN ('draft', 'published', 'retired')),
    -- NULL for the local admin.
    created_by    uuid REFERENCES users (id) ON DELETE RESTRICT,
    created_at    timestamptz NOT NULL DEFAULT clock_timestamp(),
    -- The passing `improve` run it was published on, and that run's candidate
    -- digest, which the control plane computed from this version's text.
    eval_run      uuid REFERENCES eval_runs (id) ON DELETE RESTRICT,
    eval_candidate text,
    published_at  timestamptz,
    published_by  uuid REFERENCES users (id) ON DELETE RESTRICT,
    retired_at    timestamptz,
    retired_by    uuid REFERENCES users (id) ON DELETE RESTRICT,
    UNIQUE (team_id, name, version),
    CHECK (state <> 'draft' OR (eval_run IS NULL AND published_at IS NULL AND retired_at IS NULL)),
    CHECK (state <> 'published' OR (eval_run IS NOT NULL AND eval_candidate IS NOT NULL
                                     AND published_at IS NOT NULL AND retired_at IS NULL)),
    CHECK (state <> 'retired' OR retired_at IS NOT NULL),
    CHECK ((eval_run IS NULL) = (eval_candidate IS NULL)),
    CHECK (published_by IS NULL OR published_at IS NOT NULL),
    CHECK (retired_by IS NULL OR retired_at IS NOT NULL)
);

-- One published version per team and name: publishing retires the one before.
CREATE UNIQUE INDEX skills_one_published ON skills (team_id, name) WHERE state = 'published';
CREATE INDEX skills_team ON skills (team_id, name, version);

-- A version's text never changes, and it moves only forward: draft ->
-- published -> retired, or draft -> retired. Publishing needs a passing
-- `improve` run of one of the same team's suites, whose candidate is the
-- digest recorded beside it.
CREATE FUNCTION skills_rules() RETURNS trigger
LANGUAGE plpgsql AS $$
DECLARE
    run record;
BEGIN
    IF (NEW.id, NEW.team_id, NEW.name, NEW.version, NEW.description, NEW.body,
        NEW.created_by, NEW.created_at)
       IS DISTINCT FROM
       (OLD.id, OLD.team_id, OLD.name, OLD.version, OLD.description, OLD.body,
        OLD.created_by, OLD.created_at) THEN
        RAISE EXCEPTION 'a skill version does not change: write a new version';
    END IF;
    IF OLD.state = 'retired' THEN
        RAISE EXCEPTION 'skill version % was retired', OLD.id;
    END IF;
    IF NEW.state = OLD.state THEN
        IF (NEW.eval_run, NEW.eval_candidate, NEW.published_at, NEW.published_by,
            NEW.retired_at, NEW.retired_by)
           IS DISTINCT FROM
           (OLD.eval_run, OLD.eval_candidate, OLD.published_at, OLD.published_by,
            OLD.retired_at, OLD.retired_by) THEN
            RAISE EXCEPTION 'a skill version changes only by being published or retired';
        END IF;
        RETURN NEW;
    END IF;
    IF NEW.state = 'published' THEN
        IF OLD.state <> 'draft' THEN
            RAISE EXCEPTION 'only a draft is published';
        END IF;
        SELECT r.state, r.mode, r.candidate, s.team_id INTO run
          FROM eval_runs r JOIN eval_suites s ON s.id = r.suite_id
         WHERE r.id = NEW.eval_run;
        IF NOT FOUND OR run.state <> 'passed' OR run.mode <> 'improve'
           OR run.team_id <> NEW.team_id OR run.candidate <> NEW.eval_candidate THEN
            RAISE EXCEPTION 'a skill is published only on a passing improve run of its team''s suite, for this version'
                USING ERRCODE = 'check_violation';
        END IF;
    ELSIF NEW.state = 'retired' THEN
        IF (NEW.eval_run, NEW.eval_candidate, NEW.published_at, NEW.published_by)
           IS DISTINCT FROM
           (OLD.eval_run, OLD.eval_candidate, OLD.published_at, OLD.published_by) THEN
            RAISE EXCEPTION 'retiring a skill keeps how it was published';
        END IF;
    ELSE
        RAISE EXCEPTION 'a skill version does not go back to draft';
    END IF;
    RETURN NEW;
END
$$;

-- Named to fire before `skills_upon_redaction_retire` (triggers fire in name
-- order): a redaction changes only text, so this one stands aside for it.
CREATE TRIGGER skills_rules BEFORE UPDATE ON skills FOR EACH ROW
    WHEN (NOT redaction_permits('skills', to_jsonb(OLD), to_jsonb(NEW)))
    EXECUTE FUNCTION skills_rules();

-- A published version's digest is in the verdict it was published on, so its
-- text is never changed in place: a redaction of it retires it in the same
-- statement. A person writes the replacement.
CREATE FUNCTION skills_redaction_retires() RETURNS trigger
LANGUAGE plpgsql AS $$
BEGIN
    IF OLD.state = 'published' THEN
        NEW.state := 'retired';
        NEW.retired_at := clock_timestamp();
        NEW.retired_by := NULL;
    END IF;
    RETURN NEW;
END
$$;

CREATE TRIGGER skills_upon_redaction_retire BEFORE UPDATE ON skills FOR EACH ROW
    WHEN (redaction_permits('skills', to_jsonb(OLD), to_jsonb(NEW)))
    EXECUTE FUNCTION skills_redaction_retires();
CREATE TRIGGER skills_no_delete BEFORE DELETE ON skills
    FOR EACH ROW EXECUTE FUNCTION threads_append_only();
CREATE TRIGGER skills_no_truncate BEFORE TRUNCATE ON skills
    FOR EACH STATEMENT EXECUTE FUNCTION threads_append_only();

-- The versions a thread's index named, written once with the thread.
CREATE TABLE thread_skills (
    thread_id uuid NOT NULL REFERENCES threads (id) ON DELETE RESTRICT,
    skill_id  uuid NOT NULL REFERENCES skills (id) ON DELETE RESTRICT,
    PRIMARY KEY (thread_id, skill_id)
);

CREATE TRIGGER thread_skills_no_update BEFORE UPDATE ON thread_skills
    FOR EACH ROW EXECUTE FUNCTION threads_append_only();
CREATE TRIGGER thread_skills_no_delete BEFORE DELETE ON thread_skills
    FOR EACH ROW EXECUTE FUNCTION threads_append_only();
CREATE TRIGGER thread_skills_no_truncate BEFORE TRUNCATE ON thread_skills
    FOR EACH STATEMENT EXECUTE FUNCTION threads_append_only();

-- The frozen block now holds the skill index (at most 3,000 characters and
-- its header) after the notes.
ALTER TABLE thread_notes DROP CONSTRAINT thread_notes_text_check,
    ADD CONSTRAINT thread_notes_text_check CHECK (length(text) BETWEEN 1 AND 19500);

-- Descriptions and bodies are text people wrote about threads: historical
-- redaction covers them. Names are identifiers, kept as they are.
INSERT INTO redaction_stores
    (table_name, key_columns, key_types, text_columns, text_types, thread_column)
VALUES
    ('skills', '{id}', '{uuid}', '{description,body}', '{text,text}', NULL);
