-- Historical redaction, slice 3 (docs/plans/historical-redaction.md): every
-- store in the coverage table besides the journal can be redacted, and only
-- through redact_stored(). Each redaction is a `redaction_records` row and a
-- `redaction.stored` audit row; a receipt says what content a profile has
-- already scanned, so a second pass writes nothing.
--
-- The guards stay as they are. Each one that refuses a changed text column
-- (the append-only tables, frozen tool arguments, finished model calls, read
-- notifications, closed tasks, removed routines and teammates, settled
-- firings, frozen asks) now skips only an update that redaction_permits():
-- one made by the table owner (inside redact_stored(), a SECURITY DEFINER
-- function), while redact_stored() marks that table, changing that store's
-- text columns and nothing else. The serving role keeps whatever it could
-- do before and gains nothing by setting the marker itself.

-- 1. The stores: a table, its key, the text columns a redaction may change,
-- and the thread a row belongs to (a redaction waits while it runs). Only
-- this migration writes it.
CREATE TABLE redaction_stores (
    table_name    text PRIMARY KEY,
    key_columns   text[] NOT NULL CHECK (cardinality(key_columns) >= 1),
    key_types     text[] NOT NULL CHECK (key_types <@ ARRAY['uuid', 'bigint', 'integer', 'text']),
    text_columns  text[] NOT NULL CHECK (cardinality(text_columns) >= 1),
    text_types    text[] NOT NULL CHECK (text_types <@ ARRAY['text', 'jsonb']),
    thread_column text,
    CHECK (cardinality(key_types) = cardinality(key_columns)),
    CHECK (cardinality(text_types) = cardinality(text_columns))
);

INSERT INTO redaction_stores
    (table_name, key_columns, key_types, text_columns, text_types, thread_column)
VALUES
    ('thread_memory_log', '{thread_id,seq}', '{uuid,bigint}', '{text}', '{text}', 'thread_id'),
    ('thread_memory_nodes', '{thread_id,level,idx}', '{uuid,integer,bigint}',
        '{text,digest}', '{text,text}', 'thread_id'),
    ('thread_tool_calls', '{thread_id,call_id}', '{uuid,text}', '{arguments}', '{jsonb}', 'thread_id'),
    ('thread_provider_state', '{thread_id,seq}', '{uuid,bigint}', '{items}', '{jsonb}', 'thread_id'),
    ('threads', '{id}', '{uuid}', '{title,verify,preamble}', '{text,text,text}', 'id'),
    ('model_calls', '{id}', '{bigint}', '{error}', '{text}', 'thread_id'),
    ('thread_renders', '{id}', '{bigint}', '{title,html}', '{text,text}', 'thread_id'),
    ('papercuts', '{id}', '{bigint}', '{summary,resolution_note,fingerprint}',
        '{text,text,text}', NULL),
    ('papercut_occurrences', '{id}', '{bigint}', '{detail}', '{text}', 'thread_id'),
    ('notifications', '{id}', '{bigint}', '{title,body}', '{text,text}', 'thread_id'),
    ('machine_tasks', '{id}', '{bigint}', '{title,detail,note}', '{text,text,text}', NULL),
    ('task_events', '{id}', '{bigint}', '{detail}', '{jsonb}', 'thread_id'),
    ('routines', '{id}', '{uuid}', '{name,message,verify,paused_reason}',
        '{text,text,text,text}', NULL),
    ('routine_firings', '{id}', '{bigint}', '{detail}', '{text}', NULL),
    ('teammates', '{id}', '{uuid}', '{name,brief,verify}', '{text,text,text}', NULL),
    ('teammate_asks', '{id}', '{bigint}', '{message,title,detail}', '{text,text,text}', NULL),
    ('provider_runtime_observations', '{session_id,event_id}', '{uuid,text}',
        '{payload}', '{jsonb}', 'thread_id'),
    ('provider_native_permissions', '{id}', '{uuid}', '{request_payload}', '{jsonb}', NULL),
    ('durable_refs', '{id}', '{uuid}', '{label,path}', '{text,text}', 'thread_id');

