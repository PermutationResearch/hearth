-- Preserve the existing 512-character passages at 384-character intervals,
-- but scan the body once rather than repeatedly seeking from its start. Large
-- tool results otherwise hold the journal lock long enough to lose a run lease.
CREATE OR REPLACE FUNCTION history_search_event_passages(event_kind text, event_payload jsonb)
RETURNS TABLE (start_char int, passage text, original tsvector, normalized tsvector)
LANGUAGE sql STABLE AS $$
    WITH body AS MATERIALIZED (
        SELECT CASE event_kind
            WHEN 'user.message' THEN concat_ws(E'\n', event_payload->>'text', (event_payload - 'text')::text)
            WHEN 'user.note' THEN concat_ws(E'\n', event_payload->>'text', (event_payload - 'text')::text)
            WHEN 'assistant.message' THEN concat_ws(E'\n', event_payload->>'text',
                (SELECT string_agg(concat_ws(' ', c->>'name', c->>'arguments', (c - 'name' - 'arguments')::text), E'\n')
                   FROM jsonb_array_elements(CASE jsonb_typeof(event_payload->'tool_calls') WHEN 'array' THEN event_payload->'tool_calls' ELSE '[]'::jsonb END) c
                  WHERE c->>'name' IS DISTINCT FROM 'thread_search'), (event_payload - 'text' - 'tool_calls')::text)
            WHEN 'tool.result' THEN CASE WHEN event_payload->>'tool' = 'thread_search' THEN NULL ELSE concat_ws(E'\n', event_payload->>'output', (event_payload - 'output')::text) END
            WHEN 'verify.failed' THEN concat_ws(E'\n', event_payload->>'command', event_payload->>'output', (event_payload - 'command' - 'output')::text)
            WHEN 'turn.failed' THEN concat_ws(E'\n', event_payload->>'error', (event_payload - 'error')::text)
            ELSE event_payload::text END AS text
        WHERE event_kind NOT LIKE 'tool.%' OR event_payload->>'tool' IS DISTINCT FROM 'thread_search'
    ), chunks AS MATERIALIZED (
        -- PostgreSQL regex repetition bounds stop at 255, so two adjacent
        -- repetitions form each 384-character chunk. The s flag includes newlines.
        SELECT ord, parts[1] AS chunk
        FROM body CROSS JOIN LATERAL regexp_matches(body.text, '(.{1,192}.{0,192})', 'gs') WITH ORDINALITY AS m(parts, ord)
    ), passages AS (
        SELECT ((ord - 1) * 384 + 1)::int AS start_char,
               chunk || left(coalesce(lead(chunk) OVER (ORDER BY ord), ''), 128) AS passage
        FROM chunks
    )
    SELECT start_char, passage,
           to_tsvector('simple'::regconfig, passage),
           to_tsvector('simple'::regconfig, translate(passage, '/.', '  '))
    FROM passages
$$;
