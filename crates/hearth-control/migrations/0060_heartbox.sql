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
