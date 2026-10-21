-- Historical redaction, slice 1 (docs/plans/historical-redaction.md): the
-- journal chain covers each payload's digest, kept beside it, instead of the
-- payload. A recorded redaction may then replace a payload (and nothing else)
-- while every link still holds. Each redaction is a row of
-- `thread_event_redactions` and an audit event; `integrity::verify` checks
-- the stored payload against the latest redaction's digest, or the original.
--
-- Existing history is re-chained once: its links covered the plaintext, so
-- none would survive a redaction. Each event keeps its old hash in `v1_hash`,
-- so checkpoints written before this migration still verify, and one audit
-- row records the digest of every thread's old head.

-- 1. Each payload's digest, set by the database.
ALTER TABLE thread_events
    ADD COLUMN payload_sha256 bytea,
    ADD COLUMN v1_hash bytea;

CREATE FUNCTION thread_events_digest() RETURNS trigger
LANGUAGE plpgsql AS $$
BEGIN
    NEW.payload_sha256 := sha256(convert_to(NEW.payload::text, 'UTF8'));
    RETURN NEW;
END
$$;

-- `zy_` sorts before the chain's `zz_`: the link covers this digest.
CREATE TRIGGER zy_thread_events_digest BEFORE INSERT ON thread_events
    FOR EACH ROW EXECUTE FUNCTION thread_events_digest();

-- 2. A link covers the digest, not the payload.
CREATE OR REPLACE FUNCTION thread_event_bytes(e thread_events) RETURNS bytea
LANGUAGE sql STABLE AS $$
    SELECT convert_to(concat_ws(chr(31),
        e.thread_id::text,
        e.seq::text,
        (extract(epoch FROM e.at) * 1000000)::bigint::text,
        e.actor_kind,
        coalesce(e.actor_user::text, ''),
        e.kind,
        encode(e.payload_sha256, 'hex')), 'UTF8')
$$;

-- 3. Re-chain what exists, in its original order, keeping the old hashes.
ALTER TABLE thread_events DISABLE TRIGGER thread_events_append_only;
UPDATE thread_events
   SET payload_sha256 = sha256(convert_to(payload::text, 'UTF8')),
       v1_hash = hash;
DO $$
DECLARE
    t thread_events;
    previous bytea;
    current_hash bytea;
    thread uuid := NULL;
BEGIN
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

    IF EXISTS (SELECT 1 FROM thread_events) THEN
        -- The old heads, fixed in the audit chain (bytewise order, as the
        -- verifier rebuilds it), then a checkpoint of the new ones.
        INSERT INTO audit_events (actor_kind, action, outcome, detail)
        SELECT 'system', 'integrity.rechain', 'ok', jsonb_build_object(
                   'scheme', 'payload_sha256',
                   'threads', count(*),
                   'events', (SELECT count(*) FROM thread_events),
                   'v1_heads_sha256', encode(sha256(convert_to(
                       string_agg(h.line, E'\n' ORDER BY h.line COLLATE "C"), 'UTF8')), 'hex'))
          FROM (SELECT DISTINCT ON (thread_id)
                       thread_id::text || ':' || seq::text || ':' || encode(v1_hash, 'hex') AS line
                  FROM thread_events ORDER BY thread_id, seq DESC) h;
        INSERT INTO audit_events (actor_kind, action, outcome, detail)
        SELECT 'system', 'integrity.checkpoint', 'ok', jsonb_build_object('threads',
                   jsonb_agg(jsonb_build_object(
                       'thread', h.thread_id::text, 'seq', h.seq, 'hash', encode(h.hash, 'hex'))
                       ORDER BY h.thread_id))
          FROM (SELECT DISTINCT ON (thread_id) thread_id, seq, hash
                  FROM thread_events ORDER BY thread_id, seq DESC) h;
    END IF;
END
$$;
ALTER TABLE thread_events ENABLE TRIGGER thread_events_append_only;

ALTER TABLE thread_events
    ALTER COLUMN payload_sha256 SET NOT NULL,
    ADD CONSTRAINT thread_events_payload_sha256_size CHECK (octet_length(payload_sha256) = 32),
    ADD CONSTRAINT thread_events_v1_hash_size CHECK (v1_hash IS NULL OR octet_length(v1_hash) = 32);

-- 4. Redaction records: one row per redaction of one event, never changed.
CREATE TABLE thread_event_redactions (
    thread_id   uuid NOT NULL,
    seq         bigint NOT NULL,
    ordinal     integer NOT NULL CHECK (ordinal >= 1),
    at          timestamptz NOT NULL DEFAULT clock_timestamp(),
    profile_id  uuid NOT NULL,
    run_id      uuid NOT NULL,
    from_sha256 bytea NOT NULL CHECK (octet_length(from_sha256) = 32),
    to_sha256   bytea NOT NULL CHECK (octet_length(to_sha256) = 32),
    -- Findings per rule id: {"rule-id": count}. Never the text found.
    findings    jsonb NOT NULL CHECK (jsonb_typeof(findings) = 'object'),
    PRIMARY KEY (thread_id, seq, ordinal),
    FOREIGN KEY (thread_id, seq) REFERENCES thread_events (thread_id, seq)
);

