-- Passage index for history searches of at most 128 characters. Such a query
-- has a 128-character overlap, so its 512-character passages start every 384
-- characters; longer queries keep scanning the journal (history_search.sql).
-- The index is a derived copy of journal text: the trigger below rewrites an
-- event's passages in the same transaction as its insert or redaction.
CREATE TABLE history_search_passages (
    thread_id uuid NOT NULL,
    seq bigint NOT NULL,
    kind text NOT NULL,
    at timestamptz NOT NULL,
    start_char int NOT NULL,
    text text NOT NULL,
    original tsvector NOT NULL,
    normalized tsvector NOT NULL,
    PRIMARY KEY (thread_id, seq, start_char)
);

-- The searchable body of one event. It must stay identical to the docs CTE
-- in history_search.sql; the hybrid_history tests compare the two queries.
CREATE FUNCTION history_search_event_passages(event_kind text, event_payload jsonb)
RETURNS TABLE (start_char int, passage text, original tsvector, normalized tsvector)
LANGUAGE sql STABLE AS $$
    SELECT i, p.passage,
           to_tsvector('simple'::regconfig, p.passage),
           to_tsvector('simple'::regconfig, translate(p.passage, '/.', '  '))
    FROM (SELECT CASE event_kind
        WHEN 'user.message' THEN concat_ws(E'\n', event_payload->>'text', (event_payload - 'text')::text)
        WHEN 'user.note' THEN concat_ws(E'\n', event_payload->>'text', (event_payload - 'text')::text)
        WHEN 'assistant.message' THEN concat_ws(E'\n', event_payload->>'text',
            (SELECT string_agg(concat_ws(' ', c->>'name', c->>'arguments', (c - 'name' - 'arguments')::text), E'\n')
               FROM jsonb_array_elements(CASE jsonb_typeof(event_payload->'tool_calls') WHEN 'array' THEN event_payload->'tool_calls' ELSE '[]'::jsonb END) c
              WHERE c->>'name' IS DISTINCT FROM 'thread_search'), (event_payload - 'text' - 'tool_calls')::text)
        WHEN 'tool.result' THEN CASE WHEN event_payload->>'tool' = 'thread_search' THEN NULL ELSE concat_ws(E'\n', event_payload->>'output', (event_payload - 'output')::text) END
        WHEN 'verify.failed' THEN concat_ws(E'\n', event_payload->>'command', event_payload->>'output', (event_payload - 'command' - 'output')::text)
        WHEN 'turn.failed' THEN concat_ws(E'\n', event_payload->>'error', (event_payload - 'error')::text)
        ELSE event_payload::text END AS body
        WHERE event_kind NOT LIKE 'tool.%' OR event_payload->>'tool' IS DISTINCT FROM 'thread_search'
    ) d
    CROSS JOIN LATERAL generate_series(1, char_length(d.body), 384) i
    CROSS JOIN LATERAL (SELECT substring(d.body FROM i FOR 512) AS passage) p
$$;

-- SECURITY DEFINER: the serving role may append and redact events but has no
-- write privilege on the derived index (see apply_runtime_grants).
CREATE FUNCTION history_search_refresh() RETURNS trigger
LANGUAGE plpgsql SECURITY DEFINER SET search_path = public, pg_temp AS $$
BEGIN
    IF TG_OP IN ('DELETE', 'UPDATE') THEN
        DELETE FROM history_search_passages WHERE thread_id = OLD.thread_id AND seq = OLD.seq;
    END IF;
    IF TG_OP = 'DELETE' THEN
        RETURN OLD;
    END IF;
    INSERT INTO history_search_passages
    SELECT NEW.thread_id, NEW.seq, NEW.kind, NEW.at, p.start_char, p.passage, p.original, p.normalized
    FROM history_search_event_passages(NEW.kind, NEW.payload) p;
    RETURN NEW;
END $$;
CREATE TRIGGER history_search_maintain AFTER INSERT OR UPDATE OR DELETE ON thread_events
    FOR EACH ROW EXECUTE FUNCTION history_search_refresh();

-- Backfill takes time and disk space proportional to the journal.
INSERT INTO history_search_passages
SELECT e.thread_id, e.seq, e.kind, e.at, p.start_char, p.passage, p.original, p.normalized
FROM thread_events e CROSS JOIN LATERAL history_search_event_passages(e.kind, e.payload) p;

CREATE INDEX history_search_passages_original ON history_search_passages USING gin (original);
CREATE INDEX history_search_passages_normalized ON history_search_passages USING gin (normalized);
