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
