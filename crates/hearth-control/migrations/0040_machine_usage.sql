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
