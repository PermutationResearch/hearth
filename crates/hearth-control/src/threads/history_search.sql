-- The 512-position separator cannot be tokenized by websearch_to_tsquery.
-- It keeps phrases of the accepted 500-character query from crossing between
-- the original and path-normalized representations when checking exclusions.
WITH query AS (
 SELECT websearch_to_tsquery('simple', $3) AS q,
        greatest(128, least(500, char_length($3))) AS overlap,
        format('%L:512', chr(1))::tsvector AS boundary
),
docs AS (
 SELECT e.thread_id, e.seq, e.kind, e.at, CASE e.kind
   WHEN 'user.message' THEN concat_ws(E'\n', e.payload->>'text', (e.payload - 'text')::text)
   WHEN 'user.note' THEN concat_ws(E'\n', e.payload->>'text', (e.payload - 'text')::text)
   WHEN 'assistant.message' THEN concat_ws(E'\n', e.payload->>'text',
     (SELECT string_agg(concat_ws(' ', c->>'name', c->>'arguments', (c - 'name' - 'arguments')::text), E'\n')
       FROM jsonb_array_elements(CASE jsonb_typeof(e.payload->'tool_calls') WHEN 'array' THEN e.payload->'tool_calls' ELSE '[]'::jsonb END) c
      WHERE c->>'name' IS DISTINCT FROM 'thread_search'), (e.payload - 'text' - 'tool_calls')::text)
   WHEN 'tool.result' THEN CASE WHEN e.payload->>'tool' = 'thread_search' THEN NULL ELSE concat_ws(E'\n', e.payload->>'output', (e.payload - 'output')::text) END
   WHEN 'verify.failed' THEN concat_ws(E'\n', e.payload->>'command', e.payload->>'output', (e.payload - 'command' - 'output')::text)
   WHEN 'turn.failed' THEN concat_ws(E'\n', e.payload->>'error', (e.payload - 'error')::text)
   ELSE e.payload::text END AS body
 FROM thread_events e JOIN unnest($1::uuid[], $2::bigint[]) scope(id, through_seq)
   ON e.thread_id = scope.id AND e.seq <= scope.through_seq
 WHERE e.kind NOT LIKE 'tool.%' OR e.payload->>'tool' IS DISTINCT FROM 'thread_search'
), chunks AS (
 SELECT thread_id, seq, kind, at, i AS start_char, substring(body FROM i FOR 512) AS text
 FROM docs CROSS JOIN query CROSS JOIN LATERAL generate_series(1, char_length(body), 512 - query.overlap) i
), vectors AS (
 SELECT chunks.*,
        to_tsvector('simple'::regconfig, text) AS original,
        to_tsvector('simple'::regconfig, translate(text, '/.', '  ')) AS normalized
 FROM chunks
), matched AS (
 SELECT vectors.*, greatest(ts_rank_cd(original, query.q), ts_rank_cd(normalized, query.q)) AS rank
 FROM vectors CROSS JOIN query
 WHERE (original @@ query.q OR normalized @@ query.q)
   AND (original || query.boundary || normalized) @@ query.q
), neighbors AS (
 SELECT matched.*,
        lag(start_char) OVER (PARTITION BY thread_id, seq ORDER BY start_char) AS previous_start,
        lag(text) OVER (PARTITION BY thread_id, seq ORDER BY start_char) AS previous_text
 FROM matched
), overlap_vectors AS (
 SELECT neighbors.*,
        to_tsvector('simple'::regconfig, substring(previous_text FROM 513 - query.overlap)) AS overlap_original,
        to_tsvector('simple'::regconfig, translate(substring(previous_text FROM 513 - query.overlap), '/.', '  ')) AS overlap_normalized
 FROM neighbors CROSS JOIN query
)
SELECT thread_id, seq, kind, extract(epoch FROM at)::bigint, start_char, text
FROM overlap_vectors CROSS JOIN query
WHERE previous_start IS NULL OR start_char - previous_start <> 512 - query.overlap
   OR NOT ((overlap_original @@ query.q OR overlap_normalized @@ query.q)
           AND (overlap_original || query.boundary || overlap_normalized) @@ query.q)
   OR rank > greatest(ts_rank_cd(overlap_original, query.q), ts_rank_cd(overlap_normalized, query.q))
ORDER BY rank DESC, at DESC, seq DESC, start_char LIMIT $4;
