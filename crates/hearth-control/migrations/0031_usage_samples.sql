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
