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
