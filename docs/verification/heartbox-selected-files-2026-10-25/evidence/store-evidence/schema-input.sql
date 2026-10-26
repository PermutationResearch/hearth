-- Registry: who exists, which teams, which hosts, which machines, who may use
-- them, and an append-only record of what was asked and what happened.

CREATE TABLE users (
    id            uuid PRIMARY KEY,
    oidc_issuer   text NOT NULL,
    oidc_subject  text NOT NULL,
    email         text,
    display_name  text,
    created_at    timestamptz NOT NULL DEFAULT clock_timestamp(),
    UNIQUE (oidc_issuer, oidc_subject)
);

CREATE TABLE teams (
    id          uuid PRIMARY KEY,
    slug        text NOT NULL UNIQUE CHECK (slug ~ '^[a-z]([a-z0-9-]{0,38}[a-z0-9])?$'),
    name        text NOT NULL CHECK (length(name) BETWEEN 1 AND 200),
    created_at  timestamptz NOT NULL DEFAULT clock_timestamp()
);

CREATE TABLE team_members (
    team_id   uuid NOT NULL REFERENCES teams(id) ON DELETE CASCADE,
    user_id   uuid NOT NULL REFERENCES users(id) ON DELETE CASCADE,
    role      text NOT NULL CHECK (role IN ('member', 'admin', 'owner')),
    added_at  timestamptz NOT NULL DEFAULT clock_timestamp(),
    PRIMARY KEY (team_id, user_id)
);

CREATE TABLE hosts (
    id               uuid PRIMARY KEY,
    name             text NOT NULL UNIQUE CHECK (name ~ '^[a-z]([a-z0-9-]{0,38}[a-z0-9])?$'),
    ssh_user         text NOT NULL CHECK (ssh_user ~ '^[a-z_][a-z0-9_-]{0,31}$'),
    ssh_address      text NOT NULL CHECK (ssh_address ~ '^[A-Za-z0-9.:-]{1,253}$'),
    ssh_port         integer NOT NULL CHECK (ssh_port BETWEEN 1 AND 65535),
    -- Pinned at enrollment; every RPC connection must present exactly this key.
    ssh_host_key     text NOT NULL,
    region           text NOT NULL CHECK (region ~ '^[a-z0-9-]{1,40}$'),
    arch             text NOT NULL CHECK (arch IN ('aarch64', 'x86_64')),
    enrolled_at      timestamptz NOT NULL DEFAULT clock_timestamp(),
    last_checked_at  timestamptz
);

CREATE TABLE machines (
    id                 uuid PRIMARY KEY,
    team_id            uuid NOT NULL REFERENCES teams(id) ON DELETE RESTRICT,
    name               text NOT NULL CHECK (name ~ '^[a-z]([a-z0-9-]{0,38}[a-z0-9])?$'),
    host_id            uuid NOT NULL REFERENCES hosts(id) ON DELETE RESTRICT,
    -- The machine's name on its host: m-<12 hex of id>, so two teams can both
    -- have a machine called "dev".
    host_machine_name  text NOT NULL CHECK (host_machine_name ~ '^m-[0-9a-f]{12}$'),
    image              text NOT NULL,
    vcpus              integer NOT NULL CHECK (vcpus BETWEEN 1 AND 32),
    mem_mib            integer NOT NULL CHECK (mem_mib >= 128),
    disk_gib           integer CHECK (disk_gib >= 1),
    -- A cache of what the host last reported. Every action asks the host.
    state              text NOT NULL CHECK (state IN ('creating', 'running', 'stopped')),
    last_stop          text,
    guest_ip           text,
    guest_host_key     text,
    idle_stop_minutes  integer NOT NULL DEFAULT 30 CHECK (idle_stop_minutes > 0),
    cloned_from        uuid REFERENCES machines(id) ON DELETE SET NULL,
    created_by         uuid REFERENCES users(id) ON DELETE SET NULL,
    created_at         timestamptz NOT NULL DEFAULT clock_timestamp(),
    state_checked_at   timestamptz,
    UNIQUE (team_id, name),
    UNIQUE (host_id, host_machine_name)
);

CREATE TABLE machine_grants (
    machine_id  uuid NOT NULL REFERENCES machines(id) ON DELETE CASCADE,
    user_id     uuid NOT NULL REFERENCES users(id) ON DELETE CASCADE,
    role        text NOT NULL CHECK (role IN ('viewer', 'editor', 'owner')),
    granted_at  timestamptz NOT NULL DEFAULT clock_timestamp(),
    PRIMARY KEY (machine_id, user_id)
);

-- No foreign keys: the record must outlive the users, teams, hosts and
-- machines it mentions.
CREATE TABLE audit_events (
    id             bigserial PRIMARY KEY,
    at             timestamptz NOT NULL DEFAULT clock_timestamp(),
    actor_kind     text NOT NULL CHECK (actor_kind IN ('user', 'local_admin', 'system')),
    actor_user_id  uuid,
    action         text NOT NULL,
    team_id        uuid,
    machine_id     uuid,
    host_id        uuid,
    outcome        text NOT NULL CHECK (outcome IN ('ok', 'denied', 'failed')),
    detail         jsonb NOT NULL DEFAULT '{}'::jsonb,
    CHECK ((actor_kind = 'user') = (actor_user_id IS NOT NULL))
);

CREATE INDEX audit_events_team_at ON audit_events (team_id, at DESC);
CREATE INDEX audit_events_machine_at ON audit_events (machine_id, at DESC);

CREATE FUNCTION audit_events_append_only() RETURNS trigger
LANGUAGE plpgsql AS $$
BEGIN
    RAISE EXCEPTION 'audit_events is append-only';
END
$$;

CREATE TRIGGER audit_events_no_update_or_delete
    BEFORE UPDATE OR DELETE ON audit_events
    FOR EACH ROW EXECUTE FUNCTION audit_events_append_only();

CREATE TRIGGER audit_events_no_truncate
    BEFORE TRUNCATE ON audit_events
    FOR EACH STATEMENT EXECUTE FUNCTION audit_events_append_only();

-- Sign-in. A CLI login has three legs:
--   1. login_requests: the CLI asked to log in; we sent the browser to the
--      provider with this state, nonce and our own PKCE verifier.
--   2. login_codes: the provider vouched for a user; the CLI's loopback got a
--      one-time code, redeemable only with the CLI's PKCE verifier.
--   3. sessions: what the CLI holds afterwards.
-- Codes and session tokens are stored as SHA-256 hashes only.

CREATE TABLE login_requests (
    state               text PRIMARY KEY,
    nonce               text NOT NULL,
    idp_code_verifier   text NOT NULL,
    cli_redirect_uri    text NOT NULL,
    cli_state           text NOT NULL,
    cli_code_challenge  text NOT NULL,
    created_at          timestamptz NOT NULL DEFAULT clock_timestamp(),
    expires_at          timestamptz NOT NULL,
    consumed_at         timestamptz
);

CREATE TABLE login_codes (
    code_sha256         text PRIMARY KEY,
    user_id             uuid NOT NULL REFERENCES users(id) ON DELETE CASCADE,
    cli_code_challenge  text NOT NULL,
    created_at          timestamptz NOT NULL DEFAULT clock_timestamp(),
    expires_at          timestamptz NOT NULL,
    used_at             timestamptz
);

CREATE TABLE sessions (
    id            uuid PRIMARY KEY,
    user_id       uuid NOT NULL REFERENCES users(id) ON DELETE CASCADE,
    token_sha256  text NOT NULL UNIQUE,
    created_at    timestamptz NOT NULL DEFAULT clock_timestamp(),
    expires_at    timestamptz NOT NULL,
    revoked_at    timestamptz,
    user_agent    text
);

CREATE INDEX sessions_user ON sessions (user_id);

-- Every SSH certificate the control plane signs. Certificates live five
-- minutes and carry one principal (the machine), so this table answers "who
-- could log in where, when" after the fact. Append-only, like audit_events.

CREATE TABLE ssh_certificates (
    id               uuid PRIMARY KEY,
    serial           bigint NOT NULL UNIQUE,
    user_id          uuid NOT NULL,
    machine_id       uuid NOT NULL,
    principal        text NOT NULL,
    key_id           text NOT NULL,
    key_fingerprint  text NOT NULL,
    valid_after      timestamptz NOT NULL,
    valid_before     timestamptz NOT NULL,
    issued_at        timestamptz NOT NULL DEFAULT clock_timestamp(),
    CHECK (valid_before > valid_after)
);

CREATE INDEX ssh_certificates_machine ON ssh_certificates (machine_id, issued_at DESC);
CREATE INDEX ssh_certificates_user ON ssh_certificates (user_id, issued_at DESC);

CREATE FUNCTION ssh_certificates_append_only() RETURNS trigger
LANGUAGE plpgsql AS $$
BEGIN
    RAISE EXCEPTION 'ssh_certificates is append-only';
END
$$;

CREATE TRIGGER ssh_certificates_no_update_or_delete
    BEFORE UPDATE OR DELETE ON ssh_certificates
    FOR EACH ROW EXECUTE FUNCTION ssh_certificates_append_only();

CREATE TRIGGER ssh_certificates_no_truncate
    BEFORE TRUNCATE ON ssh_certificates
    FOR EACH STATEMENT EXECUTE FUNCTION ssh_certificates_append_only();

-- When someone last had a tunnel open to the machine (set when a tunnel opens
-- and when it closes). The idle sweep stops a running machine whose latest of
-- this and its last state change is older than its idle_stop_minutes, unless a
-- tunnel is open right now.
ALTER TABLE machines ADD COLUMN last_activity_at timestamptz;

-- Browser sign-in. A web login has no CLI loopback leg: the callback creates
-- the session directly and sets it as an HttpOnly cookie. Sessions record
-- which way they were made, and each kind is accepted only on its own path:
-- CLI sessions as a bearer token, web sessions as the cookie.

ALTER TABLE login_requests
    ADD COLUMN kind text NOT NULL DEFAULT 'cli' CHECK (kind IN ('cli', 'web')),
    ADD COLUMN web_return_to text,
    ALTER COLUMN cli_redirect_uri DROP NOT NULL,
    ALTER COLUMN cli_state DROP NOT NULL,
    ALTER COLUMN cli_code_challenge DROP NOT NULL,
    ADD CONSTRAINT login_requests_kind_fields CHECK (
        (kind = 'cli' AND cli_redirect_uri IS NOT NULL AND cli_state IS NOT NULL
                      AND cli_code_challenge IS NOT NULL AND web_return_to IS NULL)
     OR (kind = 'web' AND web_return_to IS NOT NULL AND cli_redirect_uri IS NULL
                      AND cli_state IS NULL AND cli_code_challenge IS NULL)
    );

ALTER TABLE sessions
    ADD COLUMN kind text NOT NULL DEFAULT 'cli' CHECK (kind IN ('cli', 'web'));

-- Threads: the built-in agent's conversations (docs/plans/slice-threads.md).
--
-- A thread belongs to a machine, but keeps only its id (no foreign key), as
-- audit rows do: the history must outlive the machine. A thread whose
-- machine is gone cannot run, and is still readable by the team's admins.
--
-- thread_events is the journal clients replay; its seq is the AHP serverSeq.
-- The OptChat memory (log, insert-only nodes, the stored view) is separate:
-- it is what the model sees, the journal is what people see.
-- model_calls is the token ledger.

CREATE TABLE threads (
    id                uuid PRIMARY KEY,
    team_id           uuid NOT NULL REFERENCES teams(id) ON DELETE RESTRICT,
    machine_id        uuid NOT NULL,
    started_by        uuid NOT NULL REFERENCES users(id) ON DELETE RESTRICT,
    parent_thread_id  uuid REFERENCES threads(id) ON DELETE RESTRICT,
    depth             integer NOT NULL DEFAULT 0 CHECK (depth BETWEEN 0 AND 8),
    title             text NOT NULL CHECK (length(title) BETWEEN 1 AND 200),
    model             text NOT NULL,
    mode              text NOT NULL DEFAULT 'ask' CHECK (mode IN ('ask', 'auto')),
    state             text NOT NULL DEFAULT 'idle'
                      CHECK (state IN ('idle', 'running', 'waiting_approval', 'waiting_budget',
                                       'paused_access', 'failed', 'stopped')),
    token_budget      bigint CHECK (token_budget IS NULL OR token_budget > 0),
    tokens_used       bigint NOT NULL DEFAULT 0 CHECK (tokens_used >= 0),
    profile_digest    text NOT NULL,
    lease_owner       text,
    lease_expires_at  timestamptz,
    created_at        timestamptz NOT NULL DEFAULT clock_timestamp(),
    updated_at        timestamptz NOT NULL DEFAULT clock_timestamp(),
    CHECK ((lease_owner IS NULL) = (lease_expires_at IS NULL))
);

CREATE INDEX threads_machine ON threads (machine_id, updated_at DESC);
CREATE INDEX threads_running ON threads (lease_expires_at) WHERE state = 'running';

CREATE TABLE thread_events (
    thread_id   uuid NOT NULL REFERENCES threads(id) ON DELETE RESTRICT,
    seq         bigint NOT NULL CHECK (seq >= 1),
    at          timestamptz NOT NULL DEFAULT clock_timestamp(),
    actor_kind  text NOT NULL CHECK (actor_kind IN ('user', 'agent', 'system')),
    actor_user  uuid,
    kind        text NOT NULL,
    payload     jsonb NOT NULL DEFAULT '{}',
    PRIMARY KEY (thread_id, seq),
    CHECK ((actor_kind = 'user') = (actor_user IS NOT NULL))
);

-- Dense from 1: each event is exactly one after the thread's last.
CREATE FUNCTION thread_events_dense() RETURNS trigger
LANGUAGE plpgsql AS $$
DECLARE
    last bigint;
BEGIN
    SELECT max(seq) INTO last FROM thread_events WHERE thread_id = NEW.thread_id;
    IF NEW.seq <> coalesce(last, 0) + 1 THEN
        RAISE EXCEPTION 'thread_events must be dense: got % after %', NEW.seq, coalesce(last, 0);
    END IF;
    RETURN NEW;
END
$$;

CREATE TRIGGER thread_events_dense BEFORE INSERT ON thread_events
    FOR EACH ROW EXECUTE FUNCTION thread_events_dense();

CREATE TABLE thread_memory_log (
    thread_id  uuid NOT NULL REFERENCES threads(id) ON DELETE RESTRICT,
    seq        bigint NOT NULL CHECK (seq >= 0),
    kind       text NOT NULL CHECK (kind IN ('user', 'talk', 'tool')),
    text       text NOT NULL,
    at         bigint NOT NULL,
    PRIMARY KEY (thread_id, seq)
);

CREATE FUNCTION thread_memory_log_dense() RETURNS trigger
LANGUAGE plpgsql AS $$
DECLARE
    last bigint;
BEGIN
    SELECT max(seq) INTO last FROM thread_memory_log WHERE thread_id = NEW.thread_id;
    IF NEW.seq <> coalesce(last, -1) + 1 THEN
        RAISE EXCEPTION 'thread_memory_log must be dense: got % after %', NEW.seq, coalesce(last, -1);
    END IF;
    RETURN NEW;
END
$$;

CREATE TRIGGER thread_memory_log_dense BEFORE INSERT ON thread_memory_log
    FOR EACH ROW EXECUTE FUNCTION thread_memory_log_dense();

CREATE TABLE thread_memory_nodes (
    thread_id  uuid NOT NULL REFERENCES threads(id) ON DELETE RESTRICT,
    level      integer NOT NULL CHECK (level BETWEEN 0 AND 62),
    idx        bigint NOT NULL CHECK (idx >= 0),
    text       text NOT NULL,
    oldest_at  bigint NOT NULL,
    source     text NOT NULL CHECK (source IN ('verbatim', 'compressor', 'fallback')),
    PRIMARY KEY (thread_id, level, idx)
);

-- The view as it was, so a reload never re-folds it (T-D3).
CREATE TABLE thread_memory_view (
    thread_id   uuid PRIMARY KEY REFERENCES threads(id) ON DELETE RESTRICT,
    parts       jsonb NOT NULL,
    target      integer,
    updated_at  timestamptz NOT NULL DEFAULT clock_timestamp()
);

-- The ledger: one row per model call, written before the call (outcome
-- NULL) and finished once. A call that never finished (the control plane
-- stopped) is marked 'abandoned' on the next start.
CREATE TABLE model_calls (
    id                  bigserial PRIMARY KEY,
    started_at          timestamptz NOT NULL DEFAULT clock_timestamp(),
    finished_at         timestamptz,
    thread_id           uuid NOT NULL REFERENCES threads(id) ON DELETE RESTRICT,
    team_id             uuid NOT NULL,
    machine_id          uuid NOT NULL,
    user_id             uuid NOT NULL,
    purpose             text NOT NULL CHECK (purpose IN ('turn', 'compress')),
    model               text NOT NULL,
    owner               text NOT NULL,
    outcome             text CHECK (outcome IN ('ok', 'error', 'cancelled', 'abandoned')),
    input_tokens        bigint,
    output_tokens       bigint,
    cache_read_tokens   bigint,
    cache_write_tokens  bigint,
    cost_micros         bigint,
    error               text,
    CHECK ((outcome IS NULL) = (finished_at IS NULL))
);

CREATE INDEX model_calls_thread ON model_calls (thread_id, id);
CREATE INDEX model_calls_unfinished ON model_calls (owner) WHERE outcome IS NULL;

-- Append-only: thread_events, the memory log and its nodes never change;
-- a ledger row changes once, from unfinished to finished.
CREATE FUNCTION threads_append_only() RETURNS trigger
LANGUAGE plpgsql AS $$
BEGIN
    RAISE EXCEPTION '% is append-only', TG_TABLE_NAME;
END
$$;

CREATE TRIGGER thread_events_append_only BEFORE UPDATE OR DELETE ON thread_events
    FOR EACH ROW EXECUTE FUNCTION threads_append_only();
CREATE TRIGGER thread_memory_log_append_only BEFORE UPDATE OR DELETE ON thread_memory_log
    FOR EACH ROW EXECUTE FUNCTION threads_append_only();
CREATE TRIGGER thread_memory_nodes_append_only BEFORE UPDATE OR DELETE ON thread_memory_nodes
    FOR EACH ROW EXECUTE FUNCTION threads_append_only();
CREATE TRIGGER model_calls_no_delete BEFORE DELETE ON model_calls
    FOR EACH ROW EXECUTE FUNCTION threads_append_only();

CREATE FUNCTION model_calls_finish_once() RETURNS trigger
LANGUAGE plpgsql AS $$
BEGIN
    IF OLD.outcome IS NOT NULL THEN
        RAISE EXCEPTION 'model_calls row % is already finished', OLD.id;
    END IF;
    IF (NEW.id, NEW.started_at, NEW.thread_id, NEW.team_id, NEW.machine_id, NEW.user_id,
        NEW.purpose, NEW.model, NEW.owner)
       IS DISTINCT FROM
       (OLD.id, OLD.started_at, OLD.thread_id, OLD.team_id, OLD.machine_id, OLD.user_id,
        OLD.purpose, OLD.model, OLD.owner) THEN
        RAISE EXCEPTION 'model_calls row % may only be finished', OLD.id;
    END IF;
    RETURN NEW;
END
$$;

CREATE TRIGGER model_calls_finish_once BEFORE UPDATE ON model_calls
    FOR EACH ROW EXECUTE FUNCTION model_calls_finish_once();

CREATE TRIGGER thread_tables_no_truncate BEFORE TRUNCATE ON thread_events
    FOR EACH STATEMENT EXECUTE FUNCTION threads_append_only();
CREATE TRIGGER thread_memory_log_no_truncate BEFORE TRUNCATE ON thread_memory_log
    FOR EACH STATEMENT EXECUTE FUNCTION threads_append_only();
CREATE TRIGGER thread_memory_nodes_no_truncate BEFORE TRUNCATE ON thread_memory_nodes
    FOR EACH STATEMENT EXECUTE FUNCTION threads_append_only();
CREATE TRIGGER model_calls_no_truncate BEFORE TRUNCATE ON model_calls
    FOR EACH STATEMENT EXECUTE FUNCTION threads_append_only();

-- Threads piece 3: tools in the machine, approvals, papercuts
-- (docs/plans/slice-threads.md T-D2, T-D4, T-D12).

-- Work inside the machine runs without asking by default (T-D4, revised).
ALTER TABLE threads ALTER COLUMN mode SET DEFAULT 'auto';
-- Where tools run, and the command that says the work is done (optional).
ALTER TABLE threads ADD COLUMN workdir text NOT NULL DEFAULT '/root'
    CHECK (workdir LIKE '/%' AND length(workdir) <= 1024);
ALTER TABLE threads ADD COLUMN verify text
    CHECK (verify IS NULL OR length(verify) BETWEEN 1 AND 4096);

