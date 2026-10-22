-- The eval gate on team notes (docs/plans/notes.md, phase 3, and
-- docs/plans/eval-harness.md): how each team note was judged when it was
-- added. A team keeping eval suites with cases needs a passing `hold` run
-- whose candidate adds the note's text; the note keeps that run. A team with
-- none adds the note unevaluated. Person notes are not judged.
--
-- Team notes added before this migration have neither: they were never
-- judged, and are shown as unevaluated.

ALTER TABLE notes
    ADD COLUMN evaluated text CHECK (evaluated IN ('verdict', 'unevaluated')),
    ADD COLUMN eval_run uuid REFERENCES eval_runs (id) ON DELETE RESTRICT,
    ADD CONSTRAINT notes_evaluated_team CHECK (kind = 'team' OR evaluated IS NULL),
    ADD CONSTRAINT notes_evaluated_run CHECK ((evaluated = 'verdict') = (eval_run IS NOT NULL));

-- How a note was judged is part of what does not change.
CREATE OR REPLACE FUNCTION notes_rules() RETURNS trigger
LANGUAGE plpgsql AS $$
BEGIN
    IF OLD.removed_at IS NOT NULL THEN
        RAISE EXCEPTION 'note % was removed', OLD.id;
    END IF;
    IF (NEW.id, NEW.kind, NEW.team_id, NEW.person_id, NEW.text, NEW.created_by, NEW.created_at,
        NEW.evaluated, NEW.eval_run)
       IS DISTINCT FROM
       (OLD.id, OLD.kind, OLD.team_id, OLD.person_id, OLD.text, OLD.created_by, OLD.created_at,
        OLD.evaluated, OLD.eval_run) THEN
        RAISE EXCEPTION 'a note does not change: remove it and add another';
    END IF;
    RETURN NEW;
END
$$;