CREATE TRIGGER redaction_stores_append_only BEFORE UPDATE OR DELETE ON redaction_stores
    FOR EACH ROW EXECUTE FUNCTION threads_append_only();
CREATE TRIGGER redaction_stores_no_truncate BEFORE TRUNCATE ON redaction_stores
    FOR EACH STATEMENT EXECUTE FUNCTION threads_append_only();

-- 2. Redaction records: one row per redaction of one item, never changed.
-- `key` is the item's key as redact_stored() builds it from the row.
CREATE TABLE redaction_records (
    table_name  text NOT NULL REFERENCES redaction_stores (table_name) ON DELETE RESTRICT,
    key         jsonb NOT NULL CHECK (jsonb_typeof(key) = 'object'),
    ordinal     integer NOT NULL CHECK (ordinal >= 1),
    at          timestamptz NOT NULL DEFAULT clock_timestamp(),
    profile_id  uuid NOT NULL REFERENCES redaction_profiles (id) ON DELETE RESTRICT,
    run_id      uuid NOT NULL,
    from_sha256 bytea NOT NULL CHECK (octet_length(from_sha256) = 32),
    to_sha256   bytea NOT NULL CHECK (octet_length(to_sha256) = 32),
    -- Findings per rule id: {"rule-id": count}. Never the text found.
    findings    jsonb NOT NULL CHECK (jsonb_typeof(findings) = 'object'),
    PRIMARY KEY (table_name, key, ordinal)
);

-- memory_check reads a thread's memory records.
CREATE INDEX redaction_records_thread ON redaction_records ((key ->> 'thread_id'), table_name)
    WHERE key ? 'thread_id';

CREATE TRIGGER redaction_records_append_only BEFORE UPDATE OR DELETE ON redaction_records
    FOR EACH ROW EXECUTE FUNCTION threads_append_only();
CREATE TRIGGER redaction_records_no_truncate BEFORE TRUNCATE ON redaction_records
    FOR EACH STATEMENT EXECUTE FUNCTION threads_append_only();

-- 3. Receipts: the digest of an item's content after a profile scanned it
-- (`thread_events` or a store). An item still holding that content is not
-- scanned again. A receipt only spares work: losing one costs a rescan.
CREATE TABLE redaction_receipts (
    table_name text NOT NULL,
    key        jsonb NOT NULL CHECK (jsonb_typeof(key) = 'object'),
    profile_id uuid NOT NULL REFERENCES redaction_profiles (id) ON DELETE RESTRICT,
    sha256     bytea NOT NULL CHECK (octet_length(sha256) = 32),
    at         timestamptz NOT NULL DEFAULT clock_timestamp(),
    PRIMARY KEY (table_name, key, profile_id)
);

-- 4. Whether an update is a redaction a guard lets through: made by the
-- owner while redact_stored() marks this table, changing nothing but the
-- store's text columns.
CREATE FUNCTION redaction_permits(p_table text, p_old jsonb, p_new jsonb) RETURNS boolean
LANGUAGE sql STABLE SET search_path = public, pg_temp AS $$
    SELECT coalesce(current_setting('hearth.redacting', true) = p_table, false)
       AND current_user = (SELECT pg_get_userbyid(relowner) FROM pg_class
                            WHERE oid = 'redaction_stores'::regclass)
       AND EXISTS (SELECT 1 FROM redaction_stores s
                    WHERE s.table_name = p_table
                      AND p_old - s.text_columns = p_new - s.text_columns)
$$;

-- 5. The guards, unchanged, now skip such an update. A WHEN clause cannot
-- name NEW for DELETE, so each append-only guard is split: DELETE keeps its
-- trigger, UPDATE gets its own. Both still run threads_append_only(), so
-- db::apply_runtime_grants keeps revoking the serving role's UPDATE and
-- DELETE on these tables.
DO $$
DECLARE
    t text;