-- One row per tool call the model asked for. Calls of one model reply share
-- run_seq (the seq of the run's turn.started) and keep their order in
-- position. The state only moves forward (trigger below).
CREATE TABLE thread_tool_calls (
    thread_id    uuid NOT NULL REFERENCES threads(id) ON DELETE RESTRICT,
    call_id      text NOT NULL CHECK (length(call_id) BETWEEN 1 AND 200),
    run_seq      bigint NOT NULL,
    reply_seq    bigint NOT NULL,
    position     integer NOT NULL CHECK (position >= 0),
    tool         text NOT NULL,
    arguments    jsonb NOT NULL,
    class        text NOT NULL CHECK (class IN ('inside', 'outside')),
    state        text NOT NULL DEFAULT 'proposed'
                 CHECK (state IN ('proposed', 'pending_approval', 'approved', 'denied', 'running',
                                  'done', 'failed', 'uncertain', 'cancelled')),
    decided_by   uuid REFERENCES users(id) ON DELETE RESTRICT,
    decided_at   timestamptz,
    created_at   timestamptz NOT NULL DEFAULT clock_timestamp(),
    started_at   timestamptz,
    finished_at  timestamptz,
    PRIMARY KEY (thread_id, call_id)
);

CREATE INDEX thread_tool_calls_open ON thread_tool_calls (thread_id, reply_seq, position)
    WHERE state IN ('proposed', 'pending_approval', 'approved', 'running');

CREATE FUNCTION thread_tool_calls_forward() RETURNS trigger
LANGUAGE plpgsql AS $$
BEGIN
    IF (NEW.thread_id, NEW.call_id, NEW.run_seq, NEW.reply_seq, NEW.position, NEW.tool,
        NEW.arguments, NEW.class, NEW.created_at)
       IS DISTINCT FROM
       (OLD.thread_id, OLD.call_id, OLD.run_seq, OLD.reply_seq, OLD.position, OLD.tool,
        OLD.arguments, OLD.class, OLD.created_at) THEN
        RAISE EXCEPTION 'a tool call only changes its state';
    END IF;
    IF NEW.state = OLD.state THEN
        RETURN NEW;
    END IF;
    IF NOT (
        (OLD.state = 'proposed' AND NEW.state IN ('pending_approval', 'running', 'failed', 'cancelled'))
        OR (OLD.state = 'pending_approval' AND NEW.state IN ('approved', 'denied', 'cancelled'))
        OR (OLD.state = 'approved' AND NEW.state IN ('running', 'cancelled'))
        OR (OLD.state = 'running' AND NEW.state IN ('done', 'failed', 'uncertain', 'cancelled'))
    ) THEN
        RAISE EXCEPTION 'tool call % cannot go from % to %', OLD.call_id, OLD.state, NEW.state;
    END IF;
    RETURN NEW;
END
$$;

CREATE TRIGGER thread_tool_calls_forward BEFORE UPDATE ON thread_tool_calls
    FOR EACH ROW EXECUTE FUNCTION thread_tool_calls_forward();
CREATE TRIGGER thread_tool_calls_no_delete BEFORE DELETE ON thread_tool_calls
    FOR EACH ROW EXECUTE FUNCTION threads_append_only();

-- Papercuts (T-D12): friction, deduplicated per team by kind and a
-- normalized summary; every sighting is an append-only occurrence.
CREATE TABLE papercuts (
    id               bigserial PRIMARY KEY,
    team_id          uuid NOT NULL REFERENCES teams(id) ON DELETE RESTRICT,
    kind             text NOT NULL CHECK (length(kind) BETWEEN 1 AND 64),
    category         text NOT NULL
                     CHECK (category IN ('tool', 'environment', 'docs', 'access', 'model', 'other')),
    summary          text NOT NULL CHECK (length(summary) BETWEEN 1 AND 500),
    fingerprint      text NOT NULL,
    occurrences      bigint NOT NULL DEFAULT 1 CHECK (occurrences >= 1),
    reopened         integer NOT NULL DEFAULT 0,
    first_seen       timestamptz NOT NULL DEFAULT clock_timestamp(),
    last_seen        timestamptz NOT NULL DEFAULT clock_timestamp(),
    resolved_at      timestamptz,
    resolved_by      uuid REFERENCES users(id) ON DELETE RESTRICT,
    resolution_note  text,
    UNIQUE (team_id, kind, fingerprint),
    CHECK ((resolved_at IS NULL) = (resolved_by IS NULL)),
    CHECK ((resolved_at IS NULL) = (resolution_note IS NULL))
);

CREATE TABLE papercut_occurrences (
    id           bigserial PRIMARY KEY,
    papercut_id  bigint NOT NULL REFERENCES papercuts(id) ON DELETE RESTRICT,
    at           timestamptz NOT NULL DEFAULT clock_timestamp(),
    thread_id    uuid,
    machine_id   uuid,
    seq          bigint,
    by_agent     boolean NOT NULL,
    detail       text NOT NULL DEFAULT '' CHECK (length(detail) <= 2000)
);

CREATE INDEX papercut_occurrences_papercut ON papercut_occurrences (papercut_id, id DESC);

CREATE TRIGGER papercut_occurrences_append_only BEFORE UPDATE OR DELETE ON papercut_occurrences
    FOR EACH ROW EXECUTE FUNCTION threads_append_only();
CREATE TRIGGER papercut_occurrences_no_truncate BEFORE TRUNCATE ON papercut_occurrences
    FOR EACH STATEMENT EXECUTE FUNCTION threads_append_only();

-- Threads piece 4: one order for every thread event on a machine
-- (docs/plans/slice-threads.md T-D5). AHP numbers everything a client sees
-- from one host with a single rising serverSeq; a machine is the host, so its
-- events get a dense number assigned in commit order. The counter row is
-- updated in the same transaction as the event and stays locked until commit,
-- so a later number is never visible before an earlier one.

CREATE TABLE machine_event_counters (
    machine_id  uuid PRIMARY KEY,
    seq         bigint NOT NULL CHECK (seq >= 1)
);

CREATE FUNCTION machine_event_counters_step() RETURNS trigger
LANGUAGE plpgsql AS $$
BEGIN
    IF TG_OP = 'UPDATE' AND (NEW.machine_id <> OLD.machine_id OR NEW.seq <> OLD.seq + 1) THEN
        RAISE EXCEPTION 'a machine event counter only steps by one';
    END IF;
    IF TG_OP = 'INSERT' AND NEW.seq <> 1 THEN
        RAISE EXCEPTION 'a machine event counter starts at 1';
    END IF;
    RETURN NEW;
END
$$;

ALTER TABLE thread_events ADD COLUMN machine_id uuid;
ALTER TABLE thread_events ADD COLUMN machine_seq bigint;

-- Events written before this migration, numbered per machine in the order
-- they were written.
ALTER TABLE thread_events DISABLE TRIGGER thread_events_append_only;
UPDATE thread_events e
   SET machine_id = n.machine_id, machine_seq = n.rn
  FROM (SELECT e2.thread_id, e2.seq, t.machine_id,
               row_number() OVER (PARTITION BY t.machine_id ORDER BY e2.at, e2.thread_id, e2.seq) AS rn
          FROM thread_events e2 JOIN threads t ON t.id = e2.thread_id) n
 WHERE e.thread_id = n.thread_id AND e.seq = n.seq;
ALTER TABLE thread_events ENABLE TRIGGER thread_events_append_only;

-- The counters continue from there (their step rule is added after).
INSERT INTO machine_event_counters (machine_id, seq)
SELECT machine_id, max(machine_seq) FROM thread_events GROUP BY machine_id;

CREATE TRIGGER machine_event_counters_step BEFORE INSERT OR UPDATE ON machine_event_counters
    FOR EACH ROW EXECUTE FUNCTION machine_event_counters_step();
CREATE TRIGGER machine_event_counters_no_delete BEFORE DELETE ON machine_event_counters
    FOR EACH ROW EXECUTE FUNCTION threads_append_only();
CREATE TRIGGER machine_event_counters_no_truncate BEFORE TRUNCATE ON machine_event_counters
    FOR EACH STATEMENT EXECUTE FUNCTION threads_append_only();

ALTER TABLE thread_events ALTER COLUMN machine_id SET NOT NULL;
ALTER TABLE thread_events ALTER COLUMN machine_seq SET NOT NULL;
ALTER TABLE thread_events ADD CONSTRAINT thread_events_machine_order UNIQUE (machine_id, machine_seq);

-- A new event takes its machine's next number: the counter must have been
-- stepped to exactly this value in this transaction (the unique constraint
-- refuses a number taken twice), and the machine is the thread's own.
CREATE FUNCTION thread_events_machine_seq() RETURNS trigger
LANGUAGE plpgsql AS $$
DECLARE
    owner uuid;
    current bigint;
BEGIN
    SELECT machine_id INTO owner FROM threads WHERE id = NEW.thread_id;
    IF NEW.machine_id IS DISTINCT FROM owner THEN
        RAISE EXCEPTION 'thread event for machine % belongs to machine %', NEW.machine_id, owner;
    END IF;
    SELECT seq INTO current FROM machine_event_counters WHERE machine_id = owner;
    IF NEW.machine_seq IS DISTINCT FROM current THEN
        RAISE EXCEPTION 'machine_seq % is not the machine counter %', NEW.machine_seq, current;
    END IF;
    RETURN NEW;
END
$$;

CREATE TRIGGER thread_events_machine_seq BEFORE INSERT ON thread_events
    FOR EACH ROW EXECUTE FUNCTION thread_events_machine_seq();

-- Threads piece 5: a task graph per machine (docs/plans/slice-threads.md
-- T-D11). Tasks outlive the threads that made them; readiness is computed
-- when read, from the links, and never stored. Links are fixed when a task
-- is created (it can only be blocked by, or be a child of, tasks that already
-- exist), so the graph has no cycles.

CREATE TABLE machine_tasks (
    id                 bigserial PRIMARY KEY,
    machine_id         uuid NOT NULL,
    team_id            uuid NOT NULL REFERENCES teams(id) ON DELETE RESTRICT,
    title              text NOT NULL CHECK (length(title) BETWEEN 1 AND 200),
    detail             text NOT NULL DEFAULT '' CHECK (length(detail) <= 4000),
    parent_id          bigint REFERENCES machine_tasks(id) ON DELETE RESTRICT,
    status             text NOT NULL DEFAULT 'open' CHECK (status IN ('open', 'done', 'dropped')),
    -- The thread working on it; a person may release it.
    claimed_by         uuid REFERENCES threads(id) ON DELETE RESTRICT,
    claimed_at         timestamptz,
    note               text CHECK (note IS NULL OR length(note) BETWEEN 1 AND 2000),
    created_by_thread  uuid REFERENCES threads(id) ON DELETE RESTRICT,
    closed_by_thread   uuid REFERENCES threads(id) ON DELETE RESTRICT,
    created_at         timestamptz NOT NULL DEFAULT clock_timestamp(),
    closed_at          timestamptz,
    CHECK ((claimed_by IS NULL) = (claimed_at IS NULL)),
    CHECK ((status = 'open') = (closed_at IS NULL)),
    CHECK (status = 'open' OR note IS NOT NULL)
);

CREATE INDEX machine_tasks_open ON machine_tasks (machine_id, id) WHERE status = 'open';

CREATE TABLE task_links (
    task_id     bigint NOT NULL REFERENCES machine_tasks(id) ON DELETE RESTRICT,
    blocked_by  bigint NOT NULL REFERENCES machine_tasks(id) ON DELETE RESTRICT,
    PRIMARY KEY (task_id, blocked_by),
    -- Blockers are older than what they block: no cycles.
    CHECK (blocked_by < task_id)
);

CREATE TABLE task_events (
    id          bigserial PRIMARY KEY,
    task_id     bigint NOT NULL REFERENCES machine_tasks(id) ON DELETE RESTRICT,
    at          timestamptz NOT NULL DEFAULT clock_timestamp(),
    kind        text NOT NULL CHECK (kind IN ('created', 'claimed', 'released', 'closed')),
    thread_id   uuid,
    actor_user  uuid,
    detail      jsonb NOT NULL DEFAULT '{}'
);

CREATE INDEX task_events_task ON task_events (task_id, id);

-- A task's identity and links never change; once closed it stays closed.
CREATE FUNCTION machine_tasks_rules() RETURNS trigger
LANGUAGE plpgsql AS $$
BEGIN
    IF (NEW.id, NEW.machine_id, NEW.team_id, NEW.title, NEW.detail, NEW.parent_id,
        NEW.created_by_thread, NEW.created_at)
       IS DISTINCT FROM
       (OLD.id, OLD.machine_id, OLD.team_id, OLD.title, OLD.detail, OLD.parent_id,
        OLD.created_by_thread, OLD.created_at) THEN
        RAISE EXCEPTION 'a task only changes its claim and status';
    END IF;
    IF OLD.status <> 'open' THEN
        RAISE EXCEPTION 'task % is closed', OLD.id;
    END IF;
    RETURN NEW;
END
$$;

CREATE TRIGGER machine_tasks_rules BEFORE UPDATE ON machine_tasks
    FOR EACH ROW EXECUTE FUNCTION machine_tasks_rules();
CREATE TRIGGER machine_tasks_no_delete BEFORE DELETE ON machine_tasks
    FOR EACH ROW EXECUTE FUNCTION threads_append_only();
CREATE TRIGGER task_links_append_only BEFORE UPDATE OR DELETE ON task_links
    FOR EACH ROW EXECUTE FUNCTION threads_append_only();
CREATE TRIGGER task_events_append_only BEFORE UPDATE OR DELETE ON task_events
    FOR EACH ROW EXECUTE FUNCTION threads_append_only();
CREATE TRIGGER task_tables_no_truncate BEFORE TRUNCATE ON machine_tasks
    FOR EACH STATEMENT EXECUTE FUNCTION threads_append_only();
CREATE TRIGGER task_links_no_truncate BEFORE TRUNCATE ON task_links
    FOR EACH STATEMENT EXECUTE FUNCTION threads_append_only();
CREATE TRIGGER task_events_no_truncate BEFORE TRUNCATE ON task_events
    FOR EACH STATEMENT EXECUTE FUNCTION threads_append_only();

-- Links stay inside one machine's graph.
CREATE FUNCTION task_links_same_machine() RETURNS trigger
LANGUAGE plpgsql AS $$
BEGIN
    IF (SELECT machine_id FROM machine_tasks WHERE id = NEW.task_id)
       IS DISTINCT FROM (SELECT machine_id FROM machine_tasks WHERE id = NEW.blocked_by) THEN
        RAISE EXCEPTION 'task % and its blocker % are on different machines', NEW.task_id, NEW.blocked_by;
    END IF;
    RETURN NEW;
END
$$;

CREATE TRIGGER task_links_same_machine BEFORE INSERT ON task_links
    FOR EACH ROW EXECUTE FUNCTION task_links_same_machine();

-- A parent is a task of the same machine, made before its child.
CREATE FUNCTION machine_tasks_parent() RETURNS trigger
LANGUAGE plpgsql AS $$
BEGIN
    IF NEW.parent_id IS NOT NULL AND (
        NEW.parent_id >= NEW.id
        OR (SELECT machine_id FROM machine_tasks WHERE id = NEW.parent_id) IS DISTINCT FROM NEW.machine_id
    ) THEN
        RAISE EXCEPTION 'task % cannot have % as its parent', NEW.id, NEW.parent_id;
    END IF;
    RETURN NEW;
END
$$;

CREATE TRIGGER machine_tasks_parent BEFORE INSERT ON machine_tasks
    FOR EACH ROW EXECUTE FUNCTION machine_tasks_parent();

-- Threads piece 7: the git worktrees subagents work in
-- (docs/plans/slice-threads.md T-D7, T-D14). One row per worktree Hearth
-- made; removing it records who and whether uncommitted changes were
-- discarded. The branch and its commits stay in the repository.

CREATE TABLE machine_worktrees (
    id           bigserial PRIMARY KEY,
    machine_id   uuid NOT NULL,
    team_id      uuid NOT NULL REFERENCES teams(id) ON DELETE RESTRICT,
    thread_id    uuid NOT NULL REFERENCES threads(id) ON DELETE RESTRICT,
    -- The repository's top level, the worktree's directory, its branch, and
    -- the commit it started from (the parent's HEAD at the time).
    repo         text NOT NULL CHECK (repo LIKE '/%'),
    path         text NOT NULL CHECK (path LIKE '/%'),
    branch       text NOT NULL CHECK (branch LIKE 'hearth/agent-%'),
    base         text NOT NULL CHECK (base ~ '^[0-9a-f]{7,64}$'),
    created_at   timestamptz NOT NULL DEFAULT clock_timestamp(),
    removed_at   timestamptz,
    removed_by   uuid REFERENCES users(id) ON DELETE RESTRICT,
    -- Uncommitted changes were discarded on removal.
    forced       boolean,
    UNIQUE (thread_id),
    CHECK ((removed_at IS NULL) = (removed_by IS NULL)),
    CHECK ((removed_at IS NULL) = (forced IS NULL))
);

CREATE INDEX machine_worktrees_machine ON machine_worktrees (machine_id, id) WHERE removed_at IS NULL;

-- Only the removal is ever written, and only once.
CREATE FUNCTION machine_worktrees_rules() RETURNS trigger
LANGUAGE plpgsql AS $$
BEGIN
    IF (NEW.id, NEW.machine_id, NEW.team_id, NEW.thread_id, NEW.repo, NEW.path, NEW.branch, NEW.base,
        NEW.created_at)
       IS DISTINCT FROM
       (OLD.id, OLD.machine_id, OLD.team_id, OLD.thread_id, OLD.repo, OLD.path, OLD.branch, OLD.base,
        OLD.created_at) THEN
        RAISE EXCEPTION 'a worktree record only gains its removal';
    END IF;
    IF OLD.removed_at IS NOT NULL THEN
        RAISE EXCEPTION 'worktree % was already removed', OLD.id;
    END IF;
    RETURN NEW;
END
$$;

CREATE TRIGGER machine_worktrees_rules BEFORE UPDATE ON machine_worktrees
    FOR EACH ROW EXECUTE FUNCTION machine_worktrees_rules();
CREATE TRIGGER machine_worktrees_no_delete BEFORE DELETE ON machine_worktrees
    FOR EACH ROW EXECUTE FUNCTION threads_append_only();
CREATE TRIGGER machine_worktrees_no_truncate BEFORE TRUNCATE ON machine_worktrees
    FOR EACH STATEMENT EXECUTE FUNCTION threads_append_only();

-- Routines: scheduled prompts (docs/plans/slice-threads.md T-D16). A
-- routine is a stored spawn payload (T-D13) and a schedule; each firing
-- starts a fresh thread as the person the routine runs as. Firings are kept;
-- a removed routine is kept too, so its threads still say where they came
-- from.

CREATE TABLE routines (
    id             uuid PRIMARY KEY,
    team_id        uuid NOT NULL REFERENCES teams(id) ON DELETE RESTRICT,
    machine_id     uuid NOT NULL,
    name           text NOT NULL CHECK (length(name) BETWEEN 1 AND 100),
    -- Five-field cron or a shorthand, in an IANA time zone.
    schedule       text NOT NULL CHECK (length(schedule) BETWEEN 1 AND 200),
    time_zone      text NOT NULL CHECK (length(time_zone) BETWEEN 1 AND 200),
    -- What each firing starts a thread with.
    message        text NOT NULL CHECK (length(message) >= 1),
    model          text,
    mode           text NOT NULL CHECK (mode IN ('ask', 'auto')),
    workdir        text NOT NULL CHECK (workdir LIKE '/%'),
    verify         text,
    token_budget   bigint NOT NULL CHECK (token_budget > 0),
    -- Firings run as whoever last created, changed or resumed the routine.
    runs_as        uuid NOT NULL REFERENCES users(id) ON DELETE RESTRICT,
    enabled        boolean NOT NULL DEFAULT true,
    paused_reason  text CHECK (paused_reason IS NULL OR length(paused_reason) <= 500),
    -- When it fires next; none while paused or removed.
    next_due_at    timestamptz,
    created_by     uuid NOT NULL REFERENCES users(id) ON DELETE RESTRICT,
    created_at     timestamptz NOT NULL DEFAULT clock_timestamp(),
    updated_at     timestamptz NOT NULL DEFAULT clock_timestamp(),
    removed_at     timestamptz,
    removed_by     uuid REFERENCES users(id) ON DELETE RESTRICT,
    CHECK ((removed_at IS NULL) = (removed_by IS NULL)),
    CHECK (next_due_at IS NULL OR (enabled AND removed_at IS NULL)),
    CHECK (paused_reason IS NULL OR NOT enabled)
);

CREATE UNIQUE INDEX routines_name ON routines (machine_id, lower(name)) WHERE removed_at IS NULL;
CREATE INDEX routines_due ON routines (next_due_at) WHERE next_due_at IS NOT NULL;

CREATE TABLE routine_firings (
    id          bigserial PRIMARY KEY,
    routine_id  uuid NOT NULL REFERENCES routines(id) ON DELETE RESTRICT,
    -- The time it was due; for a person's "run now", when they asked.
    due_at      timestamptz NOT NULL,
    -- The person who asked, for "run now"; none for a scheduled firing.
    manual_by   uuid REFERENCES users(id) ON DELETE RESTRICT,
    fired_at    timestamptz NOT NULL DEFAULT clock_timestamp(),
    -- None while the thread is being started.
    outcome     text CHECK (outcome IN ('started', 'skipped_busy', 'skipped_access', 'failed')),
    detail      text CHECK (detail IS NULL OR length(detail) <= 500),
    -- A scheduled time fires at most once.
    UNIQUE (routine_id, due_at)
);

CREATE INDEX routine_firings_routine ON routine_firings (routine_id, id DESC);

-- The thread a firing started. Kept on the thread, so a firing and its
-- thread cannot disagree.
ALTER TABLE threads ADD COLUMN routine_firing_id bigint UNIQUE
    REFERENCES routine_firings(id) ON DELETE RESTRICT;

-- A routine's identity never changes, and a removed routine stays removed.
CREATE FUNCTION routines_rules() RETURNS trigger
LANGUAGE plpgsql AS $$
BEGIN
    IF (NEW.id, NEW.team_id, NEW.machine_id, NEW.created_by, NEW.created_at)
       IS DISTINCT FROM
       (OLD.id, OLD.team_id, OLD.machine_id, OLD.created_by, OLD.created_at) THEN
        RAISE EXCEPTION 'a routine keeps its identity';
    END IF;
    IF OLD.removed_at IS NOT NULL THEN
        RAISE EXCEPTION 'routine % was removed', OLD.id;
    END IF;
    RETURN NEW;
END
$$;

-- A firing's outcome is written once, after the start.
CREATE FUNCTION routine_firings_settle_once() RETURNS trigger
LANGUAGE plpgsql AS $$
BEGIN
    IF (NEW.id, NEW.routine_id, NEW.due_at, NEW.manual_by, NEW.fired_at)
       IS DISTINCT FROM
       (OLD.id, OLD.routine_id, OLD.due_at, OLD.manual_by, OLD.fired_at) THEN
        RAISE EXCEPTION 'a firing only gains its outcome';
    END IF;
    IF OLD.outcome IS NOT NULL OR NEW.outcome IS NULL THEN
        RAISE EXCEPTION 'firing % is settled once', OLD.id;
    END IF;
    RETURN NEW;
END
$$;

CREATE TRIGGER routines_rules BEFORE UPDATE ON routines
    FOR EACH ROW EXECUTE FUNCTION routines_rules();
CREATE TRIGGER routines_no_delete BEFORE DELETE ON routines
    FOR EACH ROW EXECUTE FUNCTION threads_append_only();
CREATE TRIGGER routines_no_truncate BEFORE TRUNCATE ON routines
    FOR EACH STATEMENT EXECUTE FUNCTION threads_append_only();
CREATE TRIGGER routine_firings_settle_once BEFORE UPDATE ON routine_firings
    FOR EACH ROW EXECUTE FUNCTION routine_firings_settle_once();
CREATE TRIGGER routine_firings_no_delete BEFORE DELETE ON routine_firings
    FOR EACH ROW EXECUTE FUNCTION threads_append_only();
CREATE TRIGGER routine_firings_no_truncate BEFORE TRUNCATE ON routine_firings
    FOR EACH STATEMENT EXECUTE FUNCTION threads_append_only();

-- Teammates: named agents with a home machine, a brief and an inbox
-- (docs/plans/teammates.md). A teammate holds no authority of its own:
-- every thread it runs acts as a person (TM-D1). Nothing here is deleted; a
-- removed teammate is kept so its threads still say whose work they were.

CREATE TABLE teammates (
    id            uuid PRIMARY KEY,
    team_id       uuid NOT NULL REFERENCES teams(id) ON DELETE RESTRICT,
    handle        text NOT NULL CHECK (handle ~ '^[a-z][a-z0-9-]{0,30}$'),
    name          text NOT NULL CHECK (length(name) BETWEEN 1 AND 100),
    -- Its home: one teammate per machine (TM-D2).
    machine_id    uuid NOT NULL,
    brief         text NOT NULL CHECK (length(brief) BETWEEN 1 AND 4000),
    -- The rest of its definition (T-D13): what each of its threads starts with.
    model         text,
    mode          text NOT NULL CHECK (mode IN ('ask', 'auto')),
    workdir       text NOT NULL CHECK (workdir LIKE '/%'),
    verify        text,
    token_budget  bigint NOT NULL CHECK (token_budget > 0),
    created_by    uuid NOT NULL REFERENCES users(id) ON DELETE RESTRICT,
    created_at    timestamptz NOT NULL DEFAULT clock_timestamp(),
    updated_at    timestamptz NOT NULL DEFAULT clock_timestamp(),
    removed_at    timestamptz,
    removed_by    uuid REFERENCES users(id) ON DELETE RESTRICT,
    CHECK ((removed_at IS NULL) = (removed_by IS NULL))
);

CREATE UNIQUE INDEX teammates_handle ON teammates (team_id, handle) WHERE removed_at IS NULL;
CREATE UNIQUE INDEX teammates_home ON teammates (machine_id) WHERE removed_at IS NULL;

-- Work people hand a teammate, taken one at a time (TM-D5).
CREATE TABLE teammate_asks (
    id           bigserial PRIMARY KEY,
    teammate_id  uuid NOT NULL REFERENCES teammates(id) ON DELETE RESTRICT,
    asked_by     uuid NOT NULL REFERENCES users(id) ON DELETE RESTRICT,
    message      text NOT NULL CHECK (length(message) >= 1),
    title        text CHECK (title IS NULL OR length(title) BETWEEN 1 AND 200),
    state        text NOT NULL DEFAULT 'queued'
                 CHECK (state IN ('queued', 'starting', 'started', 'cancelled', 'failed')),
    -- Why it failed, or who cancelled it.
    detail       text CHECK (detail IS NULL OR length(detail) <= 500),
    created_at   timestamptz NOT NULL DEFAULT clock_timestamp(),
    -- When it last moved to `starting`, then `started`.
    started_at   timestamptz
);

CREATE INDEX teammate_asks_queue ON teammate_asks (teammate_id, id) WHERE state IN ('queued', 'starting');

ALTER TABLE threads ADD COLUMN teammate_id uuid REFERENCES teammates(id) ON DELETE RESTRICT;
ALTER TABLE threads ADD COLUMN teammate_ask_id bigint UNIQUE REFERENCES teammate_asks(id) ON DELETE RESTRICT;
-- The teammate's brief and memory as the thread started (TM-D3, TM-D4):
-- part of its system prompt and of its profile digest.
ALTER TABLE threads ADD COLUMN preamble text;
ALTER TABLE threads ADD CONSTRAINT threads_ask_is_teammate_work
    CHECK (teammate_ask_id IS NULL OR teammate_id IS NOT NULL);

CREATE INDEX threads_teammate ON threads (teammate_id, created_at DESC) WHERE teammate_id IS NOT NULL;

ALTER TABLE routines ADD COLUMN teammate_id uuid REFERENCES teammates(id) ON DELETE RESTRICT;

-- A teammate keeps its identity and home; once removed it stays removed.
CREATE FUNCTION teammates_rules() RETURNS trigger
LANGUAGE plpgsql AS $$
BEGIN
    IF (NEW.id, NEW.team_id, NEW.handle, NEW.machine_id, NEW.created_by, NEW.created_at)
       IS DISTINCT FROM
       (OLD.id, OLD.team_id, OLD.handle, OLD.machine_id, OLD.created_by, OLD.created_at) THEN
        RAISE EXCEPTION 'a teammate keeps its handle and home';
    END IF;
    IF OLD.removed_at IS NOT NULL THEN
        RAISE EXCEPTION 'teammate % was removed', OLD.id;
    END IF;
    RETURN NEW;
END
$$;

-- An ask changes only its state (forward, or a cut-off start back to the
-- queue), its detail and when it started.
CREATE FUNCTION teammate_asks_forward() RETURNS trigger
LANGUAGE plpgsql AS $$
BEGIN
    IF (NEW.id, NEW.teammate_id, NEW.asked_by, NEW.message, NEW.title, NEW.created_at)
       IS DISTINCT FROM
       (OLD.id, OLD.teammate_id, OLD.asked_by, OLD.message, OLD.title, OLD.created_at) THEN
        RAISE EXCEPTION 'an ask only changes its state';
    END IF;
    IF NOT ((OLD.state, NEW.state) IN (('queued', 'starting'), ('starting', 'started'),
                                        ('starting', 'queued'), ('queued', 'cancelled'),
                                        ('queued', 'failed'), ('starting', 'failed'))) THEN
        RAISE EXCEPTION 'ask % cannot go from % to %', OLD.id, OLD.state, NEW.state;
    END IF;
    RETURN NEW;
END
$$;

CREATE TRIGGER teammates_rules BEFORE UPDATE ON teammates
    FOR EACH ROW EXECUTE FUNCTION teammates_rules();
CREATE TRIGGER teammates_no_delete BEFORE DELETE ON teammates
    FOR EACH ROW EXECUTE FUNCTION threads_append_only();
CREATE TRIGGER teammates_no_truncate BEFORE TRUNCATE ON teammates
    FOR EACH STATEMENT EXECUTE FUNCTION threads_append_only();
CREATE TRIGGER teammate_asks_forward BEFORE UPDATE ON teammate_asks
    FOR EACH ROW EXECUTE FUNCTION teammate_asks_forward();
CREATE TRIGGER teammate_asks_no_delete BEFORE DELETE ON teammate_asks
    FOR EACH ROW EXECUTE FUNCTION threads_append_only();
CREATE TRIGGER teammate_asks_no_truncate BEFORE TRUNCATE ON teammate_asks
    FOR EACH STATEMENT EXECUTE FUNCTION threads_append_only();

-- Teammates phase 2 (docs/plans/teammates.md TM-D8..TM-D10): where an ask
-- came from, and notifications for people.

-- The thread an ask came from (a mention, or an agent's ask_teammate), and
-- how it was made.
ALTER TABLE teammate_asks ADD COLUMN source_thread uuid REFERENCES threads(id) ON DELETE RESTRICT;
ALTER TABLE teammate_asks ADD COLUMN via text NOT NULL DEFAULT 'person'
    CHECK (via IN ('person', 'mention', 'agent'));
ALTER TABLE teammate_asks ADD CONSTRAINT teammate_asks_source
    CHECK ((via = 'person') = (source_thread IS NULL));

-- An ask still changes only its state; where it came from is fixed too.
CREATE OR REPLACE FUNCTION teammate_asks_forward() RETURNS trigger
LANGUAGE plpgsql AS $$
BEGIN
    IF (NEW.id, NEW.teammate_id, NEW.asked_by, NEW.message, NEW.title, NEW.created_at,
        NEW.source_thread, NEW.via)
       IS DISTINCT FROM
       (OLD.id, OLD.teammate_id, OLD.asked_by, OLD.message, OLD.title, OLD.created_at,
        OLD.source_thread, OLD.via) THEN
        RAISE EXCEPTION 'an ask only changes its state';
    END IF;
    IF NOT ((OLD.state, NEW.state) IN (('queued', 'starting'), ('starting', 'started'),
                                        ('starting', 'queued'), ('queued', 'cancelled'),
                                        ('queued', 'failed'), ('starting', 'failed'))) THEN
        RAISE EXCEPTION 'ask % cannot go from % to %', OLD.id, OLD.state, NEW.state;
    END IF;
    RETURN NEW;
END
$$;

-- What needs or concerns a person (TM-D10). Written with the event it
-- describes; one unread per person, thread and kind.
CREATE TABLE notifications (
    id           bigserial PRIMARY KEY,
    user_id      uuid NOT NULL REFERENCES users(id) ON DELETE RESTRICT,
    team_id      uuid REFERENCES teams(id) ON DELETE RESTRICT,
    kind         text NOT NULL CHECK (kind IN ('approval', 'budget', 'failed', 'access', 'done',
                                               'ask_failed', 'routine_paused')),
    title        text NOT NULL CHECK (length(title) BETWEEN 1 AND 300),
    body         text NOT NULL DEFAULT '' CHECK (length(body) <= 600),
    thread_id    uuid REFERENCES threads(id) ON DELETE RESTRICT,
    teammate_id  uuid REFERENCES teammates(id) ON DELETE RESTRICT,
    routine_id   uuid REFERENCES routines(id) ON DELETE RESTRICT,
    created_at   timestamptz NOT NULL DEFAULT clock_timestamp(),
    read_at      timestamptz
);

CREATE INDEX notifications_user ON notifications (user_id, id DESC);
CREATE UNIQUE INDEX notifications_one_unread ON notifications (user_id, thread_id, kind)
    WHERE read_at IS NULL AND thread_id IS NOT NULL;

-- A notification only gains its read time, once.
CREATE FUNCTION notifications_read_once() RETURNS trigger
LANGUAGE plpgsql AS $$
BEGIN
    IF OLD.read_at IS NOT NULL THEN
        RAISE EXCEPTION 'notification % was already read', OLD.id;
    END IF;
    IF (NEW.id, NEW.user_id, NEW.team_id, NEW.kind, NEW.thread_id, NEW.teammate_id, NEW.routine_id)
       IS DISTINCT FROM
       (OLD.id, OLD.user_id, OLD.team_id, OLD.kind, OLD.thread_id, OLD.teammate_id, OLD.routine_id) THEN
        RAISE EXCEPTION 'a notification keeps what it is about';
    END IF;
    RETURN NEW;
END
$$;

CREATE TRIGGER notifications_read_once BEFORE UPDATE ON notifications
    FOR EACH ROW EXECUTE FUNCTION notifications_read_once();

-- Pages agents show in a thread (docs/plans/console-c2-chat.md C2-D3): the
-- html_render tool's self-contained documents, served sandboxed and
-- network-free. Kept with the thread; never changed or deleted.

CREATE TABLE thread_renders (
    id          bigserial PRIMARY KEY,
    thread_id   uuid NOT NULL REFERENCES threads(id) ON DELETE RESTRICT,
    title       text NOT NULL CHECK (length(title) BETWEEN 1 AND 200),
    -- The frame height the agent asked for, in CSS pixels.
    height      integer NOT NULL CHECK (height BETWEEN 80 AND 2000),
    html        text NOT NULL CHECK (octet_length(html) BETWEEN 1 AND 524288),
    created_at  timestamptz NOT NULL DEFAULT clock_timestamp()
);

CREATE INDEX thread_renders_thread ON thread_renders (thread_id, id);

CREATE TRIGGER thread_renders_append_only BEFORE UPDATE OR DELETE ON thread_renders
    FOR EACH ROW EXECUTE FUNCTION threads_append_only();
CREATE TRIGGER thread_renders_no_truncate BEFORE TRUNCATE ON thread_renders
    FOR EACH STATEMENT EXECUTE FUNCTION threads_append_only();

-- People's accounts on machines (docs/plans/slice-3-keyless-models.md K-D1 B,
-- piece 1). Every person gets one login and one uid, the same on every
-- machine, assigned on first use and never changed or reused. A machine has an
-- account for each person allowed `machine.ssh`; hearth-host writes them into
-- the disk at every start. Sudo is off until the machine's owner grants it.

CREATE SEQUENCE user_unix_uid AS integer START 2000 MINVALUE 2000 MAXVALUE 59999 NO CYCLE;

ALTER TABLE users
    ADD COLUMN unix_name text UNIQUE CHECK (unix_name ~ '^[a-z_][a-z0-9_-]{0,31}$'),
    ADD COLUMN unix_uid integer UNIQUE CHECK (unix_uid BETWEEN 2000 AND 59999),
    ADD CONSTRAINT users_unix_identity_pair CHECK ((unix_name IS NULL) = (unix_uid IS NULL));

-- A login never changes once assigned: homes and files on every machine
-- belong to it.
CREATE FUNCTION users_unix_identity_fixed() RETURNS trigger LANGUAGE plpgsql AS $$
BEGIN
    IF OLD.unix_name IS NOT NULL
       AND (NEW.unix_name IS DISTINCT FROM OLD.unix_name
            OR NEW.unix_uid IS DISTINCT FROM OLD.unix_uid) THEN
        RAISE EXCEPTION 'a login name and uid never change once assigned';
    END IF;
    RETURN NEW;
END $$;
CREATE TRIGGER users_unix_identity_fixed BEFORE UPDATE ON users
    FOR EACH ROW EXECUTE FUNCTION users_unix_identity_fixed();

CREATE TABLE machine_accounts (
    machine_id       uuid NOT NULL REFERENCES machines(id) ON DELETE CASCADE,
    user_id          uuid NOT NULL REFERENCES users(id) ON DELETE CASCADE,
    sudo             boolean NOT NULL DEFAULT false,
    sudo_changed_at  timestamptz,
    sudo_changed_by  uuid REFERENCES users(id) ON DELETE SET NULL,
    created_at       timestamptz NOT NULL DEFAULT clock_timestamp(),
    -- When a start last wrote this machine's accounts; NULL until the first.
    last_written_at  timestamptz,
    -- When a start locked the account (access lost); cleared when regained.
    locked_at        timestamptz,
    PRIMARY KEY (machine_id, user_id)
);

-- Work directories may name the acting person's home: `~` or `~/path`.
ALTER TABLE teammates DROP CONSTRAINT teammates_workdir_check,
    ADD CONSTRAINT teammates_workdir_check
        CHECK (workdir LIKE '/%' OR workdir = '~' OR workdir LIKE '~/%');
ALTER TABLE routines DROP CONSTRAINT routines_workdir_check,
    ADD CONSTRAINT routines_workdir_check
        CHECK (workdir LIKE '/%' OR workdir = '~' OR workdir LIKE '~/%');
-- The old default, root's home, becomes the acting person's home.
UPDATE teammates SET workdir = '~' WHERE workdir = '/root' AND removed_at IS NULL;
UPDATE routines SET workdir = '~' WHERE workdir = '/root' AND removed_at IS NULL;

-- Classify only threads that exist at cutover. Keep their workspace, starter,
-- journal and memory intact: an operator chooses which files and ownership to
-- migrate, and starts a new thread in an owned directory.
ALTER TABLE threads ADD COLUMN requires_workspace_migration boolean NOT NULL DEFAULT false;

UPDATE threads SET requires_workspace_migration = true
 WHERE workdir = '/root' OR workdir LIKE '/root/%';

-- Stop old control-plane processes before applying this migration. Preserve
-- commands and history, but never execute an inherited pre-owner-policy command.
ALTER TABLE teammates ADD COLUMN requires_verify_review boolean NOT NULL DEFAULT false;
ALTER TABLE threads ADD COLUMN requires_verify_review boolean NOT NULL DEFAULT false;
ALTER TABLE routines ADD COLUMN requires_verify_review boolean NOT NULL DEFAULT false;

UPDATE teammates SET requires_verify_review = true WHERE verify IS NOT NULL AND removed_at IS NULL;
UPDATE threads SET requires_verify_review = true
 WHERE teammate_id IS NOT NULL AND verify IS NOT NULL;
UPDATE routines SET requires_verify_review = true, enabled = false, next_due_at = NULL,
    paused_reason = 'Review and explicitly save the verification command before running this routine.'
 WHERE teammate_id IS NOT NULL AND verify IS NOT NULL AND removed_at IS NULL;

-- A provider is an immutable thread identity, separate from the model route.
ALTER TABLE threads ADD COLUMN provider text NOT NULL DEFAULT 'builtin'
    CHECK (provider IN ('builtin', 'codex', 'claude_agent', 'synthetic'));
-- Existing history predates descriptor pinning. Label it honestly instead of
-- inventing a digest for an artifact or policy that was never recorded.
ALTER TABLE threads ADD COLUMN provider_binding jsonb NOT NULL DEFAULT
    '{"version":0,"provider":"builtin","legacy":true}'::jsonb;
ALTER TABLE threads ADD CONSTRAINT provider_binding_matches_id CHECK (
    coalesce(provider_binding->'snapshot'->'descriptor'->>'id' = provider, false)
    OR (provider = 'builtin' AND provider_binding =
        '{"version":0,"provider":"builtin","legacy":true}'::jsonb));
ALTER TABLE routines ADD COLUMN provider text NOT NULL DEFAULT 'builtin'
    CHECK (provider IN ('builtin', 'codex', 'claude_agent', 'synthetic'));
ALTER TABLE teammates ADD COLUMN provider text NOT NULL DEFAULT 'builtin'
    CHECK (provider IN ('builtin', 'codex', 'claude_agent', 'synthetic'));
CREATE FUNCTION hearth_immutable_provider_binding() RETURNS trigger LANGUAGE plpgsql AS $$
BEGIN
    IF NEW.provider IS DISTINCT FROM OLD.provider
       OR NEW.provider_binding IS DISTINCT FROM OLD.provider_binding
       OR NEW.model IS DISTINCT FROM OLD.model THEN
        RAISE EXCEPTION 'thread provider binding and model route are immutable; create a new thread';
    END IF;
    RETURN NEW;
END;
$$;
CREATE TRIGGER threads_provider_binding_immutable BEFORE UPDATE ON threads
    FOR EACH ROW EXECUTE FUNCTION hearth_immutable_provider_binding();

-- Hearth-derived identity and process epochs. No cleanup attestation exists yet;
-- active/uncertain sessions cannot be replaced or silently revived.
CREATE TABLE provider_runtime_sessions (
    id uuid PRIMARY KEY,
    thread_id uuid NOT NULL REFERENCES threads(id) ON DELETE RESTRICT,
    team_id uuid NOT NULL REFERENCES teams(id) ON DELETE RESTRICT,
    machine_id uuid NOT NULL REFERENCES machines(id) ON DELETE RESTRICT,
    person_id uuid NOT NULL REFERENCES users(id) ON DELETE RESTRICT,
    login text NOT NULL CHECK (login ~ '^[a-z_][a-z0-9_-]{0,31}$'),
    uid integer NOT NULL CHECK (uid BETWEEN 2000 AND 59999),
    workspace text NOT NULL CHECK (workspace LIKE '/%' AND octet_length(workspace)<=1024),
    provider text NOT NULL CHECK (octet_length(provider) BETWEEN 1 AND 64),
    model_route text NOT NULL CHECK (octet_length(model_route) BETWEEN 1 AND 128),
    binding_digest text NOT NULL CHECK (binding_digest ~ '^sha256:[0-9a-f]{64}$'),
    binding_snapshot jsonb NOT NULL,
    run_id uuid NOT NULL UNIQUE,
    run_seq bigint NOT NULL CHECK (run_seq>0),
    epoch bigint NOT NULL CHECK (epoch>0),
    owner text NOT NULL CHECK (octet_length(owner) BETWEEN 1 AND 128),
    state text NOT NULL DEFAULT 'active' CHECK (state IN ('active','cleanup_uncertain')),
    expires_at timestamptz NOT NULL,
    interrupted_reason text CHECK (octet_length(interrupted_reason) BETWEEN 1 AND 2000),
    created_at timestamptz NOT NULL DEFAULT clock_timestamp(),
    updated_at timestamptz NOT NULL DEFAULT clock_timestamp(),
    CHECK ((state='active' AND interrupted_reason IS NULL)
        OR (state='cleanup_uncertain' AND interrupted_reason IS NOT NULL)),
    UNIQUE(thread_id,epoch), UNIQUE(id,thread_id), UNIQUE(id,epoch),
    FOREIGN KEY(thread_id,run_seq) REFERENCES thread_events(thread_id,seq) ON DELETE RESTRICT
);
CREATE UNIQUE INDEX provider_runtime_sessions_unresolved ON provider_runtime_sessions(thread_id)
    WHERE state IN ('active','cleanup_uncertain');

CREATE FUNCTION provider_runtime_session_fixed() RETURNS trigger LANGUAGE plpgsql AS $$
BEGIN
    IF (NEW.id,NEW.thread_id,NEW.team_id,NEW.machine_id,NEW.person_id,NEW.login,NEW.uid,
        NEW.workspace,NEW.provider,NEW.model_route,NEW.binding_digest,NEW.binding_snapshot,
        NEW.run_id,NEW.run_seq,NEW.epoch,NEW.owner,NEW.created_at)
       IS DISTINCT FROM
       (OLD.id,OLD.thread_id,OLD.team_id,OLD.machine_id,OLD.person_id,OLD.login,OLD.uid,
        OLD.workspace,OLD.provider,OLD.model_route,OLD.binding_digest,OLD.binding_snapshot,
        OLD.run_id,OLD.run_seq,OLD.epoch,OLD.owner,OLD.created_at) THEN
        RAISE EXCEPTION 'a provider session keeps its Hearth-derived identity';
    END IF;
    IF OLD.state='cleanup_uncertain' THEN
        RAISE EXCEPTION 'provider cleanup is uncertain and cannot be reset';
    END IF;
    IF (NEW.state='active' AND NEW.interrupted_reason IS NOT NULL)
       OR (NEW.state='cleanup_uncertain' AND NEW.interrupted_reason IS NULL) THEN
        RAISE EXCEPTION 'a provider interruption requires its durable reason';
    END IF;
    RETURN NEW;
END $$;
CREATE TRIGGER provider_runtime_session_fixed BEFORE UPDATE ON provider_runtime_sessions
    FOR EACH ROW EXECUTE FUNCTION provider_runtime_session_fixed();
CREATE TRIGGER provider_runtime_sessions_no_delete BEFORE DELETE ON provider_runtime_sessions
    FOR EACH ROW EXECUTE FUNCTION threads_append_only();
CREATE TRIGGER provider_runtime_sessions_no_truncate BEFORE TRUNCATE ON provider_runtime_sessions
    FOR EACH STATEMENT EXECUTE FUNCTION threads_append_only();

CREATE TABLE provider_runtime_observations (
    session_id uuid NOT NULL,
    thread_id uuid NOT NULL,
    epoch bigint NOT NULL,
    event_id text NOT NULL CHECK (octet_length(event_id) BETWEEN 1 AND 200),
    payload_digest text NOT NULL CHECK (payload_digest ~ '^sha256:[0-9a-f]{64}$'),
    -- The typed API enforces 64KiB serialized input. JSONB's whitespace can grow;
    -- this independent database ceiling stays bounded without rejecting a valid
    -- near-limit payload merely because PostgreSQL pretty-spaced its object.
    payload jsonb NOT NULL CHECK (octet_length(payload::text)<=131072),
    journal_seq bigint NOT NULL,
    created_at timestamptz NOT NULL DEFAULT clock_timestamp(),
    PRIMARY KEY(session_id,event_id),
    UNIQUE(thread_id,journal_seq),
    FOREIGN KEY(session_id,thread_id) REFERENCES provider_runtime_sessions(id,thread_id) ON DELETE RESTRICT,
    FOREIGN KEY(session_id,epoch) REFERENCES provider_runtime_sessions(id,epoch) ON DELETE RESTRICT,
    FOREIGN KEY(thread_id,journal_seq) REFERENCES thread_events(thread_id,seq) ON DELETE RESTRICT
);
CREATE TRIGGER provider_runtime_observations_append_only BEFORE UPDATE OR DELETE ON provider_runtime_observations
    FOR EACH ROW EXECUTE FUNCTION threads_append_only();
CREATE TRIGGER provider_runtime_observations_no_truncate BEFORE TRUNCATE ON provider_runtime_observations
    FOR EACH STATEMENT EXECUTE FUNCTION threads_append_only();

-- A gateway attempt has the same immutable model_calls identity and one
-- append-only finalization. Monetary conservative charges remain separate
-- from provider-measured usage/cost; uncertainty never becomes free usage.
ALTER TABLE model_calls DROP CONSTRAINT model_calls_purpose_check;
ALTER TABLE model_calls ADD CONSTRAINT model_calls_purpose_check
    CHECK (purpose IN ('turn','compress','gateway'));

CREATE TABLE gateway_budgets (
    team_id uuid NOT NULL REFERENCES teams(id) ON DELETE RESTRICT,
    person_id uuid REFERENCES users(id) ON DELETE RESTRICT,
    month date NOT NULL DEFAULT (date_trunc('month',clock_timestamp() AT TIME ZONE 'UTC'))::date,
    subject text GENERATED ALWAYS AS (coalesce(person_id::text,'team')) STORED,
    limit_micros bigint NOT NULL CHECK (limit_micros>=0),
    updated_at timestamptz NOT NULL DEFAULT clock_timestamp(),
    PRIMARY KEY(team_id,month,subject),
    CHECK (extract(day FROM month)=1)
);
CREATE TABLE gateway_reservations (
    id uuid PRIMARY KEY,
    model_call_id bigint NOT NULL UNIQUE REFERENCES model_calls(id) ON DELETE RESTRICT,
    session_id uuid NOT NULL,
    thread_id uuid NOT NULL,
    team_id uuid NOT NULL REFERENCES teams(id) ON DELETE RESTRICT,
    machine_id uuid NOT NULL REFERENCES machines(id) ON DELETE RESTRICT,
    person_id uuid NOT NULL REFERENCES users(id) ON DELETE RESTRICT,
    run_id uuid NOT NULL,
    epoch bigint NOT NULL CHECK (epoch>0),
    provider text NOT NULL CHECK (octet_length(provider) BETWEEN 1 AND 64),
    model_route text NOT NULL CHECK (octet_length(model_route) BETWEEN 1 AND 128),
    owner text NOT NULL CHECK (octet_length(owner) BETWEEN 1 AND 128),
    month date NOT NULL DEFAULT (date_trunc('month',clock_timestamp() AT TIME ZONE 'UTC'))::date,
    reserved_micros bigint NOT NULL CHECK (reserved_micros>0),
    idle_timeout_secs integer NOT NULL CHECK (idle_timeout_secs BETWEEN 1 AND 300),
    created_at timestamptz NOT NULL DEFAULT clock_timestamp(),
    last_activity_at timestamptz NOT NULL DEFAULT clock_timestamp(),
    FOREIGN KEY(session_id,thread_id) REFERENCES provider_runtime_sessions(id,thread_id) ON DELETE RESTRICT,
    FOREIGN KEY(session_id,epoch) REFERENCES provider_runtime_sessions(id,epoch) ON DELETE RESTRICT
);
CREATE INDEX gateway_reservations_budget ON gateway_reservations(team_id,month,person_id);
CREATE TABLE gateway_finalizations (
    reservation_id uuid PRIMARY KEY REFERENCES gateway_reservations(id) ON DELETE RESTRICT,
    kind text NOT NULL CHECK (kind IN ('exact','unknown','abandoned')),
    outcome text NOT NULL CHECK (outcome IN ('ok','error','cancelled','abandoned')),
    charged_micros bigint NOT NULL CHECK (charged_micros>=0),
    usage jsonb CHECK (usage IS NULL OR octet_length(usage::text)<=2048),
    created_at timestamptz NOT NULL DEFAULT clock_timestamp(),
    CHECK ((kind='abandoned')=(outcome='abandoned'))
);
CREATE TRIGGER gateway_finalizations_append_only BEFORE UPDATE OR DELETE ON gateway_finalizations
    FOR EACH ROW EXECUTE FUNCTION threads_append_only();
CREATE TRIGGER gateway_finalizations_no_truncate BEFORE TRUNCATE ON gateway_finalizations
    FOR EACH STATEMENT EXECUTE FUNCTION threads_append_only();
CREATE TRIGGER gateway_reservations_no_delete BEFORE DELETE ON gateway_reservations
    FOR EACH ROW EXECUTE FUNCTION threads_append_only();
CREATE TRIGGER gateway_reservations_no_truncate BEFORE TRUNCATE ON gateway_reservations
    FOR EACH STATEMENT EXECUTE FUNCTION threads_append_only();
CREATE FUNCTION gateway_reservation_fixed() RETURNS trigger LANGUAGE plpgsql AS $$
BEGIN
    IF (to_jsonb(NEW)-'last_activity_at') IS DISTINCT FROM (to_jsonb(OLD)-'last_activity_at')
       OR NEW.last_activity_at<OLD.last_activity_at
       OR EXISTS(SELECT 1 FROM gateway_finalizations WHERE reservation_id=OLD.id) THEN
        RAISE EXCEPTION 'gateway reservation identity and terminal activity are immutable';
    END IF;
    RETURN NEW;
END $$;
CREATE TRIGGER gateway_reservation_fixed BEFORE UPDATE ON gateway_reservations
    FOR EACH ROW EXECUTE FUNCTION gateway_reservation_fixed();

-- Deferred so API settlement can append evidence then finish the shared ledger
-- atomically. Legacy ledger abandonment must exclude gateway rows and invoke
-- GatewayAccounting::recover instead; a separate ledger finish fails closed.
CREATE FUNCTION gateway_accounting_consistent() RETURNS trigger LANGUAGE plpgsql AS $$
DECLARE
    r gateway_reservations; f gateway_finalizations; c model_calls;
    s provider_runtime_sessions; api text; measured_total bigint; expected_total numeric;
BEGIN
    IF TG_TABLE_NAME='model_calls' THEN
        SELECT * INTO c FROM model_calls WHERE id=NEW.id;
        IF c.purpose<>'gateway' THEN RETURN NULL; END IF;
        SELECT * INTO r FROM gateway_reservations WHERE model_call_id=c.id;
    ELSIF TG_TABLE_NAME='gateway_reservations' THEN
        SELECT * INTO r FROM gateway_reservations WHERE id=NEW.id;
        SELECT * INTO c FROM model_calls WHERE id=r.model_call_id;
    ELSE
        SELECT * INTO r FROM gateway_reservations WHERE id=NEW.reservation_id;
        SELECT * INTO c FROM model_calls WHERE id=r.model_call_id;
    END IF;
    IF r.id IS NULL OR c.id IS NULL OR c.purpose<>'gateway'
       OR (c.team_id,c.machine_id,c.user_id,c.thread_id,c.model,c.owner)
       IS DISTINCT FROM (r.team_id,r.machine_id,r.person_id,r.thread_id,r.model_route,r.owner) THEN
        RAISE EXCEPTION 'gateway attempt requires its matching reservation';
    END IF;
    IF r.created_at IS DISTINCT FROM c.started_at
       OR r.month IS DISTINCT FROM date_trunc('month',c.started_at AT TIME ZONE 'UTC')::date THEN
        RAISE EXCEPTION 'gateway admission instant and UTC budget month must match the ledger';
    END IF;
    SELECT * INTO s FROM provider_runtime_sessions WHERE id=r.session_id;
    IF s.id IS NULL OR (r.thread_id,r.team_id,r.machine_id,r.person_id,r.run_id,r.epoch,r.provider,r.model_route,r.owner)
       IS DISTINCT FROM (s.thread_id,s.team_id,s.machine_id,s.person_id,s.run_id,s.epoch,s.provider,s.model_route,s.owner) THEN
        RAISE EXCEPTION 'gateway reservation must match its immutable session';
    END IF;
    SELECT * INTO f FROM gateway_finalizations WHERE reservation_id=r.id;
    IF (c.outcome IS NULL) IS DISTINCT FROM (f.reservation_id IS NULL) THEN
        RAISE EXCEPTION 'gateway ledger and finalization must commit together';
    END IF;
    -- Pending measurements are unknown. In particular, a negative or zero
    -- provisional cost must never offset the separately held reservation.
    IF f.reservation_id IS NULL AND (c.input_tokens IS NOT NULL OR c.output_tokens IS NOT NULL
       OR c.cache_read_tokens IS NOT NULL OR c.cache_write_tokens IS NOT NULL OR c.cost_micros IS NOT NULL) THEN
        RAISE EXCEPTION 'pending gateway measurements require atomic finalization';
    END IF;
    IF f.reservation_id IS NOT NULL THEN
        IF c.outcome<>f.outcome OR (f.kind='exact' AND (c.cost_micros IS NULL OR c.cost_micros<>f.charged_micros))
           OR (f.kind<>'exact' AND (c.cost_micros IS NOT NULL OR f.charged_micros<>r.reserved_micros)) THEN
            RAISE EXCEPTION 'gateway measured cost and conservative charge must stay distinct';
        END IF;
        IF (c.input_tokens,c.output_tokens,c.cache_read_tokens,c.cache_write_tokens,c.cost_micros)
           IS DISTINCT FROM ((f.usage->>'input_tokens')::bigint,(f.usage->>'output_tokens')::bigint,
             (f.usage->>'cache_read_tokens')::bigint,(f.usage->>'cache_write_tokens')::bigint,(f.usage->>'cost_micros')::bigint)
           OR (f.kind='abandoned' AND f.usage IS NOT NULL) THEN
            RAISE EXCEPTION 'gateway ledger measurements must match retained terminal evidence';
        END IF;
        IF f.usage IS NOT NULL THEN
            measured_total := (f.usage->>'total_tokens')::bigint;
            api := s.binding_snapshot #>> '{snapshot,model_api}';
            IF jsonb_typeof(f.usage)<>'object' OR measured_total IS NULL OR measured_total<0
               OR coalesce(c.input_tokens,0)<0 OR coalesce(c.output_tokens,0)<0
               OR coalesce(c.cache_read_tokens,0)<0 OR coalesce(c.cache_write_tokens,0)<0
               OR api IS NULL OR api NOT IN ('openai_responses','openai_chat_completions','anthropic_messages')
               OR (f.kind='exact' AND (c.input_tokens IS NULL OR c.output_tokens IS NULL)) THEN
                RAISE EXCEPTION 'gateway measurement is incomplete, negative or has no pinned model API';
            END IF;
            expected_total := coalesce(c.input_tokens,0)::numeric+coalesce(c.output_tokens,0)::numeric;
            IF api='anthropic_messages' THEN
                expected_total := expected_total+coalesce(c.cache_read_tokens,0)::numeric+coalesce(c.cache_write_tokens,0)::numeric;
            ELSIF c.input_tokens IS NOT NULL AND coalesce(c.cache_read_tokens,0)::numeric+coalesce(c.cache_write_tokens,0)::numeric>c.input_tokens THEN
                RAISE EXCEPTION 'gateway cached input exceeds inclusive measured input';
            END IF;
            IF measured_total<expected_total
               OR (c.input_tokens IS NOT NULL AND c.output_tokens IS NOT NULL AND measured_total<>expected_total) THEN
                RAISE EXCEPTION 'gateway total must agree with its pinned model API';
            END IF;
        END IF;
    END IF;
    RETURN NULL;
END $$;
CREATE CONSTRAINT TRIGGER gateway_ledger_consistent AFTER INSERT OR UPDATE ON model_calls
    DEFERRABLE INITIALLY DEFERRED FOR EACH ROW EXECUTE FUNCTION gateway_accounting_consistent();
CREATE CONSTRAINT TRIGGER gateway_reservation_consistent AFTER INSERT ON gateway_reservations
    DEFERRABLE INITIALLY DEFERRED FOR EACH ROW EXECUTE FUNCTION gateway_accounting_consistent();
CREATE CONSTRAINT TRIGGER gateway_finalization_consistent AFTER INSERT ON gateway_finalizations
    DEFERRABLE INITIALLY DEFERRED FOR EACH ROW EXECUTE FUNCTION gateway_accounting_consistent();

-- Native managed-session grants; bearer tokens and signing keys are never stored.
CREATE TABLE native_gateway_grants (
    jti uuid PRIMARY KEY,
    session_id uuid NOT NULL REFERENCES provider_runtime_sessions(id) ON DELETE RESTRICT,
    claims_digest text NOT NULL CHECK (claims_digest ~ '^[0-9a-f]{64}$'),
    issued_at timestamptz NOT NULL,
    expires_at timestamptz NOT NULL,
    created_at timestamptz NOT NULL DEFAULT clock_timestamp(),
    CHECK (expires_at>issued_at AND expires_at<=issued_at+interval '300 seconds')
);
CREATE INDEX native_gateway_grants_session ON native_gateway_grants(session_id);
CREATE TABLE native_gateway_grant_revocations (
    jti uuid PRIMARY KEY REFERENCES native_gateway_grants(jti) ON DELETE RESTRICT,
    reason text NOT NULL CHECK (octet_length(reason) BETWEEN 1 AND 2000),
    revoked_at timestamptz NOT NULL DEFAULT clock_timestamp()
);
CREATE TRIGGER native_gateway_grants_append_only BEFORE UPDATE OR DELETE ON native_gateway_grants
    FOR EACH ROW EXECUTE FUNCTION threads_append_only();
CREATE TRIGGER native_gateway_grants_no_truncate BEFORE TRUNCATE ON native_gateway_grants
    FOR EACH STATEMENT EXECUTE FUNCTION threads_append_only();
CREATE TRIGGER native_gateway_grant_revocations_append_only BEFORE UPDATE OR DELETE ON native_gateway_grant_revocations
    FOR EACH ROW EXECUTE FUNCTION threads_append_only();
CREATE TRIGGER native_gateway_grant_revocations_no_truncate BEFORE TRUNCATE ON native_gateway_grant_revocations
    FOR EACH STATEMENT EXECUTE FUNCTION threads_append_only();

-- Public inventory only. Device names are self-reported, not hardware attestations.
CREATE TABLE warfare_keys (
    id uuid PRIMARY KEY,
    user_id uuid NOT NULL REFERENCES users(id) ON DELETE CASCADE,
    device_name text NOT NULL CHECK (length(device_name) BETWEEN 1 AND 100),
    public_key text NOT NULL CHECK (public_key LIKE 'ecdsa-sha2-nistp256 %'),
    fingerprint text NOT NULL,
    created_at timestamptz NOT NULL DEFAULT clock_timestamp(),
    revoked_at timestamptz,
    UNIQUE (user_id, public_key)
);

-- Keep identity and revoked tombstones immutable, including for direct SQL clients.
CREATE FUNCTION preserve_warfare_key() RETURNS trigger LANGUAGE plpgsql AS $$
BEGIN
    IF TG_OP = 'DELETE' THEN
        -- User deletion owns the inventory lifecycle; its FK cascade is allowed.
        IF NOT EXISTS (SELECT 1 FROM users WHERE id = OLD.user_id) THEN
            RETURN OLD;
        END IF;
        RAISE EXCEPTION 'Warfare keys retain revocation history';
    END IF;
    IF (NEW.id, NEW.user_id, NEW.device_name, NEW.public_key, NEW.fingerprint, NEW.created_at)
        IS DISTINCT FROM
       (OLD.id, OLD.user_id, OLD.device_name, OLD.public_key, OLD.fingerprint, OLD.created_at)
       OR (OLD.revoked_at IS NOT NULL AND NEW.revoked_at IS DISTINCT FROM OLD.revoked_at)
    THEN
        RAISE EXCEPTION 'Warfare key identity and revocation history are immutable';
    END IF;
    RETURN NEW;
END;
$$;
CREATE TRIGGER warfare_key_immutable BEFORE UPDATE OR DELETE ON warfare_keys
    FOR EACH ROW EXECUTE FUNCTION preserve_warfare_key();

-- Historical email addresses have no verification provenance. Keep the
-- identity and every existing grant/session, but require a verified login
-- before an address may identify a permission recipient again.
ALTER TABLE users ADD COLUMN email_verified boolean NOT NULL DEFAULT false;

-- Preserve every native attempt. Only authenticated root cleanup can retire an epoch.
ALTER TABLE provider_runtime_sessions DROP CONSTRAINT provider_runtime_sessions_state_check;
ALTER TABLE provider_runtime_sessions DROP CONSTRAINT provider_runtime_sessions_check;
ALTER TABLE provider_runtime_sessions ADD CONSTRAINT provider_runtime_sessions_state_check
    CHECK (state IN ('active','cleanup_uncertain','stopped'));
ALTER TABLE provider_runtime_sessions ADD CONSTRAINT provider_runtime_sessions_reason_check
    CHECK ((state='active' AND interrupted_reason IS NULL)
        OR (state IN ('cleanup_uncertain','stopped') AND interrupted_reason IS NOT NULL));

CREATE TABLE provider_runtime_launches (
    session_id uuid PRIMARY KEY REFERENCES provider_runtime_sessions(id) ON DELETE RESTRICT,
    machine_boot_id uuid NOT NULL,
    root_key_sha256 text NOT NULL CHECK (root_key_sha256 ~ '^[0-9a-f]{64}$'),
    binding_digest text NOT NULL CHECK (binding_digest ~ '^sha256:[0-9a-f]{64}$'),
    guest_binding jsonb NOT NULL CHECK (octet_length(guest_binding::text)<=32768),
    created_at timestamptz NOT NULL DEFAULT clock_timestamp()
);
CREATE TABLE provider_runtime_cleanup_receipts (
    session_id uuid PRIMARY KEY REFERENCES provider_runtime_sessions(id) ON DELETE RESTRICT,
    machine_boot_id uuid NOT NULL,
    receipt_digest text NOT NULL UNIQUE CHECK (receipt_digest ~ '^[0-9a-f]{64}$'),
    receipt bytea NOT NULL CHECK (octet_length(receipt) BETWEEN 1 AND 131072),
    report jsonb NOT NULL CHECK (octet_length(report::text)<=32768),
    created_at timestamptz NOT NULL DEFAULT clock_timestamp()
);
CREATE OR REPLACE FUNCTION provider_runtime_session_fixed() RETURNS trigger LANGUAGE plpgsql AS $$
BEGIN
    IF (NEW.id,NEW.thread_id,NEW.team_id,NEW.machine_id,NEW.person_id,NEW.login,NEW.uid,
        NEW.workspace,NEW.provider,NEW.model_route,NEW.binding_digest,NEW.binding_snapshot,
        NEW.run_id,NEW.run_seq,NEW.epoch,NEW.owner,NEW.created_at)
       IS DISTINCT FROM
       (OLD.id,OLD.thread_id,OLD.team_id,OLD.machine_id,OLD.person_id,OLD.login,OLD.uid,
        OLD.workspace,OLD.provider,OLD.model_route,OLD.binding_digest,OLD.binding_snapshot,
        OLD.run_id,OLD.run_seq,OLD.epoch,OLD.owner,OLD.created_at) THEN
        RAISE EXCEPTION 'a provider session keeps its Hearth-derived identity';
    END IF;
    IF OLD.state='stopped' OR (OLD.state='cleanup_uncertain' AND NEW.state<>'stopped') THEN
        RAISE EXCEPTION 'a retired or uncertain provider session cannot resume';
    END IF;
    IF NEW.state='stopped' AND NOT EXISTS (
        SELECT 1 FROM provider_runtime_cleanup_receipts WHERE session_id=OLD.id) THEN
        RAISE EXCEPTION 'stopped requires its durable authenticated root receipt';
    END IF;
    IF (NEW.state='active' AND NEW.interrupted_reason IS NOT NULL)
       OR (NEW.state<>'active' AND NEW.interrupted_reason IS NULL) THEN
        RAISE EXCEPTION 'a provider interruption requires its durable reason';
    END IF;
    RETURN NEW;
END $$;

CREATE TABLE provider_native_permissions (
    id uuid PRIMARY KEY,
    session_id uuid NOT NULL REFERENCES provider_runtime_sessions(id) ON DELETE RESTRICT,
    request_id jsonb NOT NULL CHECK (jsonb_typeof(request_id) IN ('string','number') AND octet_length(request_id::text)<=1024),
    call_id text NOT NULL CHECK (octet_length(call_id) BETWEEN 1 AND 200),
    request_digest text NOT NULL CHECK (request_digest ~ '^sha256:[0-9a-f]{64}$'),
    request_payload jsonb NOT NULL CHECK (octet_length(request_payload::text)<=131072),
    deadline timestamptz NOT NULL,
    created_at timestamptz NOT NULL DEFAULT clock_timestamp(),
    UNIQUE(session_id,request_id)
);
CREATE INDEX provider_native_permissions_session ON provider_native_permissions(session_id);
CREATE TABLE provider_native_permission_decisions (
    permission_id uuid PRIMARY KEY REFERENCES provider_native_permissions(id) ON DELETE RESTRICT,
    approved boolean NOT NULL,
    option_id text NOT NULL CHECK (octet_length(option_id) BETWEEN 1 AND 200),
    decided_by uuid NOT NULL REFERENCES users(id) ON DELETE RESTRICT,
    created_at timestamptz NOT NULL DEFAULT clock_timestamp()
);
CREATE TABLE provider_native_permission_delivery_intents (
    permission_id uuid PRIMARY KEY REFERENCES provider_native_permission_decisions(permission_id) ON DELETE RESTRICT,
    owner text NOT NULL CHECK (octet_length(owner) BETWEEN 1 AND 128),
    created_at timestamptz NOT NULL DEFAULT clock_timestamp()
);
CREATE TABLE provider_native_permission_invalidations (
    permission_id uuid PRIMARY KEY REFERENCES provider_native_permissions(id) ON DELETE RESTRICT,
    reason text NOT NULL CHECK (octet_length(reason) BETWEEN 1 AND 2000),
    created_at timestamptz NOT NULL DEFAULT clock_timestamp()
);

DO $$ DECLARE relation_name text; BEGIN
    FOREACH relation_name IN ARRAY ARRAY[
        'provider_runtime_launches','provider_runtime_cleanup_receipts',
        'provider_native_permissions','provider_native_permission_decisions',
        'provider_native_permission_delivery_intents','provider_native_permission_invalidations']
    LOOP
        EXECUTE format('CREATE TRIGGER %I BEFORE UPDATE OR DELETE ON %I FOR EACH ROW EXECUTE FUNCTION threads_append_only()', relation_name||'_append_only',relation_name);
        EXECUTE format('CREATE TRIGGER %I BEFORE TRUNCATE ON %I FOR EACH STATEMENT EXECUTE FUNCTION threads_append_only()', relation_name||'_no_truncate',relation_name);
    END LOOP;
END $$;

-- Reservation/ledger ownership identifies the accounting process; session ownership
-- identifies an immutable run. All other deferred consistency checks stay intact.
CREATE OR REPLACE FUNCTION gateway_accounting_consistent() RETURNS trigger LANGUAGE plpgsql AS $$
DECLARE
    r gateway_reservations; f gateway_finalizations; c model_calls;
    s provider_runtime_sessions; api text; measured_total bigint; expected_total numeric;
BEGIN
    IF TG_TABLE_NAME='model_calls' THEN
        SELECT * INTO c FROM model_calls WHERE id=NEW.id;
        IF c.purpose<>'gateway' THEN RETURN NULL; END IF;
        SELECT * INTO r FROM gateway_reservations WHERE model_call_id=c.id;
    ELSIF TG_TABLE_NAME='gateway_reservations' THEN
        SELECT * INTO r FROM gateway_reservations WHERE id=NEW.id;
        SELECT * INTO c FROM model_calls WHERE id=r.model_call_id;
    ELSE
        SELECT * INTO r FROM gateway_reservations WHERE id=NEW.reservation_id;
        SELECT * INTO c FROM model_calls WHERE id=r.model_call_id;
    END IF;
    IF r.id IS NULL OR c.id IS NULL OR c.purpose<>'gateway'
       OR (c.team_id,c.machine_id,c.user_id,c.thread_id,c.model,c.owner)
       IS DISTINCT FROM (r.team_id,r.machine_id,r.person_id,r.thread_id,r.model_route,r.owner) THEN
        RAISE EXCEPTION 'gateway attempt requires its matching reservation';
    END IF;
    IF r.created_at IS DISTINCT FROM c.started_at
       OR r.month IS DISTINCT FROM date_trunc('month',c.started_at AT TIME ZONE 'UTC')::date THEN
        RAISE EXCEPTION 'gateway admission instant and UTC budget month must match the ledger';
    END IF;
    SELECT * INTO s FROM provider_runtime_sessions WHERE id=r.session_id;
    IF s.id IS NULL OR (r.thread_id,r.team_id,r.machine_id,r.person_id,r.run_id,r.epoch,r.provider,r.model_route)
       IS DISTINCT FROM (s.thread_id,s.team_id,s.machine_id,s.person_id,s.run_id,s.epoch,s.provider,s.model_route) THEN
        RAISE EXCEPTION 'gateway reservation must match its immutable session';
    END IF;
    SELECT * INTO f FROM gateway_finalizations WHERE reservation_id=r.id;
    IF (c.outcome IS NULL) IS DISTINCT FROM (f.reservation_id IS NULL) THEN
        RAISE EXCEPTION 'gateway ledger and finalization must commit together';
    END IF;
    -- Pending measurements are unknown. In particular, a negative or zero
    -- provisional cost must never offset the separately held reservation.
    IF f.reservation_id IS NULL AND (c.input_tokens IS NOT NULL OR c.output_tokens IS NOT NULL
       OR c.cache_read_tokens IS NOT NULL OR c.cache_write_tokens IS NOT NULL OR c.cost_micros IS NOT NULL) THEN
        RAISE EXCEPTION 'pending gateway measurements require atomic finalization';
    END IF;
    IF f.reservation_id IS NOT NULL THEN
        IF c.outcome<>f.outcome OR (f.kind='exact' AND (c.cost_micros IS NULL OR c.cost_micros<>f.charged_micros))
           OR (f.kind<>'exact' AND (c.cost_micros IS NOT NULL OR f.charged_micros<>r.reserved_micros)) THEN
            RAISE EXCEPTION 'gateway measured cost and conservative charge must stay distinct';
        END IF;
        IF (c.input_tokens,c.output_tokens,c.cache_read_tokens,c.cache_write_tokens,c.cost_micros)
           IS DISTINCT FROM ((f.usage->>'input_tokens')::bigint,(f.usage->>'output_tokens')::bigint,
             (f.usage->>'cache_read_tokens')::bigint,(f.usage->>'cache_write_tokens')::bigint,(f.usage->>'cost_micros')::bigint)
           OR (f.kind='abandoned' AND f.usage IS NOT NULL) THEN
            RAISE EXCEPTION 'gateway ledger measurements must match retained terminal evidence';
        END IF;
        IF f.usage IS NOT NULL THEN
            measured_total := (f.usage->>'total_tokens')::bigint;
            api := s.binding_snapshot #>> '{snapshot,model_api}';
            IF jsonb_typeof(f.usage)<>'object' OR measured_total IS NULL OR measured_total<0
               OR coalesce(c.input_tokens,0)<0 OR coalesce(c.output_tokens,0)<0
               OR coalesce(c.cache_read_tokens,0)<0 OR coalesce(c.cache_write_tokens,0)<0
               OR api IS NULL OR api NOT IN ('openai_responses','openai_chat_completions','anthropic_messages')
               OR (f.kind='exact' AND (c.input_tokens IS NULL OR c.output_tokens IS NULL)) THEN
                RAISE EXCEPTION 'gateway measurement is incomplete, negative or has no pinned model API';
            END IF;
            expected_total := coalesce(c.input_tokens,0)::numeric+coalesce(c.output_tokens,0)::numeric;
            IF api='anthropic_messages' THEN
                expected_total := expected_total+coalesce(c.cache_read_tokens,0)::numeric+coalesce(c.cache_write_tokens,0)::numeric;
            ELSIF c.input_tokens IS NOT NULL AND coalesce(c.cache_read_tokens,0)::numeric+coalesce(c.cache_write_tokens,0)::numeric>c.input_tokens THEN
                RAISE EXCEPTION 'gateway cached input exceeds inclusive measured input';
            END IF;
            IF measured_total<expected_total
               OR (c.input_tokens IS NOT NULL AND c.output_tokens IS NOT NULL AND measured_total<>expected_total) THEN
                RAISE EXCEPTION 'gateway total must agree with its pinned model API';
            END IF;
        END IF;
    END IF;
    RETURN NULL;
END $$;

-- Root request nonces survive ingress/controller restarts. A signed request is
-- consumed before admission; failure never makes that old request replayable.
CREATE TABLE native_gateway_root_nonces (
    machine_id uuid NOT NULL REFERENCES machines(id) ON DELETE RESTRICT,
    machine_boot_id uuid NOT NULL,
    nonce text NOT NULL CHECK (nonce ~ '^[0-9a-f]{64}$'),
    session_id uuid NOT NULL REFERENCES provider_runtime_sessions(id) ON DELETE RESTRICT,
    request_digest text NOT NULL CHECK (request_digest ~ '^[0-9a-f]{64}$'),
    expires_at timestamptz NOT NULL,
    created_at timestamptz NOT NULL DEFAULT clock_timestamp(),
    PRIMARY KEY(machine_id,machine_boot_id,nonce)
);
CREATE TRIGGER native_gateway_root_nonces_append_only BEFORE UPDATE OR DELETE ON native_gateway_root_nonces FOR EACH ROW EXECUTE FUNCTION threads_append_only();
CREATE TRIGGER native_gateway_root_nonces_no_truncate BEFORE TRUNCATE ON native_gateway_root_nonces FOR EACH STATEMENT EXECUTE FUNCTION threads_append_only();

-- A23: private provider continuation state for a run's model replies: OpenAI
-- Responses reasoning items (with `encrypted_content`) and Anthropic signed
-- thinking. A stateless (`store: false`) Responses call needs them replayed
-- before its function calls or the model rebuilds its plan every step.
--
-- Kept apart from thread_events on purpose: it is opaque provider data, not
-- text a person reads, so no API, SSE, AHP or console projection reads this
-- table. It only matters while its run is open: a new run clears the
-- thread's rows. One row per journaled assistant.message, bounded in size.
CREATE TABLE thread_provider_state (
    thread_id  uuid NOT NULL,
    seq        bigint NOT NULL,
    items      jsonb NOT NULL CHECK (jsonb_typeof(items) = 'array'
                                     AND octet_length(items::text) <= 1048576),
    created_at timestamptz NOT NULL DEFAULT clock_timestamp(),
    PRIMARY KEY (thread_id, seq),
    FOREIGN KEY (thread_id, seq) REFERENCES thread_events (thread_id, seq) ON DELETE RESTRICT
);

-- A05: removing a worktree checks that its thread is idle, then runs git on
-- the machine. From that check until git is done the thread is reserved, so
-- no turn can start and make changes a forced removal would discard. Every
-- run start refuses while a live reservation exists. A reservation left by a
-- control plane that stopped mid-removal lapses at reserved_until.
CREATE TABLE worktree_removals (
    thread_id      uuid PRIMARY KEY REFERENCES threads(id) ON DELETE RESTRICT,
    worktree_id    bigint NOT NULL REFERENCES machine_worktrees(id) ON DELETE RESTRICT,
    reserved_by    uuid NOT NULL REFERENCES users(id) ON DELETE RESTRICT,
    reserved_until timestamptz NOT NULL
);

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

-- Placement and quotas (spec "machine scheduler"; Cloud placement/quotas).
--
-- A host's capacity is what it reported at its last `host check` (minus the
-- control plane's reserve for the host itself), or what an admin set; NULL
-- means unknown, and placement then does not limit that dimension. A host
-- that is not schedulable (cordoned) receives no new machines; the ones on
-- it keep running. A host that listed its images receives only machines of
-- those images.
--
-- A team's quota caps what its machines may hold in total; NULL is no limit.
-- Both are checked when a machine is created, cloned or resized, in the same
-- transaction that records it, under locks on the team and host rows, so
-- concurrent requests cannot together exceed either.

ALTER TABLE hosts
    ADD COLUMN vcpus_total integer CHECK (vcpus_total > 0),
    ADD COLUMN mem_mib_total integer CHECK (mem_mib_total > 0),
    ADD COLUMN disk_gib_total integer CHECK (disk_gib_total > 0),
    ADD COLUMN capacity_source text CHECK (capacity_source IN ('reported', 'set')),
    ADD COLUMN schedulable boolean NOT NULL DEFAULT true,
    -- The image names the host listed at its last check; NULL is unknown,
    -- and then any image may be placed there.
    ADD COLUMN images text[];

CREATE TABLE team_quotas (
    team_id       uuid PRIMARY KEY REFERENCES teams(id) ON DELETE CASCADE,
    max_machines  integer CHECK (max_machines >= 0),
    max_vcpus     integer CHECK (max_vcpus >= 0),
    max_mem_mib   bigint CHECK (max_mem_mib >= 0),
    max_disk_gib  bigint CHECK (max_disk_gib >= 0),
    updated_at    timestamptz NOT NULL DEFAULT clock_timestamp(),
    updated_by    uuid REFERENCES users(id) ON DELETE SET NULL
);

-- Several control-plane instances sharing this database (high availability).
--
-- Thread events: every stored event is announced on channel
-- `hearth_thread_events` as '<thread>:<seq>' when its transaction commits.
-- Each instance listens and relays new events to the browsers and AHP
-- connections attached to it, so a viewer sees a run whatever instance
-- executes it.
--
-- Activity leases: an open tunnel or agent session holds a row here, renewed
-- while it lasts. The idle sweep of every instance skips a machine with an
-- unexpired lease, and a lease of a crashed instance lapses on its own.
--
-- Identity: every instance must sign SSH certificates with the same user CA,
-- because machines trust only the CA they were created with. The first
-- instance records its CA's fingerprint; one with another CA refuses to serve.
--
-- Instances: each serving instance records itself and refreshes the row, for
-- monitoring (`hearth_control_instances` in /metrics).

CREATE FUNCTION thread_events_notify() RETURNS trigger
LANGUAGE plpgsql AS $$
BEGIN
    PERFORM pg_notify('hearth_thread_events', NEW.thread_id::text || ':' || NEW.seq::text);
    RETURN NULL;
END
$$;
CREATE TRIGGER thread_events_notify AFTER INSERT ON thread_events
    FOR EACH ROW EXECUTE FUNCTION thread_events_notify();

CREATE TABLE machine_activity_leases (
    id          uuid PRIMARY KEY,
    machine_id  uuid NOT NULL REFERENCES machines(id) ON DELETE CASCADE,
    holder      text NOT NULL CHECK (length(holder) BETWEEN 1 AND 200),
    expires_at  timestamptz NOT NULL
);
CREATE INDEX machine_activity_leases_machine ON machine_activity_leases (machine_id, expires_at);

CREATE TABLE control_plane_identity (
    singleton       boolean PRIMARY KEY DEFAULT true CHECK (singleton),
    user_ca_sha256  text NOT NULL CHECK (user_ca_sha256 ~ '^[0-9a-f]{64}$'),
    recorded_at     timestamptz NOT NULL DEFAULT clock_timestamp()
);

CREATE TABLE control_plane_instances (
    id            text PRIMARY KEY CHECK (length(id) BETWEEN 1 AND 200),
    hostname      text NOT NULL CHECK (length(hostname) <= 255),
    version       text NOT NULL CHECK (length(version) <= 100),
    started_at    timestamptz NOT NULL DEFAULT clock_timestamp(),
    last_seen_at  timestamptz NOT NULL DEFAULT clock_timestamp()
);

-- pi-durable (spec 5.2): durable application and workspace state on a
-- machine's own disk, owned by a person's Unix account. The control plane
-- keeps references only: machine, owner, path, kind and, when a thread made
-- it, the thread. Never the contents. Thread worktrees are already recorded
-- in machine_worktrees and are listed with these.
--
-- A check logs in as the owner and records what is at the path now, so a
-- reference never claims more than the owner's own permissions show.

CREATE TABLE durable_refs (
    id             uuid PRIMARY KEY,
    machine_id     uuid NOT NULL REFERENCES machines(id) ON DELETE CASCADE,
    team_id        uuid NOT NULL REFERENCES teams(id) ON DELETE RESTRICT,
    owner_id       uuid NOT NULL REFERENCES users(id) ON DELETE RESTRICT,
    thread_id      uuid REFERENCES threads(id) ON DELETE SET NULL,
    kind           text NOT NULL CHECK (kind IN ('file', 'directory', 'agent_data', 'artifact')),
    path           text NOT NULL CHECK (
                       path LIKE '/%' AND length(path) <= 4096
                       AND path !~ '[[:cntrl:]]' AND path !~ '(^|/)\.\.?(/|$)' AND path !~ '//'),
    -- Plain comparisons, not BETWEEN: a dump and restore reproduces them exactly.
    label          text CHECK (length(label) >= 1 AND length(label) <= 200 AND label !~ '[[:cntrl:]]'),
    -- What the owner's login saw at the last check.
    observed       text CHECK (observed IN ('file', 'directory', 'other', 'missing')),
    size_bytes     bigint CHECK (size_bytes >= 0),
    sha256         text CHECK (sha256 ~ '^[0-9a-f]{64}$'),
    checked_at     timestamptz,
    created_at     timestamptz NOT NULL DEFAULT clock_timestamp(),
    removed_at     timestamptz,
    removed_by     uuid REFERENCES users(id) ON DELETE RESTRICT,
    CHECK ((removed_at IS NULL) = (removed_by IS NULL))
);

-- One live reference per owner and path on a machine.
CREATE UNIQUE INDEX durable_refs_live ON durable_refs (machine_id, owner_id, path) WHERE removed_at IS NULL;
CREATE INDEX durable_refs_thread ON durable_refs (thread_id) WHERE thread_id IS NOT NULL;

-- Billing records (Cloud): what each machine held, minute by minute, as the
-- control plane saw it. Every instance samples once a minute; the key makes a
-- minute count once whichever instances sampled it. A machine is billed for
-- compute and memory in the minutes it was running and for its disk in every
-- minute it existed. Rows are never changed or removed: statements are
-- computed from them (and from the model ledger, model_calls).

CREATE TABLE usage_samples (
    -- No foreign key: a deleted machine's usage stays billable.
    machine_id  uuid NOT NULL,
    team_id     uuid NOT NULL REFERENCES teams(id) ON DELETE RESTRICT,
    minute      timestamptz NOT NULL CHECK (minute = date_trunc('minute', minute)),
    running     boolean NOT NULL,
    vcpus       integer NOT NULL CHECK (vcpus > 0),
    mem_mib     integer NOT NULL CHECK (mem_mib > 0),
    disk_gib    integer NOT NULL CHECK (disk_gib > 0),
    PRIMARY KEY (machine_id, minute)
);
CREATE INDEX usage_samples_team ON usage_samples (team_id, minute);

CREATE TRIGGER usage_samples_append_only BEFORE UPDATE OR DELETE ON usage_samples
    FOR EACH ROW EXECUTE FUNCTION threads_append_only();
CREATE TRIGGER usage_samples_no_truncate BEFORE TRUNCATE ON usage_samples
    FOR EACH STATEMENT EXECUTE FUNCTION threads_append_only();

-- Where each memory summary came from. A summary is derived from the journal
-- (through the memory log); its digest covers what it was made from (a
-- leaf's message, or its two children's lines) and the line itself, so a
-- check can tell when a stored line no longer matches its sources. A line a
-- model call produced names that call (the ledger row holds the model and
-- its cost), and a compressor's line the digest of the prompts it ran under.
-- Rows stored before this migration keep NULLs: their provenance was never
-- recorded. The table stays insert-only (0006).

ALTER TABLE thread_memory_nodes
    ADD COLUMN digest        text CHECK (digest ~ '^[0-9a-f]{64}$'),
    ADD COLUMN model_call    bigint REFERENCES model_calls(id) ON DELETE RESTRICT,
    ADD COLUMN prompt_sha256 text CHECK (prompt_sha256 ~ '^[0-9a-f]{64}$'),
    ADD COLUMN made_at       timestamptz;

-- Only rows written from now on get a time.
ALTER TABLE thread_memory_nodes ALTER COLUMN made_at SET DEFAULT clock_timestamp();

ALTER TABLE thread_memory_nodes ADD CONSTRAINT thread_memory_nodes_compressor_made
    CHECK (digest IS NULL OR source <> 'compressor'
           OR (model_call IS NOT NULL AND prompt_sha256 IS NOT NULL));

-- A successor thread continues another thread on a different model. Only
-- the person who started the thread can ask for one; the agent has no tool
-- for it. A thread's provider binding and model route stay immutable (0018):
-- the successor is a new thread with its own pinned binding, and it starts
-- from a copy of its predecessor's memory, recorded in both journals
-- (`thread.created`'s `predecessor`, `thread.succeeded`). The predecessor
-- keeps its binding and can be resumed.
--
-- Usage rolls up to the predecessor as it rolls up to a parent (T-D7), so a
-- thread and its successors share one budget. A thread has at most one link
-- up: a subagent has a parent, a successor a predecessor, never both.
ALTER TABLE threads ADD COLUMN predecessor_thread_id uuid REFERENCES threads(id) ON DELETE RESTRICT;
ALTER TABLE threads ADD CONSTRAINT threads_successor_shape CHECK (
    predecessor_thread_id IS NULL
    OR (predecessor_thread_id <> id AND parent_thread_id IS NULL AND provider = 'builtin'));
CREATE INDEX threads_predecessor ON threads (predecessor_thread_id)
    WHERE predecessor_thread_id IS NOT NULL;

-- The link is part of the thread's identity, fixed like its binding.
CREATE OR REPLACE FUNCTION hearth_immutable_provider_binding() RETURNS trigger LANGUAGE plpgsql AS $$
BEGIN
    IF NEW.provider IS DISTINCT FROM OLD.provider
       OR NEW.provider_binding IS DISTINCT FROM OLD.provider_binding
       OR NEW.model IS DISTINCT FROM OLD.model THEN
        RAISE EXCEPTION 'thread provider binding and model route are immutable; create a new thread';
    END IF;
    IF NEW.predecessor_thread_id IS DISTINCT FROM OLD.predecessor_thread_id THEN
        RAISE EXCEPTION 'a thread''s predecessor is fixed when the thread is created';
    END IF;
    RETURN NEW;
END;
$$;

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

-- Private image templates (docs/plans/nix-grpc-builds.md, section 4).
--
-- A host materializes a staged build artifact into an image that is private
-- (hearth-host `image materialize`): it creates a machine from that image only
-- when the request names the artifact. A template gives such an image to one
-- team. Only that team's members list it, and they create machines from it
-- by the template's name. Images an operator imported from paths stay the
-- public base images, chosen by name as before.
--
-- A template is one build (its manifest digest). Every host that holds the
-- build has its own receipt, keyed by (host, artifact): artifact ids are each
-- host's own, so one build is a different artifact on every host. A template
-- is ready on exactly the hosts that have a receipt for it.
CREATE TABLE image_templates (
    id               uuid PRIMARY KEY,
    team_id          uuid NOT NULL REFERENCES teams(id) ON DELETE RESTRICT,
    name             text NOT NULL CHECK (name ~ '^[a-z]([a-z0-9-]{0,38}[a-z0-9])?$'),
    manifest_sha256  text NOT NULL CHECK (manifest_sha256 ~ '^[0-9a-f]{64}$'),
    os               text NOT NULL CHECK (os IN ('ubuntu', 'nixos')),
    size_gib         integer NOT NULL CHECK (size_gib > 0),
    system           text NOT NULL CHECK (system IN ('aarch64-linux', 'x86_64-linux')),
    -- As the build recorded it, from the first receipt.
    provenance       jsonb NOT NULL,
    created_by       uuid REFERENCES users(id) ON DELETE RESTRICT,
    created_at       timestamptz NOT NULL DEFAULT clock_timestamp(),
    UNIQUE (team_id, name)
);

CREATE TABLE template_hosts (
    host_id      uuid NOT NULL REFERENCES hosts(id) ON DELETE RESTRICT,
    artifact     text NOT NULL CHECK (artifact ~ '^[0-9a-f]{32}$'),
    template_id  uuid NOT NULL REFERENCES image_templates(id) ON DELETE RESTRICT,
    -- The image's name on that host, which machine creates send it.
    host_image   text NOT NULL CHECK (host_image ~ '^[a-z]([a-z0-9-]{0,38}[a-z0-9])?$'),
    -- The host's receipt, as it answered.
    receipt      jsonb NOT NULL,
    recorded_at  timestamptz NOT NULL DEFAULT clock_timestamp(),
    PRIMARY KEY (host_id, artifact),
    UNIQUE (template_id, host_id)
);

-- Historical redaction, slice 2 (docs/plans/historical-redaction.md): the
-- rule database and the profiles that choose from it.
--
-- A rule set is generated at `migrate` from the vendored gitleaks ruleset and
-- Hearth's own rules (redaction::rules::install), named by a revision derived
-- from those files and the generator, and never changes. The serving role
-- cannot write one (db::apply_runtime_grants).
--
-- A profile names the rules a run applies, one by one. It never changes once
-- created, except to move from draft to published to retired, and only
-- rules that apply to stored text may be named.

CREATE TABLE redaction_rule_sets (
    revision         text PRIMARY KEY CHECK (revision ~ '^[0-9a-f]{64}$'),
    generator        integer NOT NULL CHECK (generator >= 1),
    -- Where the rules came from: gitleaks release, commit and digest, the
    -- digest of Hearth's rules.
    sources          jsonb NOT NULL,
    global_allowlist jsonb NOT NULL CHECK (jsonb_typeof(global_allowlist) = 'array'),
    created_at       timestamptz NOT NULL DEFAULT clock_timestamp()
);

CREATE TABLE redaction_rules (
    revision    text NOT NULL REFERENCES redaction_rule_sets (revision) ON DELETE RESTRICT,
    rule_id     text NOT NULL CHECK (length(rule_id) BETWEEN 1 AND 200),
    source      text NOT NULL CHECK (source IN ('gitleaks', 'hearth')),
    spec        jsonb NOT NULL CHECK (jsonb_typeof(spec) = 'object'),
    -- Why the rule cannot apply to stored text (it matches file paths, its
    -- regex does not compile here); NULL when it can.
    unsupported text,
    PRIMARY KEY (revision, rule_id)
);

CREATE TRIGGER redaction_rule_sets_append_only BEFORE UPDATE OR DELETE ON redaction_rule_sets
    FOR EACH ROW EXECUTE FUNCTION threads_append_only();
CREATE TRIGGER redaction_rule_sets_no_truncate BEFORE TRUNCATE ON redaction_rule_sets
    FOR EACH STATEMENT EXECUTE FUNCTION threads_append_only();
CREATE TRIGGER redaction_rules_append_only BEFORE UPDATE OR DELETE ON redaction_rules
    FOR EACH ROW EXECUTE FUNCTION threads_append_only();
CREATE TRIGGER redaction_rules_no_truncate BEFORE TRUNCATE ON redaction_rules
    FOR EACH STATEMENT EXECUTE FUNCTION threads_append_only();

CREATE TABLE redaction_profiles (
    id              uuid PRIMARY KEY DEFAULT gen_random_uuid(),
    name            text NOT NULL CHECK (length(name) BETWEEN 1 AND 100),
    revision        text NOT NULL REFERENCES redaction_rule_sets (revision) ON DELETE RESTRICT,
    rule_ids        text[] NOT NULL CHECK (cardinality(rule_ids) >= 1),
    compiled_sha256 bytea NOT NULL CHECK (octet_length(compiled_sha256) = 32),
    status          text NOT NULL DEFAULT 'draft'
                    CHECK (status IN ('draft', 'published', 'retired')),
    -- NULL when the local admin created it.
    created_by      uuid REFERENCES users (id) ON DELETE RESTRICT,
    created_at      timestamptz NOT NULL DEFAULT clock_timestamp(),
    published_at    timestamptz,
    retired_at      timestamptz,
    CHECK ((status = 'draft') = (published_at IS NULL)),
    CHECK ((status = 'retired') = (retired_at IS NOT NULL))
);

-- Every named rule exists in the profile's rule set, once, and applies to
-- stored text.
CREATE FUNCTION redaction_profiles_rules() RETURNS trigger
LANGUAGE plpgsql AS $$
BEGIN
    IF (SELECT count(DISTINCT id) FROM unnest(NEW.rule_ids) id) <> cardinality(NEW.rule_ids) THEN
        RAISE EXCEPTION 'a redaction profile names each rule once';
    END IF;
    IF (SELECT count(*) FROM redaction_rules r
         WHERE r.revision = NEW.revision AND r.rule_id = ANY (NEW.rule_ids)
           AND r.unsupported IS NULL) <> cardinality(NEW.rule_ids) THEN
        RAISE EXCEPTION 'a redaction profile names only rules of its rule set that apply to stored text';
    END IF;
    RETURN NEW;
END
$$;

-- Created as a draft; then only draft -> published -> retired, nothing else.
CREATE FUNCTION redaction_profiles_lifecycle() RETURNS trigger
LANGUAGE plpgsql AS $$
BEGIN
    IF TG_OP = 'DELETE' THEN
        RAISE EXCEPTION 'redaction profiles are kept';
    END IF;
    IF (NEW.id, NEW.name, NEW.revision, NEW.rule_ids, NEW.compiled_sha256, NEW.created_by,
        NEW.created_at)
       IS DISTINCT FROM
       (OLD.id, OLD.name, OLD.revision, OLD.rule_ids, OLD.compiled_sha256, OLD.created_by,
        OLD.created_at) THEN
        RAISE EXCEPTION 'a redaction profile does not change once created';
    END IF;
    IF NOT ((OLD.status = 'draft' AND NEW.status = 'published' AND OLD.published_at IS NULL)
            OR (OLD.status = 'published' AND NEW.status = 'retired'
                AND NEW.published_at = OLD.published_at)) THEN
        RAISE EXCEPTION 'a redaction profile goes from draft to published to retired';
    END IF;
    RETURN NEW;
END
$$;

CREATE TRIGGER redaction_profiles_rules BEFORE INSERT ON redaction_profiles
    FOR EACH ROW EXECUTE FUNCTION redaction_profiles_rules();
CREATE TRIGGER redaction_profiles_lifecycle BEFORE UPDATE OR DELETE ON redaction_profiles
    FOR EACH ROW EXECUTE FUNCTION redaction_profiles_lifecycle();
CREATE TRIGGER redaction_profiles_no_truncate BEFORE TRUNCATE ON redaction_profiles
    FOR EACH STATEMENT EXECUTE FUNCTION threads_append_only();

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

-- Live machine usage (docs/plans/live-machine-usage.md): what each machine
-- used at the latest sample, as its host measured it, and its last 40 CPU
-- readings for a sparkline. A cache: rows are replaced in place, and nothing
-- is billed or audited from them (billing reads usage_samples).
--
-- Each host keeps the build it reports, for the console's build skew, and
-- when it was last sampled: one instance claims a host's sample per interval,
-- so instances share the sampling instead of repeating it.

ALTER TABLE hosts
    ADD COLUMN build text CHECK (build IS NULL OR length(build) BETWEEN 1 AND 100),
    ADD COLUMN usage_sampled_at timestamptz;

CREATE TABLE machine_usage (
    machine_id      uuid PRIMARY KEY REFERENCES machines (id) ON DELETE CASCADE,
    sampled_at      timestamptz NOT NULL,
    -- The host's clock at the sample, in milliseconds: rates divide by the
    -- difference between two of its own readings.
    host_ms         bigint NOT NULL CHECK (host_ms > 0),
    running         boolean NOT NULL,
    -- The VMM's CPU time and start, as the host read them; NULL when stopped
    -- or unreadable.
    cpu_ns          bigint CHECK (cpu_ns >= 0),
    process_started text CHECK (process_started IS NULL OR length(process_started) <= 40),
    -- CPU over the last interval, per mille of the machine's vCPUs; NULL on a
    -- first sample, after a restart, or while stopped.
    cpu_permille    integer CHECK (cpu_permille >= 0),
    cpu_recent      integer[] NOT NULL DEFAULT '{}' CHECK (cardinality(cpu_recent) <= 40),
    rss_bytes       bigint CHECK (rss_bytes >= 0),
    disk_used_bytes bigint CHECK (disk_used_bytes >= 0)
);

-- Curated notes (docs/plans/notes.md, phase 1): short entries people keep
-- for every thread of a team, or for every thread one person starts. A
-- thread is given its notes once, as it starts (`thread_notes`), so a note
-- added later reaches the next thread, not that one.

CREATE TABLE notes (
    id          bigserial PRIMARY KEY,
    kind        text NOT NULL CHECK (kind IN ('team', 'person')),
    team_id     uuid REFERENCES teams (id) ON DELETE RESTRICT,
    person_id   uuid REFERENCES users (id) ON DELETE RESTRICT,
    -- One line: a line break would let an entry pose as a header.
    text        text NOT NULL CHECK (length(text) BETWEEN 1 AND 300 AND text !~ '[[:cntrl:]]'),
    -- NULL for the local admin.
    created_by  uuid REFERENCES users (id) ON DELETE RESTRICT,
    created_at  timestamptz NOT NULL DEFAULT clock_timestamp(),
    removed_at  timestamptz,
    removed_by  uuid REFERENCES users (id) ON DELETE RESTRICT,
    CHECK ((kind = 'team') = (team_id IS NOT NULL)),
    CHECK ((kind = 'person') = (person_id IS NOT NULL)),
    CHECK (removed_by IS NULL OR removed_at IS NOT NULL)
);

CREATE INDEX notes_team ON notes (team_id, created_at) WHERE kind = 'team' AND removed_at IS NULL;
CREATE INDEX notes_person ON notes (person_id, created_at) WHERE kind = 'person' AND removed_at IS NULL;

-- The caps hold all of one team's, or one person's, active entries
-- together: 2,200 and 1,375 characters. One writer per owner at a time, so
-- two entries added at once cannot both fit by each seeing the other
-- missing.
CREATE FUNCTION notes_cap() RETURNS trigger
LANGUAGE plpgsql AS $$
DECLARE
    owner uuid := coalesce(NEW.team_id, NEW.person_id);
    cap integer := CASE NEW.kind WHEN 'team' THEN 2200 ELSE 1375 END;
    used integer;
BEGIN
    PERFORM pg_advisory_xact_lock(hashtextextended('hearth-notes:' || owner::text, 0));
    SELECT coalesce(sum(length(text)), 0) INTO used FROM notes
     WHERE kind = NEW.kind AND coalesce(team_id, person_id) = owner AND removed_at IS NULL;
    IF used + length(NEW.text) > cap THEN
        RAISE EXCEPTION '% notes hold at most % characters and % are used: remove one first',
            NEW.kind, cap, used USING ERRCODE = 'check_violation';
    END IF;
    RETURN NEW;
END
$$;

CREATE TRIGGER notes_cap BEFORE INSERT ON notes
    FOR EACH ROW EXECUTE FUNCTION notes_cap();

-- A note's text never changes: it is removed, once, and another added.
-- A redaction may still replace its text (redaction_permits, migration 37).
CREATE FUNCTION notes_rules() RETURNS trigger
LANGUAGE plpgsql AS $$
BEGIN
    IF OLD.removed_at IS NOT NULL THEN
        RAISE EXCEPTION 'note % was removed', OLD.id;
    END IF;
    IF (NEW.id, NEW.kind, NEW.team_id, NEW.person_id, NEW.text, NEW.created_by, NEW.created_at)
       IS DISTINCT FROM
       (OLD.id, OLD.kind, OLD.team_id, OLD.person_id, OLD.text, OLD.created_by, OLD.created_at) THEN
        RAISE EXCEPTION 'a note does not change: remove it and add another';
    END IF;
    RETURN NEW;
END
$$;

CREATE TRIGGER notes_rules BEFORE UPDATE ON notes FOR EACH ROW
    WHEN (NOT redaction_permits('notes', to_jsonb(OLD), to_jsonb(NEW)))
    EXECUTE FUNCTION notes_rules();
CREATE TRIGGER notes_no_delete BEFORE DELETE ON notes
    FOR EACH ROW EXECUTE FUNCTION threads_append_only();
CREATE TRIGGER notes_no_truncate BEFORE TRUNCATE ON notes
    FOR EACH STATEMENT EXECUTE FUNCTION threads_append_only();

-- What a thread was given as it started, written with the thread; its
-- digest is in the thread's `thread.created` event. A thread with no notes
-- has no row. The longest block (every entry one character) is under 16,000.
CREATE TABLE thread_notes (
    thread_id uuid PRIMARY KEY REFERENCES threads (id) ON DELETE RESTRICT,
    text      text NOT NULL CHECK (length(text) BETWEEN 1 AND 16000)
);

CREATE TRIGGER thread_notes_append_only BEFORE DELETE ON thread_notes
    FOR EACH ROW EXECUTE FUNCTION threads_append_only();
CREATE TRIGGER thread_notes_append_only_update BEFORE UPDATE ON thread_notes FOR EACH ROW
    WHEN (NOT redaction_permits('thread_notes', to_jsonb(OLD), to_jsonb(NEW)))
    EXECUTE FUNCTION threads_append_only();
CREATE TRIGGER thread_notes_no_truncate BEFORE TRUNCATE ON thread_notes
    FOR EACH STATEMENT EXECUTE FUNCTION threads_append_only();

-- Both hold text people wrote: historical redaction covers them.
INSERT INTO redaction_stores
    (table_name, key_columns, key_types, text_columns, text_types, thread_column)
VALUES
    ('notes', '{id}', '{bigint}', '{text}', '{text}', NULL),
    ('thread_notes', '{thread_id}', '{uuid}', '{text}', '{text}', 'thread_id');

-- Loops (docs/plans/loops.md, phase 1): one prompt, a fresh thread each
-- time, until a command on the machine passes. Each iteration is an
-- ordinary thread that knows its loop and its number; the loop moves on
-- from the routines tick once an iteration's thread has ended.

CREATE TABLE loops (
    id                 uuid PRIMARY KEY,
    team_id            uuid NOT NULL REFERENCES teams (id) ON DELETE RESTRICT,
    -- Like a routine's: the loop outlives a deleted machine.
    machine_id         uuid NOT NULL,
    started_by         uuid NOT NULL REFERENCES users (id) ON DELETE RESTRICT,
    workdir            text NOT NULL CHECK (workdir = '~' OR workdir LIKE '~/%' OR workdir LIKE '/%'),
    prompt             text NOT NULL CHECK (length(prompt) BETWEEN 1 AND 20000),
    -- Run on the machine after each iteration; exit status 0 ends the loop.
    exit               text NOT NULL CHECK (length(exit) BETWEEN 1 AND 4096),
    verify             text CHECK (verify IS NULL OR length(verify) BETWEEN 1 AND 4096),
    max_iterations     integer NOT NULL CHECK (max_iterations BETWEEN 1 AND 100),
    token_budget       bigint NOT NULL CHECK (token_budget > 0),
    no_progress_after  integer NOT NULL CHECK (no_progress_after BETWEEN 1 AND 100),
    carry_exit_output  boolean NOT NULL,
    mode               text NOT NULL CHECK (mode IN ('ask', 'auto')),
    model              text,
    state              text NOT NULL DEFAULT 'running' CHECK (state IN
                           ('running', 'paused', 'stopping', 'passed', 'exhausted', 'stalled',
                            'stopped', 'failed')),
    -- Why it paused or ended, in words.
    reason             text CHECK (reason IS NULL OR length(reason) <= 2000),
    -- A runner checking the loop's last iteration holds it until then.
    checking_until     timestamptz,
    created_at         timestamptz NOT NULL DEFAULT clock_timestamp(),
    ended_at           timestamptz,
    CHECK ((state IN ('passed', 'exhausted', 'stalled', 'stopped', 'failed')) = (ended_at IS NOT NULL))
);

CREATE INDEX loops_machine ON loops (machine_id, created_at DESC);
CREATE INDEX loops_open ON loops (id) WHERE ended_at IS NULL;

-- The only moves a loop makes, and it keeps its prompt and checks: a
-- change is a new loop. A redaction may still replace their text.
CREATE FUNCTION loops_rules() RETURNS trigger
LANGUAGE plpgsql AS $$
BEGIN
    IF (NEW.id, NEW.team_id, NEW.machine_id, NEW.started_by, NEW.workdir, NEW.prompt, NEW.exit,
        NEW.verify, NEW.max_iterations, NEW.token_budget, NEW.no_progress_after,
        NEW.carry_exit_output, NEW.mode, NEW.model, NEW.created_at)
       IS DISTINCT FROM
       (OLD.id, OLD.team_id, OLD.machine_id, OLD.started_by, OLD.workdir, OLD.prompt, OLD.exit,
        OLD.verify, OLD.max_iterations, OLD.token_budget, OLD.no_progress_after,
        OLD.carry_exit_output, OLD.mode, OLD.model, OLD.created_at) THEN
        RAISE EXCEPTION 'a loop keeps its prompt and checks: start another loop';
    END IF;
    IF NEW.state IS DISTINCT FROM OLD.state AND NOT (
        (OLD.state = 'running' AND NEW.state IN
            ('paused', 'stopping', 'passed', 'exhausted', 'stalled', 'stopped', 'failed'))
     OR (OLD.state = 'paused' AND NEW.state IN ('running', 'stopping', 'passed', 'stopped', 'failed'))
     OR (OLD.state = 'stopping' AND NEW.state IN ('passed', 'stopped', 'failed'))) THEN
        RAISE EXCEPTION 'a loop does not go from % to %', OLD.state, NEW.state;
    END IF;
    IF OLD.ended_at IS NOT NULL AND NEW.ended_at IS DISTINCT FROM OLD.ended_at THEN
        RAISE EXCEPTION 'loop % has ended', OLD.id;
    END IF;
    RETURN NEW;
END
$$;

CREATE TRIGGER loops_rules BEFORE UPDATE ON loops FOR EACH ROW
    WHEN (NOT redaction_permits('loops', to_jsonb(OLD), to_jsonb(NEW)))
    EXECUTE FUNCTION loops_rules();
CREATE TRIGGER loops_no_delete BEFORE DELETE ON loops
    FOR EACH ROW EXECUTE FUNCTION threads_append_only();
CREATE TRIGGER loops_no_truncate BEFORE TRUNCATE ON loops
    FOR EACH STATEMENT EXECUTE FUNCTION threads_append_only();

-- An iteration's thread: it knows its loop and its number, both fixed. Two
-- runners can never start the same iteration twice.
ALTER TABLE threads ADD COLUMN loop_id uuid REFERENCES loops (id) ON DELETE RESTRICT;
ALTER TABLE threads ADD COLUMN loop_iteration integer;
ALTER TABLE threads ADD CONSTRAINT threads_loop_shape CHECK (
    (loop_id IS NULL) = (loop_iteration IS NULL)
    AND (loop_id IS NULL OR (loop_iteration >= 1 AND parent_thread_id IS NULL
                             AND predecessor_thread_id IS NULL)));
CREATE UNIQUE INDEX threads_loop_iteration ON threads (loop_id, loop_iteration)
    WHERE loop_id IS NOT NULL;

CREATE OR REPLACE FUNCTION hearth_immutable_provider_binding() RETURNS trigger LANGUAGE plpgsql AS $$
BEGIN
    IF NEW.provider IS DISTINCT FROM OLD.provider
       OR NEW.provider_binding IS DISTINCT FROM OLD.provider_binding
       OR NEW.model IS DISTINCT FROM OLD.model THEN
        RAISE EXCEPTION 'thread provider binding and model route are immutable; create a new thread';
    END IF;
    IF NEW.predecessor_thread_id IS DISTINCT FROM OLD.predecessor_thread_id THEN
        RAISE EXCEPTION 'a thread''s predecessor is fixed when the thread is created';
    END IF;
    IF (NEW.loop_id, NEW.loop_iteration) IS DISTINCT FROM (OLD.loop_id, OLD.loop_iteration) THEN
        RAISE EXCEPTION 'a thread''s loop is fixed when the thread is created';
    END IF;
    RETURN NEW;
END;
$$;

-- What each iteration came to, written once, after its thread ended and
-- the exit check ran.
CREATE TABLE loop_iterations (
    loop_id      uuid NOT NULL REFERENCES loops (id) ON DELETE RESTRICT,
    number       integer NOT NULL CHECK (number >= 1),
    thread_id    uuid NOT NULL UNIQUE REFERENCES threads (id) ON DELETE RESTRICT,
    -- The thread's state when it ended.
    outcome      text NOT NULL,
    -- NULL when the check was cut off or killed.
    exit_status  integer,
    -- The first 2,000 characters of the check's output.
    output       text NOT NULL CHECK (length(output) <= 2000),
    tokens       bigint NOT NULL CHECK (tokens >= 0),
    -- SHA-256 of the workdir's state: equal digests mean no progress.
    digest       text NOT NULL CHECK (digest ~ '^[0-9a-f]{64}$'),
    started_at   timestamptz NOT NULL,
    ended_at     timestamptz NOT NULL DEFAULT clock_timestamp(),
    PRIMARY KEY (loop_id, number)
);

CREATE TRIGGER loop_iterations_append_only BEFORE DELETE ON loop_iterations
    FOR EACH ROW EXECUTE FUNCTION threads_append_only();
CREATE TRIGGER loop_iterations_append_only_update BEFORE UPDATE ON loop_iterations FOR EACH ROW
    WHEN (NOT redaction_permits('loop_iterations', to_jsonb(OLD), to_jsonb(NEW)))
    EXECUTE FUNCTION threads_append_only();
CREATE TRIGGER loop_iterations_no_truncate BEFORE TRUNCATE ON loop_iterations
    FOR EACH STATEMENT EXECUTE FUNCTION threads_append_only();

-- A loop's prompt and checks, why it ended, and the checks' output are
-- text: historical redaction covers them. Iteration threads are threads.
INSERT INTO redaction_stores
    (table_name, key_columns, key_types, text_columns, text_types, thread_column)
VALUES
    ('loops', '{id}', '{uuid}', '{prompt,exit,verify,reason}', '{text,text,text,text}', NULL),
    ('loop_iterations', '{loop_id,number}', '{uuid,integer}', '{output}', '{text}', 'thread_id');

-- The eval harness, phase 2 (docs/plans/eval-harness.md): suites of cases a
-- team keeps, runs that compare a candidate configuration with the baseline
-- on them, and each run's results.
--
-- A case names a decision point and holds no thread text: its input is
-- rebuilt from the journal for each run. Its grader and tested replies are
-- text people write, and so are a run's overrides: historical redaction
-- covers them. Results hold reason codes, never a reply's text.

CREATE TABLE eval_suites (
    id         uuid PRIMARY KEY,
    team_id    uuid NOT NULL REFERENCES teams (id) ON DELETE RESTRICT,
    name       text NOT NULL CHECK (name ~ '^[a-z][a-z0-9-]{0,39}$'),
    -- Bumped by every change to its cases: a verdict names the version it
    -- was reached on.
    version    integer NOT NULL DEFAULT 1 CHECK (version >= 1),
    -- Random per suite: which side of the split each chain falls on.
    split_salt bytea NOT NULL CHECK (octet_length(split_salt) = 16),
    created_by uuid NOT NULL REFERENCES users (id) ON DELETE RESTRICT,
    created_at timestamptz NOT NULL DEFAULT clock_timestamp(),
    UNIQUE (team_id, name)
);

CREATE TABLE eval_cases (
    id         bigserial PRIMARY KEY,
    suite_id   uuid NOT NULL REFERENCES eval_suites (id) ON DELETE RESTRICT,
    name       text NOT NULL CHECK (length(name) BETWEEN 1 AND 100 AND name !~ '[[:cntrl:]]'),
    thread_id  uuid NOT NULL REFERENCES threads (id) ON DELETE RESTRICT,
    turn_seq   bigint NOT NULL CHECK (turn_seq > 0),
    step       integer NOT NULL CHECK (step >= 0),
    split      text NOT NULL CHECK (split IN ('dev', 'held_out')),
    must_pass  boolean NOT NULL,
    grader     jsonb NOT NULL
               CHECK (jsonb_typeof(grader) = 'object' AND octet_length(grader::text) <= 20000),
    replies    jsonb NOT NULL
               CHECK (jsonb_typeof(replies) = 'object' AND octet_length(replies::text) <= 100000),
    added_by   uuid NOT NULL REFERENCES users (id) ON DELETE RESTRICT,
    added_at   timestamptz NOT NULL DEFAULT clock_timestamp(),
    removed_at timestamptz,
    removed_by uuid REFERENCES users (id) ON DELETE RESTRICT,
    CHECK ((removed_by IS NULL) = (removed_at IS NULL))
);

CREATE UNIQUE INDEX eval_cases_name ON eval_cases (suite_id, name) WHERE removed_at IS NULL;
CREATE UNIQUE INDEX eval_cases_point ON eval_cases (suite_id, thread_id, turn_seq, step)
    WHERE removed_at IS NULL;

-- A case does not change: it is removed, once, and another added. A
-- redaction may still replace its grader and replies (migration 37).
CREATE FUNCTION eval_cases_rules() RETURNS trigger
LANGUAGE plpgsql AS $$
BEGIN
    IF OLD.removed_at IS NOT NULL THEN
        RAISE EXCEPTION 'eval case % was removed', OLD.id;
    END IF;
    IF (NEW.id, NEW.suite_id, NEW.name, NEW.thread_id, NEW.turn_seq, NEW.step, NEW.split,
        NEW.must_pass, NEW.grader, NEW.replies, NEW.added_by, NEW.added_at)
       IS DISTINCT FROM
       (OLD.id, OLD.suite_id, OLD.name, OLD.thread_id, OLD.turn_seq, OLD.step, OLD.split,
        OLD.must_pass, OLD.grader, OLD.replies, OLD.added_by, OLD.added_at) THEN
        RAISE EXCEPTION 'an eval case does not change: remove it and add another';
    END IF;
    RETURN NEW;
END
$$;

CREATE TRIGGER eval_cases_rules BEFORE UPDATE ON eval_cases FOR EACH ROW
    WHEN (NOT redaction_permits('eval_cases', to_jsonb(OLD), to_jsonb(NEW)))
    EXECUTE FUNCTION eval_cases_rules();
CREATE TRIGGER eval_cases_no_delete BEFORE DELETE ON eval_cases
    FOR EACH ROW EXECUTE FUNCTION threads_append_only();
CREATE TRIGGER eval_cases_no_truncate BEFORE TRUNCATE ON eval_cases
    FOR EACH STATEMENT EXECUTE FUNCTION threads_append_only();

CREATE TABLE eval_runs (
    id              uuid PRIMARY KEY,
    suite_id        uuid NOT NULL REFERENCES eval_suites (id) ON DELETE RESTRICT,
    suite_version   integer NOT NULL,
    -- The cases it runs, fixed when it starts, and their digest.
    case_ids        bigint[] NOT NULL CHECK (cardinality(case_ids) BETWEEN 1 AND 1000),
    case_set        text NOT NULL,
    baseline        text NOT NULL,
    candidate       text NOT NULL,
    overrides       jsonb NOT NULL CHECK (octet_length(overrides::text) <= 200000),
    -- The configured model's name, and a digest of its kind, URL and id.
    model           text NOT NULL,
    binding         text NOT NULL,
    grader_version  integer NOT NULL,
    repeats         integer NOT NULL CHECK (repeats BETWEEN 1 AND 10),
    mode            text NOT NULL CHECK (mode IN ('improve', 'hold')),
    budget_tokens   bigint NOT NULL CHECK (budget_tokens > 0),
    estimate_tokens bigint NOT NULL CHECK (estimate_tokens >= 0),
    started_by      uuid NOT NULL REFERENCES users (id) ON DELETE RESTRICT,
    state           text NOT NULL DEFAULT 'queued'
                    CHECK (state IN ('queued', 'running', 'passed', 'failed', 'stopped')),
    lease_owner     text,
    lease_expires_at timestamptz,
    verdict         jsonb,
    reason          text CHECK (reason IS NULL OR length(reason) <= 2000),
    created_at      timestamptz NOT NULL DEFAULT clock_timestamp(),
    finished_at     timestamptz,
    CHECK ((state IN ('passed', 'failed', 'stopped')) = (finished_at IS NOT NULL))
);

CREATE INDEX eval_runs_open ON eval_runs (created_at) WHERE state IN ('queued', 'running');
CREATE INDEX eval_runs_suite ON eval_runs (suite_id, created_at);

CREATE TABLE eval_results (
    run_id     uuid NOT NULL REFERENCES eval_runs (id) ON DELETE RESTRICT,
    case_id    bigint NOT NULL REFERENCES eval_cases (id) ON DELETE RESTRICT,
    arm        text NOT NULL CHECK (arm IN ('baseline', 'replica', 'candidate')),
    repeat     integer NOT NULL CHECK (repeat >= 0),
    -- NULL: the provider failed twice, so the call has no verdict.
    pass       boolean,
    reason     text CHECK (reason IS NULL OR length(reason) <= 500),
    model_call bigint REFERENCES model_calls (id) ON DELETE RESTRICT,
    PRIMARY KEY (run_id, case_id, arm, repeat)
);

CREATE TRIGGER eval_results_append_only BEFORE UPDATE OR DELETE ON eval_results
    FOR EACH ROW EXECUTE FUNCTION threads_append_only();
CREATE TRIGGER eval_results_no_truncate BEFORE TRUNCATE ON eval_results
    FOR EACH STATEMENT EXECUTE FUNCTION threads_append_only();

-- An eval run's model calls are on the ledger, against the case's thread
-- and the person who started the run.
ALTER TABLE model_calls DROP CONSTRAINT model_calls_purpose_check;
ALTER TABLE model_calls ADD CONSTRAINT model_calls_purpose_check
    CHECK (purpose IN ('turn', 'compress', 'gateway', 'eval'));

INSERT INTO redaction_stores
    (table_name, key_columns, key_types, text_columns, text_types, thread_column)
VALUES
    ('eval_cases', '{id}', '{bigint}', '{grader,replies}', '{jsonb,jsonb}', 'thread_id'),
    ('eval_runs', '{id}', '{uuid}', '{overrides}', '{jsonb}', NULL);

-- Curated notes, phase 2 (docs/plans/notes.md): an agent proposes a note
-- with the `note` tool, and a person accepts or declines it. A proposal is
-- never part of a prompt: only an accepted note is, and only in threads
-- started after it was accepted.

CREATE TABLE note_proposals (
    id          bigserial PRIMARY KEY,
    kind        text NOT NULL CHECK (kind IN ('team', 'person')),
    -- The team of the thread that proposed it; for a person's note, also
    -- whose notes it is about.
    team_id     uuid NOT NULL REFERENCES teams (id) ON DELETE RESTRICT,
    person_id   uuid REFERENCES users (id) ON DELETE RESTRICT,
    op          text NOT NULL CHECK (op IN ('add', 'replace', 'remove')),
    -- The entry a replace or remove is about.
    target_id   bigint REFERENCES notes (id) ON DELETE RESTRICT,
    -- The entry an add or replace proposes, as the agent wrote it.
    text        text CHECK (text IS NULL OR (length(text) BETWEEN 1 AND 300 AND text !~ '[[:cntrl:]]')),
    -- Where it came from: the thread, the tool call, and the reply that
    -- made the call.
    thread_id   uuid NOT NULL REFERENCES threads (id) ON DELETE RESTRICT,
    call_id     text NOT NULL,
    seq         bigint NOT NULL,
    proposed_at timestamptz NOT NULL DEFAULT clock_timestamp(),
    state       text NOT NULL DEFAULT 'proposed' CHECK (state IN ('proposed', 'accepted', 'declined')),
    decided_by  uuid REFERENCES users (id) ON DELETE RESTRICT,
    decided_at  timestamptz,
    -- The entry accepting it added (an add or a replace).
    note_id     bigint REFERENCES notes (id) ON DELETE RESTRICT,
    UNIQUE (thread_id, call_id),
    CHECK ((kind = 'person') = (person_id IS NOT NULL)),
    CHECK ((op = 'add') = (target_id IS NULL)),
    CHECK ((op = 'remove') = (text IS NULL)),
    CHECK ((state = 'proposed') = (decided_at IS NULL)),
    CHECK (note_id IS NULL OR (state = 'accepted' AND op <> 'remove'))
);

CREATE INDEX note_proposals_open ON note_proposals (team_id, kind, proposed_at)
    WHERE state = 'proposed';
CREATE INDEX note_proposals_thread ON note_proposals (thread_id);

-- A proposal is decided once: proposed, then accepted or declined, and
-- nothing about it changes but that. A redaction may still replace its text.
CREATE FUNCTION note_proposals_decide_once() RETURNS trigger
LANGUAGE plpgsql AS $$
BEGIN
    IF OLD.state <> 'proposed' THEN
        RAISE EXCEPTION 'proposal % was % already', OLD.id, OLD.state;
    END IF;
    IF NEW.state NOT IN ('accepted', 'declined') THEN
        RAISE EXCEPTION 'a proposal is accepted or declined';
    END IF;
    IF (NEW.id, NEW.kind, NEW.team_id, NEW.person_id, NEW.op, NEW.target_id, NEW.text,
        NEW.thread_id, NEW.call_id, NEW.seq, NEW.proposed_at)
       IS DISTINCT FROM
       (OLD.id, OLD.kind, OLD.team_id, OLD.person_id, OLD.op, OLD.target_id, OLD.text,
        OLD.thread_id, OLD.call_id, OLD.seq, OLD.proposed_at) THEN
        RAISE EXCEPTION 'a proposal does not change: accept or decline it';
    END IF;
    RETURN NEW;
END
$$;

CREATE TRIGGER note_proposals_decide_once BEFORE UPDATE ON note_proposals FOR EACH ROW
    WHEN (NOT redaction_permits('note_proposals', to_jsonb(OLD), to_jsonb(NEW)))
    EXECUTE FUNCTION note_proposals_decide_once();
CREATE TRIGGER note_proposals_no_delete BEFORE DELETE ON note_proposals
    FOR EACH ROW EXECUTE FUNCTION threads_append_only();
CREATE TRIGGER note_proposals_no_truncate BEFORE TRUNCATE ON note_proposals
    FOR EACH STATEMENT EXECUTE FUNCTION threads_append_only();

-- The people who may decide a proposal hear of it in their inbox.
ALTER TABLE notifications DROP CONSTRAINT notifications_kind_check;
ALTER TABLE notifications ADD CONSTRAINT notifications_kind_check CHECK (kind IN (
    'approval', 'budget', 'failed', 'access', 'done', 'ask_failed', 'routine_paused',
    'team_note_proposal', 'person_note_proposal'));

-- What an agent wrote: historical redaction covers it, with its thread.
INSERT INTO redaction_stores
    (table_name, key_columns, key_types, text_columns, text_types, thread_column)
VALUES
    ('note_proposals', '{id}', '{bigint}', '{text}', '{text}', 'thread_id');

-- The eval gate on team notes (docs/plans/notes.md, phase 3, and
-- docs/plans/eval-harness.md): how each team note was judged when it was
-- added. A team keeping eval suites with cases needs a passing `hold` run
-- whose candidate adds the note's text; the note keeps that run. A team with
-- none adds the note unevaluated. Person notes are not judged.
--
-- Team notes added before this migration have neither: they were never
-- judged, and are shown as unevaluated.

ALTER TABLE notes
    ADD COLUMN evaluated text CHECK (evaluated IN ('verdict', 'unevaluated')),
    ADD COLUMN eval_run uuid REFERENCES eval_runs (id) ON DELETE RESTRICT,
    ADD CONSTRAINT notes_evaluated_team CHECK (kind = 'team' OR evaluated IS NULL),
    ADD CONSTRAINT notes_evaluated_run CHECK ((evaluated = 'verdict') = (eval_run IS NOT NULL));

-- How a note was judged is part of what does not change.
CREATE OR REPLACE FUNCTION notes_rules() RETURNS trigger
LANGUAGE plpgsql AS $$
BEGIN
    IF OLD.removed_at IS NOT NULL THEN
        RAISE EXCEPTION 'note % was removed', OLD.id;
    END IF;
    IF (NEW.id, NEW.kind, NEW.team_id, NEW.person_id, NEW.text, NEW.created_by, NEW.created_at,
        NEW.evaluated, NEW.eval_run)
       IS DISTINCT FROM
       (OLD.id, OLD.kind, OLD.team_id, OLD.person_id, OLD.text, OLD.created_by, OLD.created_at,
        OLD.evaluated, OLD.eval_run) THEN
        RAISE EXCEPTION 'a note does not change: remove it and add another';
    END IF;
    RETURN NEW;
END
$$;

-- Skills (docs/plans/skills.md, phases 1 and 2): a team's procedures for a
-- kind of task, kept as versions people write. A version is published only
-- with a passing `improve` eval run whose candidate adds it, and a thread is
-- given the team's published index once, as it starts: the index joins its
-- frozen notes block (`thread_notes`) and `thread_skills` names the versions.

CREATE TABLE skills (
    id            uuid PRIMARY KEY,
    team_id       uuid NOT NULL REFERENCES teams (id) ON DELETE RESTRICT,
    -- Agent Skills' name rule: lower case, digits and single hyphens.
    name          text NOT NULL CHECK (length(name) <= 64 AND name ~ '^[a-z0-9]+(-[a-z0-9]+)*$'),
    version       integer NOT NULL CHECK (version >= 1),
    -- One line, saying when to use it: the index shows it to every thread.
    description   text NOT NULL CHECK (length(description) BETWEEN 1 AND 200 AND description !~ '[[:cntrl:]]'),
    body          text NOT NULL CHECK (length(body) BETWEEN 1 AND 20000),
    state         text NOT NULL DEFAULT 'draft' CHECK (state IN ('draft', 'published', 'retired')),
    -- NULL for the local admin.
    created_by    uuid REFERENCES users (id) ON DELETE RESTRICT,
    created_at    timestamptz NOT NULL DEFAULT clock_timestamp(),
    -- The passing `improve` run it was published on, and that run's candidate
    -- digest, which the control plane computed from this version's text.
    eval_run      uuid REFERENCES eval_runs (id) ON DELETE RESTRICT,
    eval_candidate text,
    published_at  timestamptz,
    published_by  uuid REFERENCES users (id) ON DELETE RESTRICT,
    retired_at    timestamptz,
    retired_by    uuid REFERENCES users (id) ON DELETE RESTRICT,
    UNIQUE (team_id, name, version),
    CHECK (state <> 'draft' OR (eval_run IS NULL AND published_at IS NULL AND retired_at IS NULL)),
    CHECK (state <> 'published' OR (eval_run IS NOT NULL AND eval_candidate IS NOT NULL
                                     AND published_at IS NOT NULL AND retired_at IS NULL)),
    CHECK (state <> 'retired' OR retired_at IS NOT NULL),
    CHECK ((eval_run IS NULL) = (eval_candidate IS NULL)),
    CHECK (published_by IS NULL OR published_at IS NOT NULL),
    CHECK (retired_by IS NULL OR retired_at IS NOT NULL)
);

-- One published version per team and name: publishing retires the one before.
CREATE UNIQUE INDEX skills_one_published ON skills (team_id, name) WHERE state = 'published';
CREATE INDEX skills_team ON skills (team_id, name, version);

-- A version's text never changes, and it moves only forward: draft ->
-- published -> retired, or draft -> retired. Publishing needs a passing
-- `improve` run of one of the same team's suites, whose candidate is the
-- digest recorded beside it.
CREATE FUNCTION skills_rules() RETURNS trigger
LANGUAGE plpgsql AS $$
DECLARE
    run record;
BEGIN
    IF (NEW.id, NEW.team_id, NEW.name, NEW.version, NEW.description, NEW.body,
        NEW.created_by, NEW.created_at)
       IS DISTINCT FROM
       (OLD.id, OLD.team_id, OLD.name, OLD.version, OLD.description, OLD.body,
        OLD.created_by, OLD.created_at) THEN
        RAISE EXCEPTION 'a skill version does not change: write a new version';
    END IF;
    IF OLD.state = 'retired' THEN
        RAISE EXCEPTION 'skill version % was retired', OLD.id;
    END IF;
    IF NEW.state = OLD.state THEN
        IF (NEW.eval_run, NEW.eval_candidate, NEW.published_at, NEW.published_by,
            NEW.retired_at, NEW.retired_by)
           IS DISTINCT FROM
           (OLD.eval_run, OLD.eval_candidate, OLD.published_at, OLD.published_by,
            OLD.retired_at, OLD.retired_by) THEN
            RAISE EXCEPTION 'a skill version changes only by being published or retired';
        END IF;
        RETURN NEW;
    END IF;
    IF NEW.state = 'published' THEN
        IF OLD.state <> 'draft' THEN
            RAISE EXCEPTION 'only a draft is published';
        END IF;
        SELECT r.state, r.mode, r.candidate, s.team_id INTO run
          FROM eval_runs r JOIN eval_suites s ON s.id = r.suite_id
         WHERE r.id = NEW.eval_run;
        IF NOT FOUND OR run.state <> 'passed' OR run.mode <> 'improve'
           OR run.team_id <> NEW.team_id OR run.candidate <> NEW.eval_candidate THEN
            RAISE EXCEPTION 'a skill is published only on a passing improve run of its team''s suite, for this version'
                USING ERRCODE = 'check_violation';
        END IF;
    ELSIF NEW.state = 'retired' THEN
        IF (NEW.eval_run, NEW.eval_candidate, NEW.published_at, NEW.published_by)
           IS DISTINCT FROM
           (OLD.eval_run, OLD.eval_candidate, OLD.published_at, OLD.published_by) THEN
            RAISE EXCEPTION 'retiring a skill keeps how it was published';
        END IF;
    ELSE
        RAISE EXCEPTION 'a skill version does not go back to draft';
    END IF;
    RETURN NEW;
END
$$;

-- Named to fire before `skills_upon_redaction_retire` (triggers fire in name
-- order): a redaction changes only text, so this one stands aside for it.
CREATE TRIGGER skills_rules BEFORE UPDATE ON skills FOR EACH ROW
    WHEN (NOT redaction_permits('skills', to_jsonb(OLD), to_jsonb(NEW)))
    EXECUTE FUNCTION skills_rules();

-- A published version's digest is in the verdict it was published on, so its
-- text is never changed in place: a redaction of it retires it in the same
-- statement. A person writes the replacement.
CREATE FUNCTION skills_redaction_retires() RETURNS trigger
LANGUAGE plpgsql AS $$
BEGIN
    IF OLD.state = 'published' THEN
        NEW.state := 'retired';
        NEW.retired_at := clock_timestamp();
        NEW.retired_by := NULL;
    END IF;
    RETURN NEW;
END
$$;

CREATE TRIGGER skills_upon_redaction_retire BEFORE UPDATE ON skills FOR EACH ROW
    WHEN (redaction_permits('skills', to_jsonb(OLD), to_jsonb(NEW)))
    EXECUTE FUNCTION skills_redaction_retires();
CREATE TRIGGER skills_no_delete BEFORE DELETE ON skills
    FOR EACH ROW EXECUTE FUNCTION threads_append_only();
CREATE TRIGGER skills_no_truncate BEFORE TRUNCATE ON skills
    FOR EACH STATEMENT EXECUTE FUNCTION threads_append_only();

-- The versions a thread's index named, written once with the thread.
CREATE TABLE thread_skills (
    thread_id uuid NOT NULL REFERENCES threads (id) ON DELETE RESTRICT,
    skill_id  uuid NOT NULL REFERENCES skills (id) ON DELETE RESTRICT,
    PRIMARY KEY (thread_id, skill_id)
);

CREATE TRIGGER thread_skills_no_update BEFORE UPDATE ON thread_skills
    FOR EACH ROW EXECUTE FUNCTION threads_append_only();
CREATE TRIGGER thread_skills_no_delete BEFORE DELETE ON thread_skills
    FOR EACH ROW EXECUTE FUNCTION threads_append_only();
CREATE TRIGGER thread_skills_no_truncate BEFORE TRUNCATE ON thread_skills
    FOR EACH STATEMENT EXECUTE FUNCTION threads_append_only();

-- The frozen block now holds the skill index (at most 3,000 characters and
-- its header) after the notes.
ALTER TABLE thread_notes DROP CONSTRAINT thread_notes_text_check,
    ADD CONSTRAINT thread_notes_text_check CHECK (length(text) BETWEEN 1 AND 19500);

-- Descriptions and bodies are text people wrote about threads: historical
-- redaction covers them. Names are identifiers, kept as they are.
INSERT INTO redaction_stores
    (table_name, key_columns, key_types, text_columns, text_types, thread_column)
VALUES
    ('skills', '{id}', '{uuid}', '{description,body}', '{text,text}', NULL);

-- People write tasks too (docs/plans/tasks-surface.md TS-D1): a task is
-- created by a thread or by a person, and a closed task was closed by one of
-- them. Its text and links still never change, and it stays closed.

ALTER TABLE machine_tasks
    ADD COLUMN created_by_user uuid REFERENCES users(id) ON DELETE RESTRICT,
    ADD COLUMN closed_by_user uuid REFERENCES users(id) ON DELETE RESTRICT,
    ADD CONSTRAINT machine_tasks_one_creator
        CHECK ((created_by_thread IS NULL) <> (created_by_user IS NULL)),
    ADD CONSTRAINT machine_tasks_one_closer
        CHECK (CASE WHEN status = 'open'
                    THEN closed_by_thread IS NULL AND closed_by_user IS NULL
                    ELSE (closed_by_thread IS NULL) <> (closed_by_user IS NULL)
               END);

-- `created_by_user` joins what never changes. `closed_by_user` is set once,
-- when the task closes; a closed task refuses every change after that.
CREATE OR REPLACE FUNCTION machine_tasks_rules() RETURNS trigger
LANGUAGE plpgsql AS $$
BEGIN
    IF (NEW.id, NEW.machine_id, NEW.team_id, NEW.title, NEW.detail, NEW.parent_id,
        NEW.created_by_thread, NEW.created_by_user, NEW.created_at)
       IS DISTINCT FROM
       (OLD.id, OLD.machine_id, OLD.team_id, OLD.title, OLD.detail, OLD.parent_id,
        OLD.created_by_thread, OLD.created_by_user, OLD.created_at) THEN
        RAISE EXCEPTION 'a task only changes its claim and status';
    END IF;
    IF OLD.status <> 'open' THEN
        RAISE EXCEPTION 'task % is closed', OLD.id;
    END IF;
    RETURN NEW;
END
$$;

-- Verifying a gateway grant takes its row FOR SHARE and revoking it takes the
-- row FOR UPDATE, so that a revocation cannot slip between a verifier's checks.
-- A locking read needs UPDATE on the table, which the serving role does not
-- hold here: native_gateway_grants is append-only, and db::apply_runtime_grants
-- takes UPDATE back from every table an append-only trigger guards. This
-- function takes the lock as the owner and writes nothing; the serving role
-- still cannot update a grant.
CREATE FUNCTION native_gateway_grant_lock(p_jti uuid, p_exclusive boolean)
RETURNS SETOF native_gateway_grants
LANGUAGE plpgsql SECURITY DEFINER SET search_path = public, pg_temp AS $$
BEGIN
    IF p_exclusive THEN
        RETURN QUERY SELECT * FROM native_gateway_grants WHERE jti = p_jti FOR UPDATE;
    ELSE
        RETURN QUERY SELECT * FROM native_gateway_grants WHERE jti = p_jti FOR SHARE;
    END IF;
END
$$;

-- Only the serving role may call it (db::apply_runtime_grants grants it).
REVOKE ALL ON FUNCTION native_gateway_grant_lock(uuid, boolean) FROM PUBLIC;

-- Recovery may abandon a call before its original owner can persist an already
-- received response. Keep that terminal row immutable and append measured usage
-- to the existing integrity-chained journal. One call can be observed only once.
CREATE UNIQUE INDEX thread_events_late_model_usage
    ON thread_events (((payload->>'model_call')::bigint))
    WHERE kind = 'model.usage_observed';

CREATE FUNCTION late_model_usage_valid() RETURNS trigger
LANGUAGE plpgsql AS $$
DECLARE
    c model_calls;
    field text;
    measured jsonb;
BEGIN
    IF TG_OP = 'UPDATE' THEN
        IF OLD.kind = 'model.usage_observed' OR NEW.kind = 'model.usage_observed' THEN
            RAISE EXCEPTION 'late model usage is immutable';
        END IF;
        RETURN NEW;
    END IF;
    IF NEW.kind <> 'model.usage_observed' THEN RETURN NEW; END IF;
    SELECT * INTO c FROM model_calls WHERE id = (NEW.payload->>'model_call')::bigint;
    IF c.id IS NULL OR c.thread_id <> NEW.thread_id OR c.outcome IS DISTINCT FROM 'abandoned'
       OR c.purpose NOT IN ('turn', 'compress') OR NEW.actor_kind <> 'system'
       OR c.input_tokens IS NOT NULL OR c.output_tokens IS NOT NULL
       OR c.cache_read_tokens IS NOT NULL OR c.cache_write_tokens IS NOT NULL
       OR c.cost_micros IS NOT NULL THEN
        RAISE EXCEPTION 'late usage must identify an abandoned, unmeasured model call';
    END IF;
    measured := NEW.payload->'usage';
    IF jsonb_typeof(NEW.payload->'model_call') IS DISTINCT FROM 'number'
       OR NEW.payload - 'model_call' - 'usage' <> '{}'::jsonb
       OR jsonb_typeof(measured) IS DISTINCT FROM 'object'
       OR measured - 'total_tokens' - 'input_tokens' - 'output_tokens'
                   - 'cache_read_tokens' - 'cache_write_tokens' - 'cost_micros' <> '{}'::jsonb
       OR jsonb_typeof(measured->'total_tokens') IS DISTINCT FROM 'number'
       OR (measured->>'total_tokens')::bigint < 0 THEN
        RAISE EXCEPTION 'late usage requires numeric measurements only';
    END IF;
    FOREACH field IN ARRAY ARRAY['input_tokens', 'output_tokens', 'cache_read_tokens', 'cache_write_tokens', 'cost_micros'] LOOP
        IF NOT (measured ? field) OR (measured->field <> 'null'::jsonb AND
           (jsonb_typeof(measured->field) <> 'number' OR (measured->>field)::bigint < 0)) THEN
            RAISE EXCEPTION 'invalid late usage measurement %', field;
        END IF;
    END LOOP;
    RETURN NEW;
END $$;
CREATE TRIGGER late_model_usage_valid BEFORE INSERT OR UPDATE ON thread_events
    FOR EACH ROW EXECUTE FUNCTION late_model_usage_valid();

-- The original outcome, attribution and settlement time stay authoritative.
-- Readers see late measured cost/tokens without counting another model attempt.
CREATE VIEW model_calls_accounted AS
SELECT c.id, c.started_at, c.finished_at, c.thread_id, c.team_id, c.machine_id,
       c.user_id, c.purpose, c.model, c.owner, c.outcome,
       coalesce(c.input_tokens, (e.payload->'usage'->>'input_tokens')::bigint) AS input_tokens,
       coalesce(c.output_tokens, (e.payload->'usage'->>'output_tokens')::bigint) AS output_tokens,
       coalesce(c.cache_read_tokens, (e.payload->'usage'->>'cache_read_tokens')::bigint) AS cache_read_tokens,
       coalesce(c.cache_write_tokens, (e.payload->'usage'->>'cache_write_tokens')::bigint) AS cache_write_tokens,
       coalesce(c.cost_micros, (e.payload->'usage'->>'cost_micros')::bigint) AS cost_micros,
       c.error
FROM model_calls c LEFT JOIN thread_events e
  ON e.kind = 'model.usage_observed' AND e.thread_id = c.thread_id
 AND CASE WHEN e.kind = 'model.usage_observed' THEN (e.payload->>'model_call')::bigint END = c.id;

-- No legacy written roster has an unprivileged-v1 receipt. Even accounts
-- without a recorded sudo grant may retain inherited privileged groups or
-- unrestricted login/operator policy. Quarantine all previously written
-- accounts, plus historical privilege changes even if never written.
-- Only an explicit machine owner can release them by stopping the guest and
-- requesting a full audited unprivileged account rewrite.
ALTER TABLE machine_accounts
    ADD COLUMN reprovision_required boolean NOT NULL DEFAULT false;

UPDATE machine_accounts
   SET reprovision_required = true,
       last_written_at = NULL,
       locked_at = COALESCE(locked_at, clock_timestamp())
 WHERE last_written_at IS NOT NULL OR sudo OR sudo_changed_at IS NOT NULL;

ALTER TABLE machine_accounts
    DROP COLUMN sudo,
    DROP COLUMN sudo_changed_at,
    DROP COLUMN sudo_changed_by;

-- Canonical machine identity is separate from disposable execution.
CREATE TABLE fleet_runs (
 id uuid PRIMARY KEY, coordinator uuid NOT NULL REFERENCES threads(id),
 team_id uuid NOT NULL REFERENCES teams(id), machine_id uuid NOT NULL,
 started_by uuid NOT NULL REFERENCES users(id),
 repo text NOT NULL CHECK(repo LIKE '/%' AND length(repo)<=4096),
 target_ref text NOT NULL CHECK(target_ref LIKE 'refs/heads/%'),
 verify jsonb NOT NULL CHECK(jsonb_typeof(verify)='array' AND jsonb_array_length(verify)>0),
 max_parallel integer NOT NULL CHECK(max_parallel BETWEEN 1 AND 4),
 max_attempts integer NOT NULL CHECK(max_attempts BETWEEN 1 AND 10),
 timeout_secs integer NOT NULL CHECK(timeout_secs BETWEEN 1 AND 86400),
 state text NOT NULL DEFAULT 'active' CHECK(state IN ('active','cancelled','completed')),
 created_at timestamptz NOT NULL DEFAULT clock_timestamp()
);
CREATE TABLE fleet_items (
 id uuid PRIMARY KEY, run_id uuid NOT NULL REFERENCES fleet_runs(id),
 task_id bigint NOT NULL REFERENCES machine_tasks(id),
 paths text[] NOT NULL CHECK(cardinality(paths) BETWEEN 1 AND 100),
 state text NOT NULL DEFAULT 'queued' CHECK(state IN ('queued','provisioning','executing','submitted','verifying','integrated','failed','cancelled','uncertain')),
 active_attempt uuid, created_at timestamptz NOT NULL DEFAULT clock_timestamp()
);
CREATE TABLE fleet_attempts (
 id uuid PRIMARY KEY, item_id uuid NOT NULL REFERENCES fleet_items(id),
 epoch bigint NOT NULL CHECK(epoch>0), holder uuid NOT NULL,
 worker_thread uuid REFERENCES threads(id), lease_expires_at timestamptz NOT NULL,
 state text NOT NULL DEFAULT 'provisioning' CHECK(state IN ('provisioning','executing','submitted','verifying','integrated','failed','cancelled','uncertain')),
 base_head text CHECK(base_head ~ '^([0-9a-f]{40}|[0-9a-f]{64})$'),
 proposal_head text CHECK(proposal_head ~ '^([0-9a-f]{40}|[0-9a-f]{64})$'),
 receipt jsonb, error text CHECK(length(error)<=2000),
 created_at timestamptz NOT NULL DEFAULT clock_timestamp(), UNIQUE(item_id,epoch)
);
ALTER TABLE fleet_items ADD CONSTRAINT fleet_items_attempt FOREIGN KEY(active_attempt) REFERENCES fleet_attempts(id);
CREATE TABLE fleet_environments (
 attempt_id uuid PRIMARY KEY REFERENCES fleet_attempts(id),
 backend text NOT NULL CHECK(backend IN ('local','agentbox')),
 operation_id uuid NOT NULL UNIQUE, ownership_name text NOT NULL UNIQUE,
 job_id text, resource_id text,
 state text NOT NULL DEFAULT 'creating' CHECK(state IN ('creating','ready','stopping','stopped','destroying','destroyed','uncertain')),
 joined boolean NOT NULL DEFAULT false, updated_at timestamptz NOT NULL DEFAULT clock_timestamp()
);
CREATE TABLE fleet_integrations (
 id uuid PRIMARY KEY, attempt_id uuid NOT NULL REFERENCES fleet_attempts(id), operation_id uuid NOT NULL UNIQUE,
 generation bigint NOT NULL CHECK(generation>0), UNIQUE(attempt_id,generation),
 expected_head text NOT NULL CHECK(expected_head ~ '^([0-9a-f]{40}|[0-9a-f]{64})$'),
 candidate_head text CHECK(candidate_head ~ '^([0-9a-f]{40}|[0-9a-f]{64})$'),
 state text NOT NULL DEFAULT 'preparing' CHECK(state IN ('preparing','verified','published','failed','uncertain','superseded')),
 verification jsonb, published_at timestamptz,
 CHECK((state='published')=(published_at IS NOT NULL)),
 CHECK(state NOT IN ('verified','published') OR (candidate_head IS NOT NULL AND verification IS NOT NULL))
);
CREATE TABLE fleet_events (
 id bigserial PRIMARY KEY, run_id uuid NOT NULL REFERENCES fleet_runs(id),
 attempt_id uuid REFERENCES fleet_attempts(id), kind text NOT NULL CHECK(length(kind) BETWEEN 1 AND 100),
 detail jsonb NOT NULL DEFAULT '{}', at timestamptz NOT NULL DEFAULT clock_timestamp()
);
CREATE UNIQUE INDEX fleet_items_one_owner ON fleet_items(task_id) WHERE state NOT IN ('cancelled','failed');
CREATE INDEX fleet_items_run ON fleet_items(run_id,created_at,id);
CREATE INDEX fleet_attempts_lease ON fleet_attempts(lease_expires_at) WHERE state IN ('provisioning','executing','submitted','verifying');
CREATE INDEX fleet_events_run ON fleet_events(run_id,id);

CREATE FUNCTION fleet_task_scope() RETURNS trigger LANGUAGE plpgsql AS $$
BEGIN
 IF NOT EXISTS(SELECT 1 FROM fleet_runs r JOIN machine_tasks t ON t.id=NEW.task_id WHERE r.id=NEW.run_id AND r.team_id=t.team_id AND r.machine_id=t.machine_id AND t.status='open') THEN
  RAISE EXCEPTION 'fleet task must be open and on its canonical machine';
 END IF;
 RETURN NEW;
END $$;
CREATE TRIGGER fleet_task_scope BEFORE INSERT ON fleet_items FOR EACH ROW EXECUTE FUNCTION fleet_task_scope();
CREATE FUNCTION fleet_managed_task() RETURNS trigger LANGUAGE plpgsql AS $$
BEGIN
 IF EXISTS(SELECT 1 FROM fleet_items WHERE task_id=OLD.id AND state NOT IN ('cancelled','failed')) THEN
  IF (NEW.claimed_by,NEW.claimed_at) IS DISTINCT FROM (OLD.claimed_by,OLD.claimed_at) THEN RAISE EXCEPTION 'fleet owns this task claim'; END IF;
  IF NEW.status<>OLD.status AND NOT EXISTS(SELECT 1 FROM fleet_items i JOIN fleet_integrations g ON g.attempt_id=i.active_attempt WHERE i.task_id=OLD.id AND i.state='integrated' AND g.state='published' AND NEW.status='done') THEN
   RAISE EXCEPTION 'fleet task closes only after verified publication';
  END IF;
 END IF;
 RETURN NEW;
END $$;
CREATE TRIGGER fleet_managed_task BEFORE UPDATE ON machine_tasks FOR EACH ROW EXECUTE FUNCTION fleet_managed_task();
CREATE FUNCTION fleet_history_rules() RETURNS trigger LANGUAGE plpgsql AS $$
BEGIN
 IF TG_TABLE_NAME='fleet_runs' THEN
  IF (to_jsonb(NEW)-'state') IS DISTINCT FROM (to_jsonb(OLD)-'state') OR OLD.state<>'active' THEN RAISE EXCEPTION 'fleet identity and terminal state are immutable'; END IF;
 ELSIF TG_TABLE_NAME='fleet_items' THEN
  IF (to_jsonb(NEW)-ARRAY['state','active_attempt']) IS DISTINCT FROM (to_jsonb(OLD)-ARRAY['state','active_attempt']) OR OLD.state IN ('integrated','cancelled') THEN RAISE EXCEPTION 'fleet item identity and accepted outcome are immutable'; END IF;
  IF NEW.active_attempt IS NOT NULL AND NOT EXISTS(SELECT 1 FROM fleet_attempts WHERE id=NEW.active_attempt AND item_id=NEW.id) THEN RAISE EXCEPTION 'attempt belongs to another item'; END IF;
 ELSIF TG_TABLE_NAME='fleet_attempts' THEN
  IF (to_jsonb(NEW)-ARRAY['worker_thread','lease_expires_at','state','base_head','proposal_head','receipt','error']) IS DISTINCT FROM (to_jsonb(OLD)-ARRAY['worker_thread','lease_expires_at','state','base_head','proposal_head','receipt','error']) OR OLD.state IN ('integrated','failed','cancelled') THEN RAISE EXCEPTION 'fleet attempt identity and terminal outcome are immutable'; END IF;
  IF (OLD.base_head IS NOT NULL AND NEW.base_head IS DISTINCT FROM OLD.base_head) OR (OLD.proposal_head IS NOT NULL AND NEW.proposal_head IS DISTINCT FROM OLD.proposal_head) OR (OLD.receipt IS NOT NULL AND NEW.receipt IS DISTINCT FROM OLD.receipt) OR (OLD.worker_thread IS NOT NULL AND NEW.worker_thread IS DISTINCT FROM OLD.worker_thread) THEN RAISE EXCEPTION 'fleet attempt bindings and receipt are write-once'; END IF;
 ELSIF TG_TABLE_NAME='fleet_integrations' THEN
  IF (NEW.id,NEW.attempt_id,NEW.operation_id,NEW.generation,NEW.expected_head) IS DISTINCT FROM (OLD.id,OLD.attempt_id,OLD.operation_id,OLD.generation,OLD.expected_head) OR OLD.state IN ('published','superseded') THEN RAISE EXCEPTION 'integration identity and publication are immutable'; END IF;
  IF OLD.state IN ('verified','uncertain') AND (NEW.candidate_head,NEW.verification) IS DISTINCT FROM (OLD.candidate_head,OLD.verification) THEN RAISE EXCEPTION 'verified candidate and evidence are immutable'; END IF;
  IF NEW.state='published' AND OLD.state NOT IN ('verified','uncertain') THEN RAISE EXCEPTION 'integration must be verified before publication'; END IF;
 END IF;
 RETURN NEW;
END $$;
CREATE FUNCTION fleet_environment_rules() RETURNS trigger LANGUAGE plpgsql AS $$
BEGIN
 IF (NEW.attempt_id,NEW.backend,NEW.operation_id,NEW.ownership_name) IS DISTINCT FROM (OLD.attempt_id,OLD.backend,OLD.operation_id,OLD.ownership_name) OR OLD.state='destroyed' OR (OLD.resource_id IS NOT NULL AND NEW.resource_id IS DISTINCT FROM OLD.resource_id) OR (OLD.job_id IS NOT NULL AND NEW.job_id IS DISTINCT FROM OLD.job_id) OR (OLD.joined AND NOT NEW.joined) THEN RAISE EXCEPTION 'environment identity and observed ownership are immutable'; END IF;
 IF NEW.state IN ('destroying','destroyed') AND NOT NEW.joined THEN RAISE EXCEPTION 'execution must be joined before environment deletion'; END IF;
 IF NEW.state IN ('destroying','destroyed') AND EXISTS(SELECT 1 FROM fleet_attempts a WHERE a.id=NEW.attempt_id AND a.state NOT IN ('failed','cancelled') AND a.receipt IS NULL) THEN RAISE EXCEPTION 'durable artifact receipt required before environment deletion'; END IF;
 RETURN NEW;
END $$;
CREATE TRIGGER fleet_environment_rules BEFORE UPDATE ON fleet_environments FOR EACH ROW EXECUTE FUNCTION fleet_environment_rules();
DO $$ DECLARE t text; BEGIN
 FOREACH t IN ARRAY ARRAY['fleet_runs','fleet_items','fleet_attempts','fleet_integrations'] LOOP
  EXECUTE format('CREATE TRIGGER fleet_history_rules BEFORE UPDATE ON %I FOR EACH ROW EXECUTE FUNCTION fleet_history_rules()',t);
 END LOOP;
 FOREACH t IN ARRAY ARRAY['fleet_runs','fleet_items','fleet_attempts','fleet_environments','fleet_integrations','fleet_events'] LOOP
  EXECUTE format('CREATE TRIGGER fleet_no_delete BEFORE DELETE ON %I FOR EACH ROW EXECUTE FUNCTION threads_append_only()',t);
  EXECUTE format('CREATE TRIGGER fleet_no_truncate BEFORE TRUNCATE ON %I FOR EACH STATEMENT EXECUTE FUNCTION threads_append_only()',t);
 END LOOP;
END $$;
CREATE TRIGGER fleet_events_append_only BEFORE UPDATE ON fleet_events FOR EACH ROW EXECUTE FUNCTION threads_append_only();

-- An initiating person may explicitly retain a stopped diagnostic worker for
-- a bounded period, acknowledging that uncollected worker files will be lost.
CREATE TABLE fleet_diagnostic_retention (
 attempt_id uuid PRIMARY KEY REFERENCES fleet_attempts(id),
 operation_id uuid NOT NULL UNIQUE,
 epoch bigint NOT NULL CHECK(epoch>0),
 resource_id text NOT NULL CHECK(length(resource_id) BETWEEN 1 AND 500),
 authorized_by uuid NOT NULL REFERENCES users(id),
 retain_hours integer NOT NULL CHECK(retain_hours BETWEEN 1 AND 168),
 authorized_at timestamptz NOT NULL,
 delete_after timestamptz NOT NULL,
 manifest jsonb NOT NULL CHECK(jsonb_typeof(manifest)='object'),
 manifest_sha256 text NOT NULL CHECK(manifest_sha256 ~ '^[0-9a-f]{64}$'),
 receipt jsonb,
 CHECK(delete_after=authorized_at+make_interval(hours=>retain_hours))
);
CREATE INDEX fleet_diagnostic_retention_due ON fleet_diagnostic_retention(delete_after);
CREATE FUNCTION fleet_retention_rules() RETURNS trigger LANGUAGE plpgsql AS $$
DECLARE suffix text;
BEGIN
 IF TG_OP='INSERT' THEN
  IF NEW.receipt IS NOT NULL OR NEW.authorized_at>clock_timestamp() OR NEW.authorized_at<clock_timestamp()-interval '1 minute' THEN RAISE EXCEPTION 'retention must begin with a current authorized decision and no receipt'; END IF;
  IF NOT EXISTS(SELECT 1 FROM fleet_attempts a JOIN fleet_items i ON i.id=a.item_id JOIN fleet_runs r ON r.id=i.run_id JOIN fleet_environments e ON e.attempt_id=a.id WHERE a.id=NEW.attempt_id AND a.epoch=NEW.epoch AND a.state IN ('uncertain','failed','cancelled') AND a.receipt IS NULL AND r.started_by=NEW.authorized_by AND e.joined AND e.state='stopped' AND e.resource_id=NEW.resource_id) THEN RAISE EXCEPTION 'retention requires the exact joined stopped diagnostic worker'; END IF;
  IF NEW.manifest->>'attempt_id' IS DISTINCT FROM NEW.attempt_id::text OR NEW.manifest->>'operation_id' IS DISTINCT FROM NEW.operation_id::text OR NEW.manifest->>'epoch' IS DISTINCT FROM NEW.epoch::text OR NEW.manifest->>'resource_id' IS DISTINCT FROM NEW.resource_id OR NEW.manifest->>'authorized_by' IS DISTINCT FROM NEW.authorized_by::text OR NEW.manifest->>'retain_hours' IS DISTINCT FROM NEW.retain_hours::text OR NEW.manifest->>'discard_uncollected' IS DISTINCT FROM 'true' OR (NEW.manifest->>'delete_after')::timestamptz IS DISTINCT FROM NEW.delete_after THEN RAISE EXCEPTION 'diagnostic manifest must bind the retention decision'; END IF;
 ELSE
  IF (to_jsonb(NEW)-'receipt') IS DISTINCT FROM (to_jsonb(OLD)-'receipt') OR (OLD.receipt IS NOT NULL AND NEW.receipt IS DISTINCT FROM OLD.receipt) THEN RAISE EXCEPTION 'diagnostic retention and receipt are immutable'; END IF;
 END IF;
 IF NEW.receipt IS NOT NULL THEN
  suffix='/'||NEW.attempt_id::text||'-'||NEW.epoch::text||'/retention-'||NEW.operation_id::text||'.json';
  IF NEW.delete_after>clock_timestamp() OR NEW.receipt->>'attempt_id' IS DISTINCT FROM NEW.attempt_id::text OR NEW.receipt->>'operation_id' IS DISTINCT FROM NEW.operation_id::text OR NEW.receipt->>'epoch' IS DISTINCT FROM NEW.epoch::text OR NEW.receipt->>'sha256' IS DISTINCT FROM NEW.manifest_sha256 OR left(NEW.receipt->>'path',1) IS DISTINCT FROM '/' OR right(NEW.receipt->>'path',length(suffix)) IS DISTINCT FROM suffix OR coalesce((NEW.receipt->>'bytes')::bigint NOT BETWEEN 1 AND 65536,true) OR NOT EXISTS(SELECT 1 FROM fleet_environments e WHERE e.attempt_id=NEW.attempt_id AND e.joined AND e.resource_id=NEW.resource_id AND e.state IN ('stopped','destroying','destroyed')) THEN RAISE EXCEPTION 'due joined diagnostic manifest requires a matching durable receipt'; END IF;
 END IF;
 RETURN NEW;
END $$;
CREATE TRIGGER fleet_retention_rules BEFORE INSERT OR UPDATE ON fleet_diagnostic_retention FOR EACH ROW EXECUTE FUNCTION fleet_retention_rules();
CREATE TRIGGER fleet_retention_no_delete BEFORE DELETE ON fleet_diagnostic_retention FOR EACH ROW EXECUTE FUNCTION threads_append_only();
CREATE TRIGGER fleet_retention_no_truncate BEFORE TRUNCATE ON fleet_diagnostic_retention FOR EACH STATEMENT EXECUTE FUNCTION threads_append_only();

-- Failed/cancelled attempts no longer bypass preservation merely by state.
CREATE OR REPLACE FUNCTION fleet_environment_rules() RETURNS trigger LANGUAGE plpgsql AS $$
BEGIN
 IF (NEW.attempt_id,NEW.backend,NEW.operation_id,NEW.ownership_name) IS DISTINCT FROM (OLD.attempt_id,OLD.backend,OLD.operation_id,OLD.ownership_name) OR OLD.state='destroyed' OR (OLD.resource_id IS NOT NULL AND NEW.resource_id IS DISTINCT FROM OLD.resource_id) OR (OLD.job_id IS NOT NULL AND NEW.job_id IS DISTINCT FROM OLD.job_id) OR (OLD.joined AND NOT NEW.joined) THEN RAISE EXCEPTION 'environment identity and observed ownership are immutable'; END IF;
 IF NEW.state IN ('destroying','destroyed') AND NOT NEW.joined THEN RAISE EXCEPTION 'execution must be joined before environment deletion'; END IF;
 -- A joined delete intent admitted before this migration may already have
 -- removed the provider resource. Recording independently observed absence
 -- neither issues another delete nor invents preservation evidence. All new
 -- entries into destroying still pass the receipt checks below.
 IF NEW.state IN ('destroying','destroyed') AND NOT (OLD.state='destroying' AND OLD.joined AND NEW.state='destroyed') AND NOT EXISTS(SELECT 1 FROM fleet_attempts a WHERE a.id=NEW.attempt_id AND a.receipt IS NOT NULL) AND NOT EXISTS(SELECT 1 FROM fleet_diagnostic_retention d JOIN fleet_attempts a ON a.id=d.attempt_id WHERE d.attempt_id=NEW.attempt_id AND d.epoch=a.epoch AND d.resource_id=NEW.resource_id AND d.delete_after<=clock_timestamp() AND d.receipt IS NOT NULL AND d.receipt->>'attempt_id'=d.attempt_id::text AND d.receipt->>'operation_id'=d.operation_id::text AND d.receipt->>'epoch'=d.epoch::text AND d.receipt->>'sha256'=d.manifest_sha256 AND right(d.receipt->>'path',length('/'||d.attempt_id::text||'-'||d.epoch::text||'/retention-'||d.operation_id::text||'.json'))='/'||d.attempt_id::text||'-'||d.epoch::text||'/retention-'||d.operation_id::text||'.json' AND (d.receipt->>'bytes')::bigint BETWEEN 1 AND 65536) THEN RAISE EXCEPTION 'durable artifact or authorized due diagnostic receipt required before environment deletion'; END IF;
 RETURN NEW;
END $$;

-- Presentation revisions never supply runtime or payment authority.
CREATE TABLE ui_profile_revisions (
    revision uuid PRIMARY KEY,
    person_id uuid NOT NULL REFERENCES users(id) ON DELETE RESTRICT,
    profile_id text NOT NULL,
    profile jsonb NOT NULL CHECK (jsonb_typeof(profile) = 'object'),
    created_at timestamptz NOT NULL DEFAULT clock_timestamp(),
    UNIQUE (person_id, profile_id, revision),
    CHECK (profile_id = profile->>'id'),
    CHECK (profile->>'schemaVersion' = '1')
);

CREATE FUNCTION ui_profile_revision_immutable() RETURNS trigger
LANGUAGE plpgsql AS $$
BEGIN
    RAISE EXCEPTION 'UI profile revisions are immutable' USING ERRCODE = 'check_violation';
END
$$;

CREATE TRIGGER ui_profile_revision_immutable
    BEFORE UPDATE OR DELETE ON ui_profile_revisions
    FOR EACH ROW EXECUTE FUNCTION ui_profile_revision_immutable();

CREATE TABLE ui_preferences (
    person_id uuid PRIMARY KEY REFERENCES users(id) ON DELETE CASCADE,
    profile_id text NOT NULL,
    revision uuid,
    FOREIGN KEY (person_id, profile_id, revision)
        REFERENCES ui_profile_revisions(person_id, profile_id, revision),
    CHECK (revision IS NOT NULL OR profile_id IN ('hearth','chatgpt-style','claude-style','workbench'))
);

-- Commerce records authorize no financial execution by themselves.
CREATE TABLE commerce_allowances (
    id uuid PRIMARY KEY,
    person_id uuid NOT NULL REFERENCES users(id) ON DELETE RESTRICT,
    thread_id uuid NOT NULL REFERENCES threads(id) ON DELETE RESTRICT,
    team_id uuid NOT NULL REFERENCES teams(id) ON DELETE RESTRICT,
    -- Historical identity survives machine deletion, as it does for threads.
    machine_id uuid NOT NULL,
    protocol text NOT NULL CHECK (protocol IN ('x402','mpp')),
    network text NOT NULL CHECK (length(network) BETWEEN 1 AND 200),
    asset text NOT NULL CHECK (length(asset) BETWEEN 1 AND 200),
    recipient text NOT NULL CHECK (length(recipient) BETWEEN 1 AND 200),
    limit_units bigint NOT NULL CHECK (limit_units > 0),
    expires_at bigint NOT NULL CHECK (expires_at > 0),
    revoked_at timestamptz,
    created_at timestamptz NOT NULL DEFAULT clock_timestamp()
);

CREATE FUNCTION commerce_allowance_fixed() RETURNS trigger LANGUAGE plpgsql AS $$
BEGIN
    IF to_jsonb(NEW)-'revoked_at' IS DISTINCT FROM to_jsonb(OLD)-'revoked_at'
       OR OLD.revoked_at IS NOT NULL OR NEW.revoked_at IS NULL THEN
        RAISE EXCEPTION 'commerce allowance identity and revocation are immutable';
    END IF;
    RETURN NEW;
END $$;
CREATE TRIGGER commerce_allowance_fixed BEFORE UPDATE ON commerce_allowances
    FOR EACH ROW EXECUTE FUNCTION commerce_allowance_fixed();
CREATE TRIGGER commerce_allowance_no_delete BEFORE DELETE ON commerce_allowances
    FOR EACH ROW EXECUTE FUNCTION threads_append_only();
CREATE TRIGGER commerce_allowance_no_truncate BEFORE TRUNCATE ON commerce_allowances
    FOR EACH STATEMENT EXECUTE FUNCTION threads_append_only();

CREATE TABLE commerce_purchases (
    id uuid PRIMARY KEY,
    allowance_id uuid NOT NULL REFERENCES commerce_allowances(id) ON DELETE RESTRICT,
    person_id uuid NOT NULL REFERENCES users(id) ON DELETE RESTRICT,
    thread_id uuid NOT NULL REFERENCES threads(id) ON DELETE RESTRICT,
    quote jsonb NOT NULL,
    amount_units bigint NOT NULL CHECK (amount_units > 0),
    created_at timestamptz NOT NULL DEFAULT clock_timestamp(),
    CHECK (jsonb_typeof(quote) = 'object'),
    CHECK (amount_units = (quote->>'amount')::bigint)
);
CREATE INDEX commerce_purchase_allowance ON commerce_purchases(allowance_id);
CREATE TRIGGER commerce_purchase_immutable BEFORE UPDATE OR DELETE ON commerce_purchases
    FOR EACH ROW EXECUTE FUNCTION threads_append_only();
CREATE TRIGGER commerce_purchase_no_truncate BEFORE TRUNCATE ON commerce_purchases
    FOR EACH STATEMENT EXECUTE FUNCTION threads_append_only();

CREATE TABLE commerce_events (
    id bigserial PRIMARY KEY,
    purchase_id uuid NOT NULL REFERENCES commerce_purchases(id) ON DELETE RESTRICT,
    payment_state text NOT NULL CHECK (payment_state IN ('reserved','submitted','uncertain','settled')),
    fulfillment_state text NOT NULL CHECK (fulfillment_state IN ('not_started','succeeded','failed','uncertain')),
    evidence_reference text CHECK (evidence_reference IS NULL OR length(evidence_reference) BETWEEN 1 AND 500),
    created_at timestamptz NOT NULL DEFAULT clock_timestamp()
);
CREATE INDEX commerce_events_purchase ON commerce_events(purchase_id,id DESC);
CREATE TRIGGER commerce_event_append_only BEFORE UPDATE OR DELETE ON commerce_events
    FOR EACH ROW EXECUTE FUNCTION threads_append_only();
CREATE TRIGGER commerce_event_no_truncate BEFORE TRUNCATE ON commerce_events
    FOR EACH STATEMENT EXECUTE FUNCTION threads_append_only();

CREATE TABLE commerce_entries (
    purchase_id uuid NOT NULL REFERENCES commerce_purchases(id) ON DELETE RESTRICT,
    kind text NOT NULL CHECK (kind IN ('reserve','release','spend')),
    units bigint NOT NULL CHECK (units >= 0),
    created_at timestamptz NOT NULL DEFAULT clock_timestamp(),
    PRIMARY KEY(purchase_id,kind),
    CHECK (kind <> 'reserve' OR units > 0)
);
CREATE TRIGGER commerce_entry_append_only BEFORE UPDATE OR DELETE ON commerce_entries
    FOR EACH ROW EXECUTE FUNCTION threads_append_only();
CREATE TRIGGER commerce_entry_no_truncate BEFORE TRUNCATE ON commerce_entries
    FOR EACH STATEMENT EXECUTE FUNCTION threads_append_only();

CREATE TABLE commerce_settlements (
    purchase_id uuid PRIMARY KEY REFERENCES commerce_purchases(id) ON DELETE RESTRICT,
    network text NOT NULL,
    evidence_reference text NOT NULL CHECK (length(evidence_reference) BETWEEN 1 AND 500),
    amount_units bigint NOT NULL CHECK (amount_units >= 0),
    created_at timestamptz NOT NULL DEFAULT clock_timestamp(),
    UNIQUE(network,evidence_reference)
);
CREATE TRIGGER commerce_settlement_append_only BEFORE UPDATE OR DELETE ON commerce_settlements
    FOR EACH ROW EXECUTE FUNCTION threads_append_only();
CREATE TRIGGER commerce_settlement_no_truncate BEFORE TRUNCATE ON commerce_settlements
    FOR EACH STATEMENT EXECUTE FUNCTION threads_append_only();

-- Serving has no UPDATE on immutable purchases. Like gateway grant locking
-- (migration 49), this function locks only; it never changes purchase history.
CREATE FUNCTION commerce_purchase_lock(p_id uuid, p_person uuid)
RETURNS SETOF commerce_purchases
LANGUAGE plpgsql SECURITY DEFINER SET search_path = public, pg_temp AS $$
BEGIN
    RETURN QUERY SELECT * FROM commerce_purchases
        WHERE id = p_id AND person_id = p_person FOR UPDATE;
END
$$;
REVOKE ALL ON FUNCTION commerce_purchase_lock(uuid, uuid) FROM PUBLIC;

-- Ownership links carry no signing keys and grant no payment authority.
CREATE TABLE wallet_link_challenges (
    id uuid PRIMARY KEY,
    person_id uuid NOT NULL REFERENCES users(id) ON DELETE RESTRICT,
    address text NOT NULL CHECK (address ~ '^0x[0-9a-f]{40}$'),
    chain_id bigint NOT NULL CHECK (chain_id BETWEEN 1 AND 9007199254740991),
    message text NOT NULL,
    expires_at bigint NOT NULL CHECK (expires_at > 0),
    used_at timestamptz,
    created_at timestamptz NOT NULL DEFAULT clock_timestamp()
);

CREATE TABLE wallet_links (
    id uuid PRIMARY KEY,
    person_id uuid NOT NULL REFERENCES users(id) ON DELETE RESTRICT,
    address text NOT NULL CHECK (address ~ '^0x[0-9a-f]{40}$'),
    chain_id bigint NOT NULL CHECK (chain_id BETWEEN 1 AND 9007199254740991),
    created_at timestamptz NOT NULL DEFAULT clock_timestamp(),
    unlinked_at timestamptz,
    UNIQUE(person_id,address,chain_id)
);

-- Durable foreground purchase identity; protocol material is private to serving.
CREATE TABLE payment_requests (
    id uuid PRIMARY KEY,
    person_id uuid NOT NULL REFERENCES users(id) ON DELETE RESTRICT,
    thread_id uuid NOT NULL REFERENCES threads(id) ON DELETE RESTRICT,
    wallet_id uuid NOT NULL REFERENCES wallet_links(id) ON DELETE RESTRICT,
    wallet_address text NOT NULL,
    chain_id bigint NOT NULL,
    service jsonb NOT NULL CHECK (jsonb_typeof(service)='object'),
    arguments jsonb NOT NULL CHECK (jsonb_typeof(arguments)='object'),
    state text NOT NULL CHECK (state IN ('preparing','quoted','approved','submitted','uncertain','completed','failed','cancelled')),
    quote jsonb,
    prepared jsonb,
    signing jsonb,
    payment_required jsonb,
    retail jsonb,
    allowance_id uuid REFERENCES commerce_allowances(id) ON DELETE RESTRICT,
    wallet_armed boolean NOT NULL DEFAULT false,
    dispatch_claimed boolean NOT NULL DEFAULT false,
    fulfillment_claimed boolean NOT NULL DEFAULT false,
    result jsonb,
    receipt jsonb,
    error text,
    created_at timestamptz NOT NULL DEFAULT clock_timestamp(),
    updated_at timestamptz NOT NULL DEFAULT clock_timestamp()
);
CREATE INDEX payment_requests_person_thread ON payment_requests(person_id,thread_id,created_at,id);
CREATE FUNCTION payment_request_fixed() RETURNS trigger LANGUAGE plpgsql AS $$
BEGIN
    IF (to_jsonb(NEW)-ARRAY['state','quote','prepared','signing','payment_required','retail','allowance_id','wallet_armed','dispatch_claimed','fulfillment_claimed','result','receipt','error','updated_at'])
       IS DISTINCT FROM (to_jsonb(OLD)-ARRAY['state','quote','prepared','signing','payment_required','retail','allowance_id','wallet_armed','dispatch_claimed','fulfillment_claimed','result','receipt','error','updated_at'])
       OR (OLD.quote IS NOT NULL AND ROW(NEW.quote,NEW.prepared,NEW.signing,NEW.payment_required,NEW.retail) IS DISTINCT FROM ROW(OLD.quote,OLD.prepared,OLD.signing,OLD.payment_required,OLD.retail))
       OR (OLD.allowance_id IS NOT NULL AND NEW.allowance_id IS DISTINCT FROM OLD.allowance_id)
       OR (OLD.wallet_armed AND NOT NEW.wallet_armed)
       OR (OLD.dispatch_claimed AND NOT NEW.dispatch_claimed)
       OR (OLD.fulfillment_claimed AND NOT NEW.fulfillment_claimed) THEN
        RAISE EXCEPTION 'purchase identity and execution claims are immutable';
    END IF;
    IF NEW.state <> OLD.state AND NOT (
        (OLD.state='preparing' AND NEW.state IN ('quoted','failed','cancelled')) OR
        (OLD.state='quoted' AND (NEW.state IN ('approved','cancelled') OR (NEW.state='submitted' AND NEW.wallet_armed))) OR
        (OLD.state='approved' AND NEW.state IN ('submitted','uncertain','cancelled')) OR
        (OLD.state='submitted' AND NEW.state IN ('uncertain','completed','failed')) OR
        (OLD.state='uncertain' AND NEW.state IN ('submitted','completed','failed'))
    ) THEN RAISE EXCEPTION 'purchase state cannot be rewound'; END IF;
    RETURN NEW;
END $$;
CREATE TRIGGER payment_request_fixed BEFORE UPDATE ON payment_requests FOR EACH ROW EXECUTE FUNCTION payment_request_fixed();
CREATE TRIGGER payment_request_no_delete BEFORE DELETE ON payment_requests FOR EACH ROW EXECUTE FUNCTION threads_append_only();
CREATE TRIGGER payment_request_no_truncate BEFORE TRUNCATE ON payment_requests FOR EACH STATEMENT EXECUTE FUNCTION threads_append_only();

ALTER TABLE commerce_events DROP CONSTRAINT commerce_events_payment_state_check;
ALTER TABLE commerce_events ADD CONSTRAINT commerce_events_payment_state_check CHECK (payment_state IN ('reserved','submitted','uncertain','settled','cancelled'));

CREATE TABLE commerce_retail_accounting (
    purchase_id uuid PRIMARY KEY REFERENCES commerce_purchases(id) ON DELETE RESTRICT,
    retail_units bigint NOT NULL CHECK (retail_units > 0),
    quoted_wholesale_units bigint NOT NULL CHECK (quoted_wholesale_units >= 0),
    wholesale_units bigint CHECK (wholesale_units >= 0),
    fulfillment text NOT NULL CHECK (fulfillment IN ('succeeded','failed','uncertain')),
    created_at timestamptz NOT NULL DEFAULT clock_timestamp()
);
CREATE TRIGGER commerce_retail_accounting_immutable BEFORE UPDATE OR DELETE ON commerce_retail_accounting FOR EACH ROW EXECUTE FUNCTION threads_append_only();
CREATE TRIGGER commerce_retail_accounting_no_truncate BEFORE TRUNCATE ON commerce_retail_accounting FOR EACH STATEMENT EXECUTE FUNCTION threads_append_only();

-- Operator-registered remote Brands. Audience is assigned by the Provider,
-- never inferred from the card or interface URL. Card snapshots pin endpoints.
CREATE TABLE pact_brands (
    id uuid PRIMARY KEY,
    card_url text NOT NULL UNIQUE,
    audience text NOT NULL CHECK (length(audience) > 0),
    card jsonb NOT NULL CHECK (jsonb_typeof(card) = 'object'),
    enabled boolean NOT NULL DEFAULT true,
    created_at timestamptz NOT NULL DEFAULT clock_timestamp()
);

-- Ciphertexts are AEAD-bound to person and Brand; tokens are never returned
-- to the browser or recorded in audit. The installation PACT key is required.
CREATE TABLE pact_device_codes (
    id uuid PRIMARY KEY,
    person_id uuid NOT NULL REFERENCES users(id) ON DELETE RESTRICT,
    brand_id uuid NOT NULL REFERENCES pact_brands(id) ON DELETE RESTRICT,
    requested_scopes text[] NOT NULL,
    granted_scopes text[] NOT NULL DEFAULT '{}',
    state text NOT NULL CHECK (state IN ('pending','granted','denied','expired')),
    credential bytea,
    authorization_info jsonb NOT NULL,
    expires_at bigint NOT NULL,
    interval_secs bigint NOT NULL CHECK (interval_secs >= 1),
    next_poll_at bigint NOT NULL,
    created_at timestamptz NOT NULL DEFAULT clock_timestamp(),
    CHECK ((state IN ('pending','granted')) = (credential IS NOT NULL))
);
CREATE INDEX pact_device_codes_person ON pact_device_codes(person_id,brand_id);

-- Native execution gets a new backend identity. Historical AgentBox records
-- remain AgentBox records, including stopped diagnostics and deletion intent.
ALTER TABLE fleet_environments DROP CONSTRAINT fleet_environments_backend_check;
ALTER TABLE fleet_environments ADD CONSTRAINT fleet_environments_backend_check
 CHECK(backend IN ('local','heartbox','agentbox'));

CREATE FUNCTION fleet_backend_admission() RETURNS trigger LANGUAGE plpgsql AS $$
BEGIN
 IF NEW.backend='agentbox' THEN
  RAISE EXCEPTION 'AgentBox is retired; new fleet environments require Heartbox';
 END IF;
 RETURN NEW;
END $$;
CREATE TRIGGER fleet_backend_admission BEFORE INSERT ON fleet_environments
 FOR EACH ROW EXECUTE FUNCTION fleet_backend_admission();

-- fleet_environment_rules still seals the backend and resource identity on
-- UPDATE. No historical row or existing receipt/retention guard is rewritten.

-- Standalone clients own sessions directly. No synthetic fleet/thread rows.
CREATE TABLE heartbox_sessions (
 id uuid PRIMARY KEY, resource_id uuid NOT NULL UNIQUE CHECK(resource_id=id),
 owner_id uuid NOT NULL REFERENCES users(id) ON DELETE RESTRICT,
 team_id uuid NOT NULL REFERENCES teams(id) ON DELETE RESTRICT, team text NOT NULL,
 login text NOT NULL, uid integer NOT NULL CHECK(uid BETWEEN 2000 AND 59999),
 epoch bigint NOT NULL DEFAULT 1 CHECK(epoch>0),
 request_sha256 text NOT NULL CHECK(request_sha256 ~ '^[0-9a-f]{64}$'),
 seed_head text NOT NULL CHECK(seed_head ~ '^([0-9a-f]{40}|[0-9a-f]{64})$'),
 seed_sha256 text NOT NULL CHECK(seed_sha256 ~ '^[0-9a-f]{64}$'),
 image text NOT NULL, vcpus integer NOT NULL CHECK(vcpus BETWEEN 1 AND 32),
 mem_mib integer NOT NULL CHECK(mem_mib BETWEEN 128 AND 262144),
 disk_gib integer CHECK(disk_gib BETWEEN 1 AND 4096), region text,
 max_timeout_secs integer NOT NULL CHECK(max_timeout_secs BETWEEN 1 AND 3600),
 state text NOT NULL DEFAULT 'creating' CHECK(state IN ('creating','initializing','ready','uncertain','destroying','destroyed')),
 generation bigint NOT NULL DEFAULT 0 CHECK(generation>=0),
 active_command uuid, last_artifact uuid, destroy_receipt jsonb,
 error text CHECK(length(error)<=2000),
 created_at timestamptz NOT NULL DEFAULT clock_timestamp(), updated_at timestamptz NOT NULL DEFAULT clock_timestamp()
);
-- Keep seed bytes out of mutable-session row guards and status reads.
CREATE TABLE heartbox_seeds (
 session_id uuid PRIMARY KEY REFERENCES heartbox_sessions(id),
 bundle bytea NOT NULL CHECK(octet_length(bundle) BETWEEN 1 AND 67108864)
);
CREATE TABLE heartbox_commands (
 id uuid PRIMARY KEY, session_id uuid NOT NULL REFERENCES heartbox_sessions(id),
 epoch bigint NOT NULL CHECK(epoch>0), generation bigint NOT NULL CHECK(generation>=0),
 kind text NOT NULL CHECK(kind IN ('initialize','exec','read','write','diff','collect')),
 request_sha256 text NOT NULL CHECK(request_sha256 ~ '^[0-9a-f]{64}$'), payload jsonb NOT NULL,
 timeout_secs integer NOT NULL CHECK(timeout_secs BETWEEN 1 AND 3600),
 deadline_at timestamptz NOT NULL, state text NOT NULL DEFAULT 'queued' CHECK(state IN ('queued','running','completed','uncertain')),
 cancel_requested boolean NOT NULL DEFAULT false, result jsonb,
 stdout bytea NOT NULL DEFAULT ''::bytea CHECK(octet_length(stdout)<=4194304),
 stderr bytea NOT NULL DEFAULT ''::bytea CHECK(octet_length(stderr)<=4194304),
 error text CHECK(length(error)<=2000), artifact_id uuid,
 created_at timestamptz NOT NULL DEFAULT clock_timestamp(), updated_at timestamptz NOT NULL DEFAULT clock_timestamp(),
 CHECK((state IN ('completed','uncertain'))=(result IS NOT NULL))
);
CREATE UNIQUE INDEX heartbox_one_active_command ON heartbox_commands(session_id) WHERE state IN ('queued','running');
CREATE INDEX heartbox_commands_deadline ON heartbox_commands(deadline_at) WHERE state IN ('queued','running');
CREATE TABLE heartbox_artifacts (
 id uuid PRIMARY KEY, session_id uuid NOT NULL REFERENCES heartbox_sessions(id),
 command_id uuid NOT NULL UNIQUE REFERENCES heartbox_commands(id), generation bigint NOT NULL,
 sha256 text NOT NULL CHECK(sha256 ~ '^[0-9a-f]{64}$'),
 archive bytea NOT NULL CHECK(octet_length(archive)<=2097152), manifest jsonb NOT NULL,
 created_at timestamptz NOT NULL DEFAULT clock_timestamp()
);
ALTER TABLE heartbox_sessions ADD FOREIGN KEY(active_command) REFERENCES heartbox_commands(id);
ALTER TABLE heartbox_sessions ADD FOREIGN KEY(last_artifact) REFERENCES heartbox_artifacts(id);
ALTER TABLE heartbox_commands ADD FOREIGN KEY(artifact_id) REFERENCES heartbox_artifacts(id);
CREATE TABLE heartbox_events (
 id bigserial PRIMARY KEY, session_id uuid NOT NULL REFERENCES heartbox_sessions(id),
 command_id uuid REFERENCES heartbox_commands(id), kind text NOT NULL CHECK(length(kind) BETWEEN 1 AND 100),
 detail jsonb NOT NULL, at timestamptz NOT NULL DEFAULT clock_timestamp()
);
CREATE INDEX heartbox_sessions_owner ON heartbox_sessions(owner_id,created_at,id);
CREATE INDEX heartbox_events_session ON heartbox_events(session_id,id);

CREATE FUNCTION heartbox_session_rules() RETURNS trigger LANGUAGE plpgsql AS $$
BEGIN
 IF (to_jsonb(NEW)-ARRAY['state','generation','active_command','last_artifact','destroy_receipt','error','updated_at'])
 IS DISTINCT FROM (to_jsonb(OLD)-ARRAY['state','generation','active_command','last_artifact','destroy_receipt','error','updated_at'])
 OR OLD.state='destroyed' OR NEW.generation<OLD.generation OR NEW.generation>OLD.generation+1
 OR (OLD.destroy_receipt IS NOT NULL AND NEW.destroy_receipt IS DISTINCT FROM OLD.destroy_receipt) THEN
  RAISE EXCEPTION 'Heartbox owner, resource, seed, settings and disposal receipt are immutable';
 END IF;
 IF NEW.state<>OLD.state AND NOT (
  (OLD.state='creating' AND NEW.state IN ('initializing','uncertain','destroying')) OR
  (OLD.state='initializing' AND NEW.state IN ('ready','uncertain','destroying')) OR
  (OLD.state='ready' AND NEW.state IN ('uncertain','destroying')) OR
  (OLD.state='uncertain' AND NEW.state='destroying') OR
  (OLD.state='destroying' AND NEW.state='destroyed')
 ) THEN RAISE EXCEPTION 'Heartbox lifecycle cannot be rewound'; END IF;
 IF NEW.active_command IS NOT NULL AND NOT EXISTS(SELECT 1 FROM heartbox_commands c WHERE c.id=NEW.active_command AND c.session_id=NEW.id AND c.epoch=NEW.epoch AND c.state IN ('queued','running')) THEN
  RAISE EXCEPTION 'active Heartbox command must belong to this session epoch';
 END IF;
 IF NEW.last_artifact IS NOT NULL AND NEW.last_artifact IS DISTINCT FROM OLD.last_artifact AND NOT EXISTS(SELECT 1 FROM heartbox_artifacts a JOIN heartbox_commands c ON c.id=a.command_id WHERE a.id=NEW.last_artifact AND a.session_id=NEW.id AND a.generation=NEW.generation AND c.state='completed' AND (c.result->>'exit_code')::integer=0) THEN
  RAISE EXCEPTION 'current-generation successful collection required';
 END IF;
 IF NEW.state='destroyed' AND (NEW.active_command IS NOT NULL OR NEW.destroy_receipt IS NULL) THEN
  RAISE EXCEPTION 'Heartbox destruction requires joined work and a disposal receipt';
 END IF;
 RETURN NEW;
END $$;
CREATE TRIGGER heartbox_session_rules BEFORE UPDATE ON heartbox_sessions FOR EACH ROW EXECUTE FUNCTION heartbox_session_rules();
CREATE FUNCTION heartbox_command_rules() RETURNS trigger LANGUAGE plpgsql AS $$
BEGIN
 IF (to_jsonb(NEW)-ARRAY['state','cancel_requested','result','stdout','stderr','error','artifact_id','updated_at'])
 IS DISTINCT FROM (to_jsonb(OLD)-ARRAY['state','cancel_requested','result','stdout','stderr','error','artifact_id','updated_at'])
 OR OLD.state IN ('completed','uncertain') OR (OLD.cancel_requested AND NOT NEW.cancel_requested)
 OR (OLD.artifact_id IS NOT NULL AND NEW.artifact_id IS DISTINCT FROM OLD.artifact_id) THEN
  RAISE EXCEPTION 'Heartbox command identity and terminal records are immutable';
 END IF;
 IF NEW.state<>OLD.state AND NOT ((OLD.state='queued' AND NEW.state IN ('running','completed','uncertain')) OR (OLD.state='running' AND NEW.state IN ('completed','uncertain'))) THEN
  RAISE EXCEPTION 'Heartbox commands cannot be replayed';
 END IF;
 RETURN NEW;
END $$;
CREATE TRIGGER heartbox_command_rules BEFORE UPDATE ON heartbox_commands FOR EACH ROW EXECUTE FUNCTION heartbox_command_rules();
CREATE FUNCTION heartbox_artifact_binding() RETURNS trigger LANGUAGE plpgsql AS $$
BEGIN
 IF NOT EXISTS(SELECT 1 FROM heartbox_sessions s JOIN heartbox_commands c ON c.id=s.active_command WHERE s.id=NEW.session_id AND s.generation=NEW.generation AND c.id=NEW.command_id AND c.kind='collect' AND c.state='running') THEN
  RAISE EXCEPTION 'artifact must come from the active current-generation collection';
 END IF;
 RETURN NEW;
END $$;
CREATE TRIGGER heartbox_artifact_binding BEFORE INSERT ON heartbox_artifacts FOR EACH ROW EXECUTE FUNCTION heartbox_artifact_binding();
DO $$ DECLARE t text; BEGIN
 FOREACH t IN ARRAY ARRAY['heartbox_sessions','heartbox_commands','heartbox_seeds','heartbox_artifacts','heartbox_events'] LOOP
  EXECUTE format('CREATE TRIGGER heartbox_no_delete BEFORE DELETE ON %I FOR EACH ROW EXECUTE FUNCTION threads_append_only()',t);
  EXECUTE format('CREATE TRIGGER heartbox_no_truncate BEFORE TRUNCATE ON %I FOR EACH STATEMENT EXECUTE FUNCTION threads_append_only()',t);
 END LOOP;
 FOREACH t IN ARRAY ARRAY['heartbox_seeds','heartbox_artifacts','heartbox_events'] LOOP
  EXECUTE format('CREATE TRIGGER heartbox_append_only BEFORE UPDATE ON %I FOR EACH ROW EXECUTE FUNCTION threads_append_only()',t);
 END LOOP;
END $$;

-- Standalone selected-file history and canonical publication contain no synthetic fleet/thread/task rows.
ALTER TABLE heartbox_commands DROP CONSTRAINT heartbox_commands_kind_check;
ALTER TABLE heartbox_commands ADD CHECK(kind IN ('initialize','exec','read','write','diff','collect','review'));
CREATE TABLE heartbox_reviews (
 id uuid PRIMARY KEY REFERENCES heartbox_commands(id),
 session_id uuid NOT NULL REFERENCES heartbox_sessions(id),
 command_id uuid NOT NULL UNIQUE REFERENCES heartbox_commands(id) CHECK(command_id=id),
 generation bigint NOT NULL CHECK(generation>=0),
 base text NOT NULL CHECK(base ~ '^([0-9a-f]{40}|[0-9a-f]{64})$'),
 head text NOT NULL CHECK(head ~ '^([0-9a-f]{40}|[0-9a-f]{64})$'),
 manifest_sha256 text NOT NULL CHECK(manifest_sha256 ~ '^[0-9a-f]{64}$'),
 sha256 text NOT NULL CHECK(sha256 ~ '^[0-9a-f]{64}$'),
 package bytea NOT NULL CHECK(octet_length(package) BETWEEN 1 AND 2097152), metadata jsonb NOT NULL,
 created_at timestamptz NOT NULL DEFAULT clock_timestamp()
);
CREATE FUNCTION heartbox_review_binding() RETURNS trigger LANGUAGE plpgsql AS $$
BEGIN
 IF NOT EXISTS(SELECT 1 FROM heartbox_sessions s JOIN heartbox_commands c ON c.id=s.active_command
 WHERE s.id=NEW.session_id AND s.generation=NEW.generation AND s.seed_head=NEW.base
 AND c.id=NEW.command_id AND c.session_id=s.id AND c.epoch=s.epoch AND c.generation=s.generation
 AND c.kind='review' AND c.state='running' AND NOT c.cancel_requested) THEN
 RAISE EXCEPTION 'review must bind the active selected-file command and admitted seed/generation'; END IF;
 RETURN NEW;
END $$;
CREATE TRIGGER heartbox_review_binding BEFORE INSERT ON heartbox_reviews FOR EACH ROW EXECUTE FUNCTION heartbox_review_binding();
CREATE TABLE heartbox_publications (
 id uuid PRIMARY KEY,
 session_id uuid NOT NULL REFERENCES heartbox_sessions(id),
 owner_id uuid NOT NULL REFERENCES users(id), team_id uuid NOT NULL REFERENCES teams(id), team text NOT NULL,
 login text NOT NULL, uid integer NOT NULL CHECK(uid BETWEEN 2000 AND 59999), epoch bigint NOT NULL CHECK(epoch>0),
 review_id uuid REFERENCES heartbox_reviews(id), reverse_of uuid REFERENCES heartbox_publications(id),
 CHECK((review_id IS NULL)<>(reverse_of IS NULL)), CHECK(reverse_of IS DISTINCT FROM id),
 -- Canonical machine deletion must not delete or rewrite publication history.
 machine_id uuid NOT NULL, repository text NOT NULL, project jsonb NOT NULL,
 request_sha256 text NOT NULL CHECK(request_sha256 ~ '^[0-9a-f]{64}$'),
 state text NOT NULL DEFAULT 'queued' CHECK(state IN ('queued','preparing','verified','reconciling','uncertain','published','not_published','rejected','conflict','cancelled')),
 cancel_requested boolean NOT NULL DEFAULT false, observation_cancel_requested boolean NOT NULL DEFAULT false,
 artifact_receipt jsonb, evidence jsonb, receipt jsonb, error text CHECK(length(error)<=2000),
 deadline_at timestamptz NOT NULL,
 created_at timestamptz NOT NULL DEFAULT clock_timestamp(), updated_at timestamptz NOT NULL DEFAULT clock_timestamp(),
 CHECK(state<>'published' OR (evidence IS NOT NULL AND receipt IS NOT NULL))
);
CREATE UNIQUE INDEX heartbox_one_publication ON heartbox_publications(machine_id,repository) WHERE state IN ('queued','preparing','verified','reconciling','uncertain');
CREATE INDEX heartbox_publication_session ON heartbox_publications(session_id,created_at,id);
CREATE FUNCTION heartbox_publication_binding() RETURNS trigger LANGUAGE plpgsql AS $$
BEGIN
 IF NOT EXISTS(SELECT 1 FROM heartbox_sessions s WHERE s.id=NEW.session_id AND s.owner_id=NEW.owner_id
 AND s.team_id=NEW.team_id AND s.team=NEW.team AND s.login=NEW.login AND s.uid=NEW.uid AND s.epoch=NEW.epoch)
 OR NEW.project->>'machine' IS DISTINCT FROM NEW.machine_id::text
 OR NEW.project->>'repository' IS DISTINCT FROM NEW.repository THEN
 RAISE EXCEPTION 'publication person, session epoch and canonical project binding must match admission'; END IF;
 IF NEW.review_id IS NOT NULL AND NOT EXISTS(SELECT 1 FROM heartbox_reviews r WHERE r.id=NEW.review_id AND r.session_id=NEW.session_id) THEN
 RAISE EXCEPTION 'publication review must belong to this session'; END IF;
 IF NEW.reverse_of IS NOT NULL AND NOT EXISTS(SELECT 1 FROM heartbox_publications p WHERE p.id=NEW.reverse_of
 AND p.session_id=NEW.session_id AND p.owner_id=NEW.owner_id AND p.state='published' AND p.project=NEW.project) THEN
 RAISE EXCEPTION 'reverse publication must bind an observed published operation and exact canonical project'; END IF;
 RETURN NEW;
END $$;
CREATE TRIGGER heartbox_publication_binding BEFORE INSERT ON heartbox_publications FOR EACH ROW EXECUTE FUNCTION heartbox_publication_binding();
CREATE FUNCTION heartbox_publication_rules() RETURNS trigger LANGUAGE plpgsql AS $$
BEGIN
 IF (to_jsonb(NEW)-ARRAY['state','cancel_requested','observation_cancel_requested','artifact_receipt','evidence','receipt','error','deadline_at','updated_at'])
 IS DISTINCT FROM (to_jsonb(OLD)-ARRAY['state','cancel_requested','observation_cancel_requested','artifact_receipt','evidence','receipt','error','deadline_at','updated_at'])
 OR OLD.state IN ('published','not_published','rejected','conflict','cancelled')
 OR (OLD.cancel_requested AND NOT NEW.cancel_requested)
 OR (OLD.artifact_receipt IS NOT NULL AND NEW.artifact_receipt IS DISTINCT FROM OLD.artifact_receipt)
 OR (OLD.evidence IS NOT NULL AND NEW.evidence IS DISTINCT FROM OLD.evidence)
 OR (OLD.receipt IS NOT NULL AND NEW.receipt IS DISTINCT FROM OLD.receipt) THEN
 RAISE EXCEPTION 'publication binding, recorded evidence and terminal outcomes are immutable'; END IF;
 IF OLD.observation_cancel_requested AND NOT NEW.observation_cancel_requested AND NOT (OLD.state='uncertain' AND NEW.state='reconciling') THEN
 RAISE EXCEPTION 'observation cancellation resets only for a newly admitted observation'; END IF;
 IF NEW.deadline_at IS DISTINCT FROM OLD.deadline_at AND NOT (OLD.state='uncertain' AND NEW.state='reconciling') THEN
 RAISE EXCEPTION 'only a newly admitted observation may receive a new deadline'; END IF;
 IF NEW.state<>OLD.state AND NOT (
 (OLD.state='queued' AND NEW.state IN ('preparing','uncertain','cancelled')) OR
 (OLD.state='preparing' AND NEW.state IN ('verified','uncertain','rejected','conflict','cancelled')) OR
 (OLD.state='verified' AND NEW.state IN ('published','uncertain','not_published','conflict','cancelled')) OR
 (OLD.state='uncertain' AND NEW.state='reconciling') OR
 (OLD.state='reconciling' AND NEW.state IN ('published','not_published','uncertain'))
 ) THEN RAISE EXCEPTION 'publication effects cannot be replayed'; END IF;
 RETURN NEW;
END $$;
CREATE TRIGGER heartbox_publication_rules BEFORE UPDATE ON heartbox_publications FOR EACH ROW EXECUTE FUNCTION heartbox_publication_rules();
DO $$ DECLARE t text; BEGIN
 FOREACH t IN ARRAY ARRAY['heartbox_reviews','heartbox_publications'] LOOP
 EXECUTE format('CREATE TRIGGER heartbox_no_delete BEFORE DELETE ON %I FOR EACH ROW EXECUTE FUNCTION threads_append_only()',t);
 EXECUTE format('CREATE TRIGGER heartbox_no_truncate BEFORE TRUNCATE ON %I FOR EACH STATEMENT EXECUTE FUNCTION threads_append_only()',t);
 END LOOP;
END $$;
CREATE TRIGGER heartbox_append_only BEFORE UPDATE ON heartbox_reviews FOR EACH ROW EXECUTE FUNCTION threads_append_only();
