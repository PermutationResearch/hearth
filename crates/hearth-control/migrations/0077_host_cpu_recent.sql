-- Host cards (the console's Hosts page): the CPU a host's machines used at
-- each of its last 40 usage reports, in thousandths of a vCPU, for a
-- sparkline. Kept per host at the report, because machines' own histories
-- carry no time and are cleared when a machine stops, so they cannot be summed
-- afterwards. A report where a running machine had no rate adds no point.
ALTER TABLE hosts
    ADD COLUMN cpu_recent integer[] NOT NULL DEFAULT '{}'
        CHECK (cardinality(cpu_recent) <= 40);
