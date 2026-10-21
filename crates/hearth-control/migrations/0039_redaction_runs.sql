-- Historical redaction, slice 4 (docs/plans/historical-redaction.md): runs,
-- their shards, and the threads a run left for later.
--
-- A run applies one published profile to everything stored. It is cut into
-- shards that workers in every control plane claim through leases; each
-- shard moves a cursor as it goes, so a crashed batch is done again and its
-- receipts and digests make the second time write nothing. A run's first
-- pass covers what was written up to its mark; its second, the catch-up,
-- covers what was written during the first. Pausing, resuming and cancelling
-- bump the run's generation: a write a worker claimed for an older one stops
-- (redaction::runs::Fence).

CREATE TABLE redaction_runs (
    id            uuid PRIMARY KEY DEFAULT gen_random_uuid(),
    profile_id    uuid NOT NULL REFERENCES redaction_profiles (id) ON DELETE RESTRICT,
    state         text NOT NULL DEFAULT 'queued'
                  CHECK (state IN ('queued', 'running', 'paused', 'cancelling', 'cancelled',
                                   'completed', 'failed')),
    -- 1: the main pass; 2: the catch-up over what the first pass's time added.
    pass          smallint NOT NULL DEFAULT 1 CHECK (pass IN (1, 2)),
    generation    integer NOT NULL DEFAULT 1 CHECK (generation >= 1),
    -- What each pass covers: pass 1 up to `mark`, pass 2 up to `catch_up_mark`.
    mark          timestamptz,
    catch_up_mark timestamptz,
    -- What the run did, summed from its shards and sweeps: counts per table
    -- and rule (redaction::scan::Report), never text.
    counts        jsonb NOT NULL DEFAULT '{}' CHECK (jsonb_typeof(counts) = 'object'),
    error         text CHECK (error IS NULL OR length(error) BETWEEN 1 AND 2000),
    -- Who asked; NULL for the local admin, or when publishing started it.
    requested_by  uuid REFERENCES users (id) ON DELETE RESTRICT,
    created_at    timestamptz NOT NULL DEFAULT clock_timestamp(),
    started_at    timestamptz,
    finished_at   timestamptz,
    -- Where the WAL stood when the run finished: WAL before it, and backups
    -- taken before `finished_at`, may still hold what it replaced.
    finished_lsn  pg_lsn,
    CHECK (state <> 'queued' OR started_at IS NULL),
    CHECK (state NOT IN ('running', 'paused', 'completed') OR started_at IS NOT NULL),
    CHECK ((state IN ('cancelled', 'completed', 'failed')) = (finished_at IS NOT NULL)),
    CHECK (pass = 1 OR catch_up_mark IS NOT NULL)
);

-- One unfinished run per profile.
CREATE UNIQUE INDEX redaction_runs_open ON redaction_runs (profile_id)
    WHERE state IN ('queued', 'running', 'paused', 'cancelling');

