-- The pool's free space as the host's latest usage report gave it
-- (docs/plans/machine-aware-tools.md, slice 1). `machine_status` turns it,
-- with `disk_gib_total`, into a level (`ok`, `low`, `critical`) and never shows
-- the bytes: a host is shared between teams. NULL until a report carries it.
ALTER TABLE hosts
    ADD COLUMN pool_available_bytes bigint CHECK (pool_available_bytes >= 0),
    ADD COLUMN pool_sampled_at timestamptz;
