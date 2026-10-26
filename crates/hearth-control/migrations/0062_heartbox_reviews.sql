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
 CHECK(state<>'verified' OR (artifact_receipt IS NOT NULL AND evidence IS NOT NULL)),
 CHECK(state<>'published' OR (artifact_receipt IS NOT NULL AND evidence IS NOT NULL AND receipt IS NOT NULL))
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
 AND p.session_id=NEW.session_id AND p.owner_id=NEW.owner_id AND p.state='published' AND (p.project-'verification')=(NEW.project-'verification')) THEN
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
