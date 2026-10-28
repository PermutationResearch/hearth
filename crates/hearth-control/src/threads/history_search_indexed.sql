-- The 512-position separator cannot be tokenized by websearch_to_tsquery.
-- It keeps phrases of the accepted 500-character query from crossing between
-- the original and path-normalized representations when checking exclusions.
WITH query AS (
 SELECT websearch_to_tsquery('simple', $3) AS q,
        greatest(128, least(500, char_length($3))) AS overlap,
        format('%L:512', chr(1))::tsvector AS boundary
), vectors AS (
 SELECT p.thread_id,p.seq,p.kind,p.at,p.start_char,p.text,p.original,p.normalized
 FROM history_search_passages p JOIN unnest($1::uuid[], $2::bigint[]) scope(id,through_seq)
 ON p.thread_id=scope.id AND p.seq <= scope.through_seq CROSS JOIN query
 WHERE (p.original @@ query.q OR p.normalized @@ query.q)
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
