-- Thread search (docs/plans/thread-search.md): the journal's text, indexed for
-- full-text search. The text is computed from each event's payload, so it is
-- no column: the journal's append-only guard and its one redaction exception
-- see nothing new, and a redaction re-indexes the event in its own
-- transaction.

-- An event's searchable text, or NULL for a kind that is not searched. It is
-- cut to its first 100,000 characters: a tsvector must stay under 1 MB, and an
-- index that could fail would refuse the append. A search's own call and
-- result are left out: they quote other threads, and a search would find
-- itself and every search before it.
CREATE FUNCTION thread_event_search_text(p_kind text, p_payload jsonb) RETURNS text
LANGUAGE plpgsql IMMUTABLE PARALLEL SAFE AS $$
BEGIN
    RETURN left(CASE p_kind
        WHEN 'user.message' THEN p_payload ->> 'text'
        WHEN 'assistant.message' THEN concat_ws(E'\n', p_payload ->> 'text', (
            SELECT string_agg(concat_ws(' ', c ->> 'name', c ->> 'arguments'), E'\n')
              FROM jsonb_array_elements(CASE jsonb_typeof(p_payload -> 'tool_calls')
                                        WHEN 'array' THEN p_payload -> 'tool_calls'
                                        ELSE '[]'::jsonb END) c
             WHERE c ->> 'name' IS DISTINCT FROM 'thread_search'))
        WHEN 'tool.result' THEN CASE WHEN p_payload ->> 'tool' = 'thread_search' THEN NULL
                                     ELSE p_payload ->> 'output' END
        WHEN 'verify.failed' THEN concat_ws(E'\n', p_payload ->> 'command', p_payload ->> 'output')
        WHEN 'turn.failed' THEN p_payload ->> 'error'
    END, 100000);
END
$$;

-- Only the kinds that hold text are indexed; a search names the same kinds.
CREATE INDEX thread_events_search ON thread_events
    USING gin (to_tsvector('simple'::regconfig, thread_event_search_text(kind, payload)))
    WHERE kind IN ('user.message', 'assistant.message', 'tool.result', 'verify.failed', 'turn.failed');
