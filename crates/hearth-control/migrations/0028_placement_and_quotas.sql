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
