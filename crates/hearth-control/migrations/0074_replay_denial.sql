-- A replay is a call: `run_again` reads the team's rules again, so a deny rule
-- added while the control plane was down refuses a read-only replay before it
-- runs. That refusal settles a call that had already started, so
-- `running -> denied` joins the forward transitions. Every other step is as
-- migrations 7 and 48 have it.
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
        OR (OLD.state = 'running' AND NEW.state IN ('done', 'failed', 'uncertain', 'cancelled', 'denied'))
    ) THEN
        RAISE EXCEPTION 'tool call % cannot go from % to %', OLD.call_id, OLD.state, NEW.state;
    END IF;
    RETURN NEW;
END
$$;