-- The verifier finds each record's audit row (integrity::verify).
CREATE INDEX audit_events_redactions ON audit_events ((detail->>'thread'), (detail->>'seq'))
    WHERE action = 'redaction.applied';

CREATE TRIGGER thread_event_redactions_append_only
    BEFORE UPDATE OR DELETE ON thread_event_redactions
    FOR EACH ROW EXECUTE FUNCTION threads_append_only();
CREATE TRIGGER thread_event_redactions_no_truncate
    BEFORE TRUNCATE ON thread_event_redactions
    FOR EACH STATEMENT EXECUTE FUNCTION threads_append_only();

-- 5. One exception to the journal's append-only rule: inside
-- redact_thread_event(), a payload may be replaced, and nothing else. The
-- serving role has no UPDATE on the journal, so it can reach this only
-- through that function.
CREATE OR REPLACE FUNCTION threads_append_only() RETURNS trigger
LANGUAGE plpgsql AS $$
BEGIN
    IF TG_TABLE_NAME = 'thread_events' AND TG_OP = 'UPDATE' THEN
        IF current_setting('hearth.redacting', true) = 'on'
           AND to_jsonb(NEW) - 'payload' = to_jsonb(OLD) - 'payload' THEN
            RETURN NEW;
        END IF;
    END IF;
    RAISE EXCEPTION '% is append-only', TG_TABLE_NAME;
END
$$;

-- 6. The only way to redact a journal payload. Returns what happened:
-- 'applied'; 'stale' (the payload is no longer the one scanned); 'unchanged'
-- (the replacement is the same text); 'busy' (the thread is running).
CREATE FUNCTION redact_thread_event(
    p_thread uuid, p_seq bigint, p_expected bytea, p_payload jsonb,
    p_profile uuid, p_run uuid, p_findings jsonb
) RETURNS text
LANGUAGE plpgsql SECURITY DEFINER SET search_path = public, pg_temp AS $$
DECLARE
    current_payload jsonb;
    thread_state text;
    team uuid;
    machine uuid;
    from_sha bytea;
    to_sha bytea;
    n integer;
BEGIN
    SELECT e.payload, t.state, t.team_id, t.machine_id
      INTO current_payload, thread_state, team, machine
      FROM thread_events e JOIN threads t ON t.id = e.thread_id
     WHERE e.thread_id = p_thread AND e.seq = p_seq
       FOR UPDATE OF e;
    IF NOT FOUND THEN
        RAISE EXCEPTION 'thread % has no event %', p_thread, p_seq;
    END IF;
    IF jsonb_typeof(p_findings) IS DISTINCT FROM 'object' THEN
        RAISE EXCEPTION 'findings are an object of counts per rule';
    END IF;
    IF jsonb_typeof(p_payload) IS DISTINCT FROM jsonb_typeof(current_payload) THEN
        RAISE EXCEPTION 'a redaction keeps the payload''s shape';
    END IF;
    IF thread_state = 'running' THEN
        RETURN 'busy';
    END IF;
    from_sha := sha256(convert_to(current_payload::text, 'UTF8'));
    IF from_sha IS DISTINCT FROM p_expected THEN
        RETURN 'stale';
    END IF;
    to_sha := sha256(convert_to(p_payload::text, 'UTF8'));
    IF to_sha = from_sha THEN
        RETURN 'unchanged';
    END IF;
    PERFORM set_config('hearth.redacting', 'on', true);
    UPDATE thread_events SET payload = p_payload WHERE thread_id = p_thread AND seq = p_seq;
    PERFORM set_config('hearth.redacting', 'off', true);
    SELECT coalesce(max(ordinal), 0) + 1 INTO n
      FROM thread_event_redactions WHERE thread_id = p_thread AND seq = p_seq;
    INSERT INTO thread_event_redactions
        (thread_id, seq, ordinal, profile_id, run_id, from_sha256, to_sha256, findings)
    VALUES (p_thread, p_seq, n, p_profile, p_run, from_sha, to_sha, p_findings);
    INSERT INTO audit_events (actor_kind, action, team_id, machine_id, outcome, detail)
    VALUES ('system', 'redaction.applied', team, machine, 'ok', jsonb_build_object(
        'thread', p_thread, 'seq', p_seq, 'ordinal', n,
        'profile', p_profile, 'run', p_run,
        'from', encode(from_sha, 'hex'), 'to', encode(to_sha, 'hex'),
        'findings', p_findings));
    RETURN 'applied';
END
$$;

-- Only the serving role may call it (db::apply_runtime_grants grants it).
REVOKE ALL ON FUNCTION redact_thread_event(uuid, bigint, bytea, jsonb, uuid, uuid, jsonb) FROM PUBLIC;
