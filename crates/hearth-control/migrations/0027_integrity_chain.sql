-- Tamper evidence for the audit log and the thread journal (conformance review
-- defect 5). Append-only triggers stop ordinary changes, but the database owner
-- can disable them. A hash chain makes any rewrite detectable:
-- `hearth-control audit verify` recomputes both chains in Rust from the stored
-- columns, and every backup manifest records the audit head off the host.
--
-- Audit: one chain over every row, in `chain_seq` order. The head is a single
-- row locked by each insert, so the order is the commit-safe insert order.
-- Thread journal: one chain per thread, in `seq` order. A thread's events are
-- already serialized by its row lock, so threads never wait on each other.
--
-- hash = sha256(previous hash || fields joined by U+001F); the first previous
-- hash is 32 zero bytes. Fields use only built-in text forms (decimal integers,
-- microseconds since the epoch, uuid text, jsonb text) so an independent
-- verifier can rebuild the same bytes. The triggers ignore any chain values a
-- client sends, and run as the table owner, so a runtime role needs no rights
-- on the head row.

ALTER TABLE audit_events
    ADD COLUMN chain_seq bigint,
    ADD COLUMN prev_hash bytea,
    ADD COLUMN hash bytea;
ALTER TABLE thread_events
    ADD COLUMN prev_hash bytea,
    ADD COLUMN hash bytea;

CREATE TABLE audit_chain_head (
    singleton boolean PRIMARY KEY DEFAULT true CHECK (singleton),
    seq       bigint NOT NULL CHECK (seq >= 0),
    hash      bytea NOT NULL CHECK (octet_length(hash) = 32)
);

CREATE FUNCTION audit_event_bytes(seq bigint, e audit_events) RETURNS bytea
LANGUAGE sql STABLE AS $$
    SELECT convert_to(concat_ws(chr(31),
        seq::text,
        (extract(epoch FROM e.at) * 1000000)::bigint::text,
        e.actor_kind,
        coalesce(e.actor_user_id::text, ''),
        e.action,
        coalesce(e.team_id::text, ''),
        coalesce(e.machine_id::text, ''),
        coalesce(e.host_id::text, ''),
        e.outcome,
        e.detail::text), 'UTF8')
$$;

CREATE FUNCTION thread_event_bytes(e thread_events) RETURNS bytea
LANGUAGE sql STABLE AS $$
    SELECT convert_to(concat_ws(chr(31),
        e.thread_id::text,
        e.seq::text,
        (extract(epoch FROM e.at) * 1000000)::bigint::text,
        e.actor_kind,
        coalesce(e.actor_user::text, ''),
        e.kind,
        e.payload::text), 'UTF8')
$$;

-- Existing rows, in their original order.
ALTER TABLE audit_events DISABLE TRIGGER audit_events_no_update_or_delete;
ALTER TABLE thread_events DISABLE TRIGGER thread_events_append_only;
DO $$
DECLARE
    r audit_events;
    t thread_events;
    previous bytea := decode(repeat('00', 32), 'hex');
    current_hash bytea;
    n bigint := 0;
    thread uuid := NULL;
BEGIN
    FOR r IN SELECT * FROM audit_events ORDER BY id LOOP
        n := n + 1;
        current_hash := sha256(previous || audit_event_bytes(n, r));
        UPDATE audit_events SET chain_seq = n, prev_hash = previous, hash = current_hash
         WHERE id = r.id;
        previous := current_hash;
    END LOOP;
    INSERT INTO audit_chain_head (singleton, seq, hash) VALUES (true, n, previous);

    FOR t IN SELECT * FROM thread_events ORDER BY thread_id, seq LOOP
        IF thread IS DISTINCT FROM t.thread_id THEN
            thread := t.thread_id;
            previous := decode(repeat('00', 32), 'hex');
        END IF;
        current_hash := sha256(previous || thread_event_bytes(t));
        UPDATE thread_events SET prev_hash = previous, hash = current_hash
         WHERE thread_id = t.thread_id AND seq = t.seq;
        previous := current_hash;
    END LOOP;
END
$$;
ALTER TABLE audit_events ENABLE TRIGGER audit_events_no_update_or_delete;
ALTER TABLE thread_events ENABLE TRIGGER thread_events_append_only;

ALTER TABLE audit_events
    ALTER COLUMN chain_seq SET NOT NULL,
    ALTER COLUMN prev_hash SET NOT NULL,
    ALTER COLUMN hash SET NOT NULL,
    ADD CONSTRAINT audit_events_chain_seq_unique UNIQUE (chain_seq),
    ADD CONSTRAINT audit_events_hash_size CHECK (octet_length(hash) = 32 AND octet_length(prev_hash) = 32);
ALTER TABLE thread_events
    ALTER COLUMN prev_hash SET NOT NULL,
    ALTER COLUMN hash SET NOT NULL,
    ADD CONSTRAINT thread_events_hash_size CHECK (octet_length(hash) = 32 AND octet_length(prev_hash) = 32);

CREATE FUNCTION audit_events_chain() RETURNS trigger
LANGUAGE plpgsql SECURITY DEFINER SET search_path = public, pg_temp AS $$
DECLARE
    head audit_chain_head;
BEGIN
    SELECT * INTO head FROM audit_chain_head FOR UPDATE;
    NEW.chain_seq := head.seq + 1;
    NEW.prev_hash := head.hash;
    NEW.hash := sha256(head.hash || audit_event_bytes(NEW.chain_seq, NEW));
    UPDATE audit_chain_head SET seq = NEW.chain_seq, hash = NEW.hash;
    RETURN NEW;
END
$$;

CREATE FUNCTION thread_events_chain() RETURNS trigger
LANGUAGE plpgsql SECURITY DEFINER SET search_path = public, pg_temp AS $$
DECLARE
    previous bytea;
BEGIN
    IF NEW.seq = 1 THEN
        previous := decode(repeat('00', 32), 'hex');
    ELSE
        SELECT hash INTO previous FROM thread_events
         WHERE thread_id = NEW.thread_id AND seq = NEW.seq - 1;
        IF previous IS NULL THEN
            RAISE EXCEPTION 'thread_events chain: thread % has no event %', NEW.thread_id, NEW.seq - 1;
        END IF;
    END IF;
    NEW.prev_hash := previous;
    NEW.hash := sha256(previous || thread_event_bytes(NEW));
    RETURN NEW;
END
$$;

-- `zz_` sorts last: BEFORE triggers run in name order, so the hash covers
-- the row after every other trigger has set its values.
CREATE TRIGGER zz_audit_events_chain BEFORE INSERT ON audit_events
    FOR EACH ROW EXECUTE FUNCTION audit_events_chain();
CREATE TRIGGER zz_thread_events_chain BEFORE INSERT ON thread_events
    FOR EACH ROW EXECUTE FUNCTION thread_events_chain();
