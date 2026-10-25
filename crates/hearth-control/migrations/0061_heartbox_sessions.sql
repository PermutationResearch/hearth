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
