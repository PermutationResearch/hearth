-- Team approval rules (docs/plans/approval-rules.md, phase 1): `deny`, `ask`
-- and `allow` rules a team's admins keep on top of a thread's mode. A rule
-- names a tool and, for `bash` only, an argv prefix. Rows are never edited: a
-- rule is removed, once, and another added.

-- A `bash` rule's command: 1 to 16 words, each a string with no control
-- characters. A word is 1 to 100 characters as written (checked where it is
-- added); 200 here, so a redaction marker that lengthens one still fits.
CREATE FUNCTION approval_rule_command_ok(command jsonb) RETURNS boolean
LANGUAGE sql IMMUTABLE AS $$
    SELECT CASE WHEN jsonb_typeof(command) <> 'array' THEN false ELSE
        jsonb_array_length(command) BETWEEN 1 AND 16
        AND NOT EXISTS (
            SELECT 1 FROM jsonb_array_elements(command) AS w (word)
             WHERE jsonb_typeof(word) <> 'string'
                OR length(word #>> '{}') NOT BETWEEN 1 AND 200
                OR (word #>> '{}') ~ '[[:cntrl:]]'
        )
    END
$$;

CREATE TABLE approval_rules (
    id          bigserial PRIMARY KEY,
    team_id     uuid NOT NULL REFERENCES teams (id) ON DELETE RESTRICT,
    decision    text NOT NULL CHECK (decision IN ('deny', 'ask', 'allow')),
    tool        text NOT NULL CHECK (length(tool) BETWEEN 1 AND 64 AND tool !~ '[[:cntrl:][:space:]]'),
    -- NULL: the rule covers every call of the tool.
    command     jsonb CHECK (command IS NULL OR approval_rule_command_ok(command)),
    -- One line: the person sees it when a call waits, the model when one is
    -- refused.
    reason      text NOT NULL CHECK (length(reason) BETWEEN 1 AND 300 AND reason !~ '[[:cntrl:]]'),
    -- NULL for the local admin.
    created_by  uuid REFERENCES users (id) ON DELETE RESTRICT,
    created_at  timestamptz NOT NULL DEFAULT clock_timestamp(),
    removed_at  timestamptz,
    removed_by  uuid REFERENCES users (id) ON DELETE RESTRICT,
    CHECK (command IS NULL OR tool = 'bash'),
    CHECK (removed_by IS NULL OR removed_at IS NOT NULL)
);

-- Read at every tool call of the team's threads.
CREATE INDEX approval_rules_active ON approval_rules (team_id, id) WHERE removed_at IS NULL;

-- At most 200 active rules per team. One writer per team at a time, so two
-- rules added at once cannot both fit by each seeing the other missing.
CREATE FUNCTION approval_rules_cap() RETURNS trigger
LANGUAGE plpgsql AS $$
DECLARE
    used integer;
BEGIN
    PERFORM pg_advisory_xact_lock(hashtextextended('hearth-approval-rules:' || NEW.team_id::text, 0));
    SELECT count(*) INTO used FROM approval_rules
     WHERE team_id = NEW.team_id AND removed_at IS NULL;
    IF used >= 200 THEN
        RAISE EXCEPTION 'a team keeps at most 200 approval rules and has %: remove one first', used
            USING ERRCODE = 'check_violation';
    END IF;
    RETURN NEW;
END
$$;

CREATE TRIGGER approval_rules_cap BEFORE INSERT ON approval_rules
    FOR EACH ROW EXECUTE FUNCTION approval_rules_cap();

-- A rule never changes: it is removed, once, and another added. A redaction
-- may still replace its command and reason (redaction_permits, migration 37).
CREATE FUNCTION approval_rules_rules() RETURNS trigger
LANGUAGE plpgsql AS $$
BEGIN
    IF OLD.removed_at IS NOT NULL THEN
        RAISE EXCEPTION 'approval rule % was removed', OLD.id;
    END IF;
    IF (NEW.id, NEW.team_id, NEW.decision, NEW.tool, NEW.command, NEW.reason, NEW.created_by,
        NEW.created_at)
       IS DISTINCT FROM
       (OLD.id, OLD.team_id, OLD.decision, OLD.tool, OLD.command, OLD.reason, OLD.created_by,
        OLD.created_at) THEN
        RAISE EXCEPTION 'an approval rule does not change: remove it and add another';
    END IF;
    RETURN NEW;
END
$$;

CREATE TRIGGER approval_rules_rules BEFORE UPDATE ON approval_rules FOR EACH ROW
    WHEN (NOT redaction_permits('approval_rules', to_jsonb(OLD), to_jsonb(NEW)))
    EXECUTE FUNCTION approval_rules_rules();
CREATE TRIGGER approval_rules_no_delete BEFORE DELETE ON approval_rules
    FOR EACH ROW EXECUTE FUNCTION threads_append_only();
CREATE TRIGGER approval_rules_no_truncate BEFORE TRUNCATE ON approval_rules
    FOR EACH STATEMENT EXECUTE FUNCTION threads_append_only();

-- A team's deny rule refuses a call before it waits or runs (proposed ->
-- denied), and refuses an approved call when the rule was added while it
-- waited (approved -> denied). Every other step is as migration 7 has it.
CREATE OR REPLACE FUNCTION thread_tool_calls_forward() RETURNS trigger
LANGUAGE plpgsql AS $$
BEGIN
    IF (NEW.thread_id, NEW.call_id, NEW.run_seq, NEW.reply_seq, NEW.position, NEW.tool,
        NEW.arguments, NEW.class, NEW.created_at)
       IS DISTINCT FROM
       (OLD.thread_id, OLD.call_id, OLD.run_seq, OLD.reply_seq, OLD.position, OLD.tool,
        OLD.arguments, OLD.class, OLD.created_at) THEN
        RAISE EXCEPTION 'a tool call only changes its state';
    END IF;
    IF NEW.state = OLD.state THEN
        RETURN NEW;
    END IF;
    IF NOT (
        (OLD.state = 'proposed' AND NEW.state IN ('pending_approval', 'running', 'denied', 'failed', 'cancelled'))
        OR (OLD.state = 'pending_approval' AND NEW.state IN ('approved', 'denied', 'cancelled'))
        OR (OLD.state = 'approved' AND NEW.state IN ('running', 'denied', 'cancelled'))
        OR (OLD.state = 'running' AND NEW.state IN ('done', 'failed', 'uncertain', 'cancelled'))
    ) THEN
        RAISE EXCEPTION 'tool call % cannot go from % to %', OLD.call_id, OLD.state, NEW.state;
    END IF;
    RETURN NEW;
END
$$;

-- A rule's command and reason are text people wrote: historical redaction
-- covers them.
INSERT INTO redaction_stores
    (table_name, key_columns, key_types, text_columns, text_types, thread_column)
VALUES
    ('approval_rules', '{id}', '{bigint}', '{command,reason}', '{jsonb,text}', NULL);