BEGIN
    FOREACH t IN ARRAY ARRAY[
        'thread_memory_log', 'thread_memory_nodes', 'thread_renders', 'papercut_occurrences',
        'task_events', 'provider_runtime_observations', 'provider_native_permissions']
    LOOP
        EXECUTE format('DROP TRIGGER %I ON %I', t || '_append_only', t);
        EXECUTE format('CREATE TRIGGER %I BEFORE DELETE ON %I
                            FOR EACH ROW EXECUTE FUNCTION threads_append_only()',
                       t || '_append_only', t);
        EXECUTE format('CREATE TRIGGER %I BEFORE UPDATE ON %I FOR EACH ROW
                            WHEN (NOT redaction_permits(%L, to_jsonb(OLD), to_jsonb(NEW)))
                            EXECUTE FUNCTION threads_append_only()',
                       t || '_append_only_update', t, t);
    END LOOP;
    -- Each of these guards is a trigger of the same name as its function.
    FOREACH t IN ARRAY ARRAY[
        'thread_tool_calls:thread_tool_calls_forward', 'model_calls:model_calls_finish_once',
        'notifications:notifications_read_once', 'machine_tasks:machine_tasks_rules',
        'routines:routines_rules', 'routine_firings:routine_firings_settle_once',
        'teammates:teammates_rules', 'teammate_asks:teammate_asks_forward']
    LOOP
        EXECUTE format('DROP TRIGGER %I ON %I', split_part(t, ':', 2), split_part(t, ':', 1));
        EXECUTE format('CREATE TRIGGER %I BEFORE UPDATE ON %I FOR EACH ROW
                            WHEN (NOT redaction_permits(%L, to_jsonb(OLD), to_jsonb(NEW)))
                            EXECUTE FUNCTION %I()',
                       split_part(t, ':', 2), split_part(t, ':', 1), split_part(t, ':', 1),
                       split_part(t, ':', 2));
    END LOOP;
END
$$;

-- 6. The only way to redact a store. `p_key` names the item by its key
-- columns, `p_content` gives every text column's new value (each keeps its
-- JSON type: a NULL stays NULL), and `p_expected` is the SHA-256 of the
-- item's content as scanned (jsonb_build_object of its text columns).
-- Returns 'applied'; 'stale' (the content is no longer the one scanned);
-- 'unchanged' (the new content is the content); 'busy' (the item's thread is
-- running or waiting for an approval).
CREATE FUNCTION redact_stored(
    p_table text, p_key jsonb, p_expected bytea, p_content jsonb,
    p_profile uuid, p_run uuid, p_findings jsonb
) RETURNS text
LANGUAGE plpgsql SECURITY DEFINER SET search_path = public, pg_temp AS $$
DECLARE
    s redaction_stores;
    key_sql text;
    where_sql text;
    content_sql text;
    set_sql text;
    canonical jsonb;
    current_content jsonb;
    thread uuid;
    thread_state text;
    team uuid;
    machine uuid;
    from_sha bytea;
    to_sha bytea;
    n integer;
