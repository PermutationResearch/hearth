-- Weekly self-improvement report queries (docs/plans/self-improvement.md).
-- Read-only, against the non-materialized view improvement_signal_observations
-- (the improvement signals migration). Run each in a REPEATABLE READ READ ONLY transaction after
-- authorizing the team and repo scope. Bind:
--   $1 = team UUID, $2 = repo UUID,
--   $3 = the reporting week's UTC Monday (run after its end),
--   $4 = the caller's viewable machine UUIDs (thread access is per machine).
--
-- Unknown classifications and user cancellations stay visible and are never
-- folded into the failure rate.

-- Per-tool/model/detector-version baseline: four complete prior UTC weeks.
SELECT tool, model_binding, detector_version,
       count(*) FILTER (WHERE failure_class IS DISTINCT FROM 'UserAborted') AS eligible,
       count(*) FILTER (WHERE tool_failed AND failure_class IS DISTINCT FROM 'UserAborted') AS errors,
       count(*) FILTER (WHERE tool_failed AND failure_class IS NULL) AS unclassified_errors,
       count(*) FILTER (WHERE failure_class = 'UserAborted') AS user_aborted,
       round(100.0 * count(*) FILTER (WHERE tool_failed AND failure_class IS DISTINCT FROM 'UserAborted') /
         nullif(count(*) FILTER (WHERE failure_class IS DISTINCT FROM 'UserAborted'), 0), 2) AS error_pct
FROM improvement_signal_observations
WHERE team_id = $1 AND repo_id = $2 AND signal_kind = 'tool.result' AND machine_id = ANY($4)
  AND observed_at >= $3::text::timestamptz - interval '28 days' AND observed_at < $3::text::timestamptz
GROUP BY tool, model_binding, detector_version
ORDER BY tool, model_binding, detector_version;

-- Current-week spike vs the prior four weeks, windows exclude aborted calls.
WITH counts AS (
 SELECT tool, model_binding, detector_version,
   count(*) FILTER (WHERE observed_at < $3::text::timestamptz AND failure_class IS DISTINCT FROM 'UserAborted') AS bn,
   count(*) FILTER (WHERE observed_at < $3::text::timestamptz AND tool_failed AND failure_class IS DISTINCT FROM 'UserAborted') AS be,
   count(*) FILTER (WHERE observed_at >= $3::text::timestamptz AND failure_class IS DISTINCT FROM 'UserAborted') AS cn,
   count(*) FILTER (WHERE observed_at >= $3::text::timestamptz AND tool_failed AND failure_class IS DISTINCT FROM 'UserAborted') AS ce
 FROM improvement_signal_observations
 WHERE team_id = $1 AND repo_id = $2 AND signal_kind = 'tool.result' AND machine_id = ANY($4)
   AND observed_at >= $3::text::timestamptz - interval '28 days'
   AND observed_at < $3::text::timestamptz + interval '7 days'
 GROUP BY tool, model_binding, detector_version
), rates AS (
 SELECT *, be::numeric / nullif(bn, 0) AS baseline_rate,
           ce::numeric / nullif(cn, 0) AS current_rate FROM counts
)
SELECT *, CASE WHEN bn < 30 OR cn < 10 THEN 'insufficient_data'
  WHEN current_rate - baseline_rate >= 0.10
       AND (baseline_rate = 0 OR current_rate >= 2 * baseline_rate) THEN 'spike'
  ELSE 'no_spike' END AS status
FROM rates ORDER BY tool, model_binding, detector_version;

-- Pattern groups use controlled, privacy-safe signatures and run references.
-- 'new' means no matching signature/version/model/tool in the baseline.
WITH scoped AS (
 SELECT * FROM improvement_signal_observations
 WHERE team_id = $1 AND repo_id = $2 AND signal_kind = 'tool.result' AND machine_id = ANY($4)
   AND tool_failed AND failure_class IS DISTINCT FROM 'UserAborted'
   AND pattern_key IS NOT NULL
   AND observed_at >= $3::text::timestamptz - interval '28 days'
   AND observed_at < $3::text::timestamptz + interval '7 days'
), ranked AS (
 SELECT *, row_number() OVER (PARTITION BY tool, model_binding, detector_version, pattern_key
                              ORDER BY observed_at DESC, thread_id, run_seq) AS example_rank
 FROM scoped WHERE observed_at >= $3::text::timestamptz
)
SELECT r.tool, r.model_binding, r.detector_version, r.pattern_key,
       count(*) AS failures,
       count(DISTINCT (r.thread_id, r.run_seq)) AS runs,
       array_agg(r.thread_id::text || ':' || r.run_seq::text ORDER BY r.example_rank)
         FILTER (WHERE r.example_rank <= 3) AS example_runs,
       NOT EXISTS (SELECT 1 FROM scoped b WHERE b.observed_at < $3::text::timestamptz
         AND b.tool IS NOT DISTINCT FROM r.tool
         AND b.model_binding IS NOT DISTINCT FROM r.model_binding
         AND b.detector_version IS NOT DISTINCT FROM r.detector_version
         AND b.pattern_key = r.pattern_key) AS new_in_baseline
FROM ranked r GROUP BY r.tool, r.model_binding, r.detector_version, r.pattern_key
ORDER BY failures DESC, r.pattern_key;

-- Seven-day keep rate for observations made during the reporting week.
SELECT count(*) AS observations,
       count(*) FILTER (WHERE unavailable_reason IS NOT NULL OR eligible_lines IS NULL OR eligible_lines <= 0 OR kept IS NULL OR kept < 0 OR kept > eligible_lines) AS unavailable,
       sum(kept) FILTER (WHERE unavailable_reason IS NULL AND eligible_lines > 0 AND kept BETWEEN 0 AND eligible_lines) AS kept_lines,
       sum(eligible_lines) FILTER (WHERE unavailable_reason IS NULL AND eligible_lines > 0 AND kept BETWEEN 0 AND eligible_lines) AS eligible_lines,
       round(100.0 * sum(kept) FILTER (WHERE unavailable_reason IS NULL AND eligible_lines > 0 AND kept BETWEEN 0 AND eligible_lines) /
         nullif(sum(eligible_lines) FILTER (WHERE unavailable_reason IS NULL AND eligible_lines > 0 AND kept BETWEEN 0 AND eligible_lines), 0), 2) AS keep_pct
FROM improvement_signal_observations
WHERE team_id = $1 AND repo_id = $2 AND signal_kind = 'improvement.keep_rate' AND machine_id = ANY($4)
  AND observed_at >= $3::text::timestamptz AND observed_at < $3::text::timestamptz + interval '7 days';
