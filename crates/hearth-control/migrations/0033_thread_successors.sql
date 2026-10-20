-- A successor thread continues another thread on a different model. Only
-- the person who started the thread can ask for one; the agent has no tool
-- for it. A thread's provider binding and model route stay immutable (0018):
-- the successor is a new thread with its own pinned binding, and it starts
-- from a copy of its predecessor's memory, recorded in both journals
-- (`thread.created`'s `predecessor`, `thread.succeeded`). The predecessor
-- keeps its binding and can be resumed.
--
-- Usage rolls up to the predecessor as it rolls up to a parent (T-D7), so a
-- thread and its successors share one budget. A thread has at most one link
-- up: a subagent has a parent, a successor a predecessor, never both.
ALTER TABLE threads ADD COLUMN predecessor_thread_id uuid REFERENCES threads(id) ON DELETE RESTRICT;
ALTER TABLE threads ADD CONSTRAINT threads_successor_shape CHECK (
    predecessor_thread_id IS NULL
    OR (predecessor_thread_id <> id AND parent_thread_id IS NULL AND provider = 'builtin'));
CREATE INDEX threads_predecessor ON threads (predecessor_thread_id)
    WHERE predecessor_thread_id IS NOT NULL;

-- The link is part of the thread's identity, fixed like its binding.
CREATE OR REPLACE FUNCTION hearth_immutable_provider_binding() RETURNS trigger LANGUAGE plpgsql AS $$
BEGIN
    IF NEW.provider IS DISTINCT FROM OLD.provider
       OR NEW.provider_binding IS DISTINCT FROM OLD.provider_binding
       OR NEW.model IS DISTINCT FROM OLD.model THEN
        RAISE EXCEPTION 'thread provider binding and model route are immutable; create a new thread';
    END IF;
    IF NEW.predecessor_thread_id IS DISTINCT FROM OLD.predecessor_thread_id THEN
        RAISE EXCEPTION 'a thread''s predecessor is fixed when the thread is created';
    END IF;
    RETURN NEW;
END;
$$;
