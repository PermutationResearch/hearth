-- Allowing a refused name (docs/plans/guest-egress.md, E-11). A team member
-- asks for a name their machine was refused; an instance admin decides. The
-- approved names of a host are the truth for what hearth-host writes to its
-- approved file, and the control plane pushes them again whenever the host's
-- digest differs.
CREATE TABLE egress_allow_requests (
    id            uuid PRIMARY KEY,
    host_id       uuid NOT NULL REFERENCES hosts(id) ON DELETE CASCADE,
    team_id       uuid NOT NULL REFERENCES teams(id) ON DELETE CASCADE,
    -- A plain value: the request stays readable after its machine is gone.
    machine_id    uuid NOT NULL,
    name          text NOT NULL CHECK (length(name) BETWEEN 1 AND 253),
    requested_by  uuid REFERENCES users(id) ON DELETE SET NULL,
    requested_at  timestamptz NOT NULL DEFAULT clock_timestamp(),
    state         text NOT NULL DEFAULT 'pending'
                  CHECK (state IN ('pending', 'allowed', 'refused')),
    decided_by    uuid REFERENCES users(id) ON DELETE SET NULL,
    decided_at    timestamptz,
    CHECK ((state = 'pending') = (decided_at IS NULL))
);
-- One open question per name per host, however many machines ask it.
CREATE UNIQUE INDEX egress_allow_requests_one_pending
    ON egress_allow_requests (host_id, name) WHERE state = 'pending';

CREATE TABLE egress_allowed_names (
    host_id      uuid NOT NULL REFERENCES hosts(id) ON DELETE CASCADE,
    name         text NOT NULL CHECK (length(name) BETWEEN 1 AND 253),
    approved_by  uuid REFERENCES users(id) ON DELETE SET NULL,
    approved_at  timestamptz NOT NULL DEFAULT clock_timestamp(),
    PRIMARY KEY (host_id, name)
);