BEGIN
    SELECT * INTO s FROM redaction_stores WHERE table_name = p_table;
    IF NOT FOUND THEN
        RAISE EXCEPTION '% is not a store redaction covers', p_table;
    END IF;
    IF jsonb_typeof(p_findings) IS DISTINCT FROM 'object' THEN
        RAISE EXCEPTION 'findings are an object of counts per rule';
    END IF;
    IF jsonb_typeof(p_key) IS DISTINCT FROM 'object'
       OR (SELECT array_agg(k ORDER BY k) FROM jsonb_object_keys(p_key) k)
          IS DISTINCT FROM (SELECT array_agg(c ORDER BY c) FROM unnest(s.key_columns) c) THEN
        RAISE EXCEPTION 'a key of % names exactly %', p_table, s.key_columns;
    END IF;
    IF jsonb_typeof(p_content) IS DISTINCT FROM 'object'
       OR (SELECT array_agg(k ORDER BY k) FROM jsonb_object_keys(p_content) k)
          IS DISTINCT FROM (SELECT array_agg(c ORDER BY c) FROM unnest(s.text_columns) c) THEN
        RAISE EXCEPTION 'a redaction of % sets exactly %', p_table, s.text_columns;
    END IF;
    IF (SELECT status FROM redaction_profiles WHERE id = p_profile) IS DISTINCT FROM 'published' THEN
        RAISE EXCEPTION 'only a published profile redacts';
    END IF;

    SELECT string_agg(format('%L, %I', c, c), ', ' ORDER BY o),
           string_agg(format('%I = ($1 ->> %L)::%s', c, c, t), ' AND ' ORDER BY o)
      INTO key_sql, where_sql
      FROM unnest(s.key_columns, s.key_types) WITH ORDINALITY AS k(c, t, o);
    SELECT string_agg(format('%L, %I', c, c), ', ' ORDER BY o),
           string_agg(CASE t WHEN 'jsonb' THEN format('%I = $2 -> %L', c, c)
                             ELSE format('%I = $2 ->> %L', c, c) END, ', ' ORDER BY o)
      INTO content_sql, set_sql
      FROM unnest(s.text_columns, s.text_types) WITH ORDINALITY AS x(c, t, o);

    EXECUTE format('SELECT jsonb_build_object(%s), jsonb_build_object(%s), %s FROM %I WHERE %s FOR UPDATE',
                   key_sql, content_sql,
                   coalesce(quote_ident(s.thread_column), 'NULL::uuid'), s.table_name, where_sql)
       INTO canonical, current_content, thread
      USING p_key;
    IF canonical IS NULL THEN
        RAISE EXCEPTION '% has no item %', p_table, p_key;
    END IF;
    IF EXISTS (SELECT 1 FROM unnest(s.text_columns) c
                WHERE jsonb_typeof(p_content -> c) IS DISTINCT FROM jsonb_typeof(current_content -> c)) THEN
        RAISE EXCEPTION 'a redaction keeps each column''s type';
    END IF;
    IF thread IS NOT NULL THEN
        SELECT t.state, t.team_id, t.machine_id INTO thread_state, team, machine
          FROM threads t WHERE t.id = thread;
        IF thread_state IN ('running', 'waiting_approval') THEN
            RETURN 'busy';
        END IF;
    END IF;
    from_sha := sha256(convert_to(current_content::text, 'UTF8'));
    IF from_sha IS DISTINCT FROM p_expected THEN
        RETURN 'stale';
    END IF;
    to_sha := sha256(convert_to(p_content::text, 'UTF8'));
    IF to_sha = from_sha THEN
        RETURN 'unchanged';
    END IF;

    PERFORM set_config('hearth.redacting', p_table, true);
    EXECUTE format('UPDATE %I SET %s WHERE %s', s.table_name, set_sql, where_sql)
      USING p_key, p_content;
    PERFORM set_config('hearth.redacting', '', true);

    SELECT coalesce(max(ordinal), 0) + 1 INTO n
      FROM redaction_records WHERE table_name = p_table AND key = canonical;
    INSERT INTO redaction_records
        (table_name, key, ordinal, profile_id, run_id, from_sha256, to_sha256, findings)
    VALUES (p_table, canonical, n, p_profile, p_run, from_sha, to_sha, p_findings);
    INSERT INTO audit_events (actor_kind, action, team_id, machine_id, outcome, detail)
    VALUES ('system', 'redaction.stored', team, machine, 'ok', jsonb_build_object(
        'table', p_table, 'key', canonical, 'ordinal', n,
        'profile', p_profile, 'run', p_run,
        'from', encode(from_sha, 'hex'), 'to', encode(to_sha, 'hex'),
        'findings', p_findings));
    INSERT INTO redaction_receipts (table_name, key, profile_id, sha256)
    VALUES (p_table, canonical, p_profile, to_sha)
    ON CONFLICT (table_name, key, profile_id)
        DO UPDATE SET sha256 = EXCLUDED.sha256, at = clock_timestamp();
    RETURN 'applied';
END
$$;

-- Only the serving role may call it (db::apply_runtime_grants grants it).
REVOKE ALL ON FUNCTION redact_stored(text, jsonb, bytea, jsonb, uuid, uuid, jsonb) FROM PUBLIC;
