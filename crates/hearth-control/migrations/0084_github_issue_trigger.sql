-- A GitHub delivery and the teammate ask it created commit together.
ALTER TABLE teammate_asks DROP CONSTRAINT teammate_asks_via_check;
ALTER TABLE teammate_asks ADD CONSTRAINT teammate_asks_via_check
    CHECK (via IN ('person', 'mention', 'agent', 'github'));
ALTER TABLE teammate_asks DROP CONSTRAINT teammate_asks_source;
ALTER TABLE teammate_asks ADD CONSTRAINT teammate_asks_source
    CHECK ((via IN ('person', 'github')) = (source_thread IS NULL));

CREATE TABLE github_issue_deliveries (
    delivery_id uuid PRIMARY KEY,
    repository_id bigint NOT NULL CHECK (repository_id > 0),
    issue_number bigint NOT NULL CHECK (issue_number > 0),
    teammate_ask_id bigint NOT NULL UNIQUE REFERENCES teammate_asks(id) ON DELETE RESTRICT,
    received_at timestamptz NOT NULL DEFAULT clock_timestamp()
);

CREATE FUNCTION github_issue_deliveries_immutable() RETURNS trigger LANGUAGE plpgsql AS $$
BEGIN
    RAISE EXCEPTION 'GitHub issue deliveries are immutable';
END
$$;
CREATE TRIGGER github_issue_deliveries_no_change
    BEFORE UPDATE OR DELETE ON github_issue_deliveries
    FOR EACH ROW EXECUTE FUNCTION github_issue_deliveries_immutable();
