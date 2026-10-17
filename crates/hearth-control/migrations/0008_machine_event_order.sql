-- Threads piece 4: one order for every thread event on a machine
-- (docs/plans/slice-threads.md T-D5). AHP numbers everything a client sees
-- from one host with a single rising serverSeq; a machine is the host, so its
-- events get a dense number assigned in commit order. The counter row is
-- updated in the same transaction as the event and stays locked until commit,
-- so a later number is never visible before an earlier one.

CREATE TABLE machine_event_counters (
    machine_id  uuid PRIMARY KEY,
    seq         bigint NOT NULL CHECK (seq >= 1)
);

CREATE FUNCTION machine_event_counters_step() RETURNS trigger
LANGUAGE plpgsql AS $$
BEGIN
    IF TG_OP = 'UPDATE' AND (NEW.machine_id <> OLD.machine_id OR NEW.seq <> OLD.seq + 1) THEN
        RAISE EXCEPTION 'a machine event counter only steps by one';
    END IF;
    IF TG_OP = 'INSERT' AND NEW.seq <> 1 THEN
        RAISE EXCEPTION 'a machine event counter starts at 1';
    END IF;
    RETURN NEW;
END
$$;

ALTER TABLE thread_events ADD COLUMN machine_id uuid;
ALTER TABLE thread_events ADD COLUMN machine_seq bigint;

-- Events written before this migration, numbered per machine in the order
-- they were written.
ALTER TABLE thread_events DISABLE TRIGGER thread_events_append_only;
UPDATE thread_events e
   SET machine_id = n.machine_id, machine_seq = n.rn
  FROM (SELECT e2.thread_id, e2.seq, t.machine_id,
               row_number() OVER (PARTITION BY t.machine_id ORDER BY e2.at, e2.thread_id, e2.seq) AS rn
          FROM thread_events e2 JOIN threads t ON t.id = e2.thread_id) n
 WHERE e.thread_id = n.thread_id AND e.seq = n.seq;
ALTER TABLE thread_events ENABLE TRIGGER thread_events_append_only;

-- The counters continue from there (their step rule is added after).
INSERT INTO machine_event_counters (machine_id, seq)
SELECT machine_id, max(machine_seq) FROM thread_events GROUP BY machine_id;

CREATE TRIGGER machine_event_counters_step BEFORE INSERT OR UPDATE ON machine_event_counters
    FOR EACH ROW EXECUTE FUNCTION machine_event_counters_step();
CREATE TRIGGER machine_event_counters_no_delete BEFORE DELETE ON machine_event_counters
    FOR EACH ROW EXECUTE FUNCTION threads_append_only();
CREATE TRIGGER machine_event_counters_no_truncate BEFORE TRUNCATE ON machine_event_counters
    FOR EACH STATEMENT EXECUTE FUNCTION threads_append_only();

ALTER TABLE thread_events ALTER COLUMN machine_id SET NOT NULL;
ALTER TABLE thread_events ALTER COLUMN machine_seq SET NOT NULL;
ALTER TABLE thread_events ADD CONSTRAINT thread_events_machine_order UNIQUE (machine_id, machine_seq);

-- A new event takes its machine's next number: the counter must have been
-- stepped to exactly this value in this transaction (the unique constraint
-- refuses a number taken twice), and the machine is the thread's own.
CREATE FUNCTION thread_events_machine_seq() RETURNS trigger
LANGUAGE plpgsql AS $$
DECLARE
    owner uuid;
    current bigint;
BEGIN
    SELECT machine_id INTO owner FROM threads WHERE id = NEW.thread_id;
    IF NEW.machine_id IS DISTINCT FROM owner THEN
        RAISE EXCEPTION 'thread event for machine % belongs to machine %', NEW.machine_id, owner;
    END IF;
    SELECT seq INTO current FROM machine_event_counters WHERE machine_id = owner;
    IF NEW.machine_seq IS DISTINCT FROM current THEN
        RAISE EXCEPTION 'machine_seq % is not the machine counter %', NEW.machine_seq, current;
    END IF;
    RETURN NEW;
END
$$;

CREATE TRIGGER thread_events_machine_seq BEFORE INSERT ON thread_events
    FOR EACH ROW EXECUTE FUNCTION thread_events_machine_seq();
