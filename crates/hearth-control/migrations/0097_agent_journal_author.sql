-- A journal event an agent wrote names the person it runs under
-- (docs/plans/child-agent-governance.md, slice 1). Migration 6 allowed the kind
-- `agent` but forbade it with a person, so a parent's words to its subagent
-- were written as `user`, and read as the person's.
--
-- Earlier rows stay as written: the journal is append-only and hash-chained.
-- No code ever wrote `agent`, so the new rule holds for every existing row; a
-- row that broke it would stop this migration rather than be changed by it.
DO $$
DECLARE
    old_check text;
BEGIN
    SELECT conname INTO STRICT old_check
      FROM pg_constraint
     WHERE conrelid = 'thread_events'::regclass
       AND contype = 'c'
       AND pg_get_constraintdef(oid) LIKE '%actor_user IS NOT NULL%';
    EXECUTE format('ALTER TABLE thread_events DROP CONSTRAINT %I', old_check);
END
$$;

ALTER TABLE thread_events ADD CONSTRAINT thread_events_actor_person
    CHECK ((actor_kind IN ('user', 'agent')) = (actor_user IS NOT NULL));