-- A run moves only along its states (the plan's table), and keeps what it is.
CREATE FUNCTION redaction_runs_moves() RETURNS trigger
LANGUAGE plpgsql AS $$
BEGIN
    IF (NEW.id, NEW.profile_id, NEW.requested_by, NEW.created_at)
       IS DISTINCT FROM (OLD.id, OLD.profile_id, OLD.requested_by, OLD.created_at) THEN
        RAISE EXCEPTION 'a redaction run keeps its profile and who asked for it';
    END IF;
    IF NEW.generation < OLD.generation OR NEW.pass < OLD.pass THEN
        RAISE EXCEPTION 'a redaction run never goes back';
    END IF;
    IF NEW.state IS DISTINCT FROM OLD.state AND NOT (
        (OLD.state = 'queued' AND NEW.state IN ('running', 'cancelling', 'failed'))
        OR (OLD.state = 'running' AND NEW.state IN ('paused', 'cancelling', 'completed', 'failed'))
        OR (OLD.state = 'paused' AND NEW.state IN ('running', 'cancelling'))
        OR (OLD.state = 'cancelling' AND NEW.state = 'cancelled')
    ) THEN
        RAISE EXCEPTION 'a redaction run cannot go from % to %', OLD.state, NEW.state;
    END IF;
    RETURN NEW;
END
$$;

CREATE TRIGGER redaction_runs_moves BEFORE UPDATE ON redaction_runs
    FOR EACH ROW EXECUTE FUNCTION redaction_runs_moves();
CREATE TRIGGER redaction_runs_no_delete BEFORE DELETE ON redaction_runs
    FOR EACH ROW EXECUTE FUNCTION threads_append_only();
CREATE TRIGGER redaction_runs_no_truncate BEFORE TRUNCATE ON redaction_runs
    FOR EACH STATEMENT EXECUTE FUNCTION threads_append_only();

-- A shard: the thread chains whose first thread's id is in [lo, hi), or one
-- store in key order. `cursor` is the last chain or key done.
CREATE TABLE redaction_shards (
    run_id             uuid NOT NULL REFERENCES redaction_runs (id) ON DELETE RESTRICT,
    pass               smallint NOT NULL CHECK (pass IN (1, 2)),
    idx                integer NOT NULL CHECK (idx >= 0),
    kind               text NOT NULL CHECK (kind IN ('threads', 'store')),
    table_name         text REFERENCES redaction_stores (table_name) ON DELETE RESTRICT,
    lo                 uuid,
    hi                 uuid,
    cursor             jsonb,
    state              text NOT NULL DEFAULT 'queued'
                       CHECK (state IN ('queued', 'running', 'completed', 'failed', 'cancelled')),
    lease_owner        text,
    lease_expires_at   timestamptz,
    -- The run's generation when this lease was taken.
    claimed_generation integer,
    failures           integer NOT NULL DEFAULT 0 CHECK (failures >= 0),
    counts             jsonb NOT NULL DEFAULT '{}' CHECK (jsonb_typeof(counts) = 'object'),
    error              text CHECK (error IS NULL OR length(error) BETWEEN 1 AND 2000),
    PRIMARY KEY (run_id, pass, idx),
    CHECK ((kind = 'store') = (table_name IS NOT NULL)),
    CHECK (kind = 'threads' OR (lo IS NULL AND hi IS NULL)),
    CHECK ((lease_owner IS NULL) = (lease_expires_at IS NULL)),
    CHECK ((state = 'running') = (lease_owner IS NOT NULL))
);

CREATE INDEX redaction_shards_open ON redaction_shards (run_id, pass)
    WHERE state IN ('queued', 'running');

CREATE FUNCTION redaction_shards_moves() RETURNS trigger
LANGUAGE plpgsql AS $$
BEGIN
    IF (NEW.run_id, NEW.pass, NEW.idx, NEW.kind, NEW.table_name, NEW.lo, NEW.hi)
       IS DISTINCT FROM (OLD.run_id, OLD.pass, OLD.idx, OLD.kind, OLD.table_name, OLD.lo, OLD.hi) THEN
        RAISE EXCEPTION 'a redaction shard keeps what it covers';
    END IF;
    IF OLD.state IN ('completed', 'failed', 'cancelled') THEN
        RAISE EXCEPTION 'redaction shard %/%/% is finished', OLD.run_id, OLD.pass, OLD.idx;
    END IF;
    IF NEW.state IS DISTINCT FROM OLD.state AND NOT (
        (OLD.state = 'queued' AND NEW.state IN ('running', 'cancelled'))
        OR (OLD.state = 'running' AND NEW.state IN ('queued', 'completed', 'failed', 'cancelled'))
    ) THEN
        RAISE EXCEPTION 'a redaction shard cannot go from % to %', OLD.state, NEW.state;
    END IF;
    RETURN NEW;
END
$$;

CREATE TRIGGER redaction_shards_moves BEFORE UPDATE ON redaction_shards
    FOR EACH ROW EXECUTE FUNCTION redaction_shards_moves();
CREATE TRIGGER redaction_shards_no_delete BEFORE DELETE ON redaction_shards
    FOR EACH ROW EXECUTE FUNCTION threads_append_only();
CREATE TRIGGER redaction_shards_no_truncate BEFORE TRUNCATE ON redaction_shards
    FOR EACH STATEMENT EXECUTE FUNCTION threads_append_only();

-- Threads a run found running or waiting for an approval: a sweep scans each
-- once it is not, under the same run.
CREATE TABLE redaction_deferred (
    run_id      uuid NOT NULL REFERENCES redaction_runs (id) ON DELETE RESTRICT,
    thread_id   uuid NOT NULL,
    deferred_at timestamptz NOT NULL DEFAULT clock_timestamp(),
    swept_at    timestamptz,
    -- What the sweep did (redaction::scan::Report), once it did.
    counts      jsonb NOT NULL DEFAULT '{}' CHECK (jsonb_typeof(counts) = 'object'),
    PRIMARY KEY (run_id, thread_id)
);

CREATE INDEX redaction_deferred_open ON redaction_deferred (run_id) WHERE swept_at IS NULL;

CREATE TRIGGER redaction_deferred_no_delete BEFORE DELETE ON redaction_deferred
    FOR EACH ROW EXECUTE FUNCTION threads_append_only();
CREATE TRIGGER redaction_deferred_no_truncate BEFORE TRUNCATE ON redaction_deferred
    FOR EACH STATEMENT EXECUTE FUNCTION threads_append_only();
