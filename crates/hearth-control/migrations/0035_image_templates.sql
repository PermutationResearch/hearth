-- Private image templates (docs/plans/nix-grpc-builds.md, section 4).
--
-- A host materializes a staged build artifact into an image that is private
-- (hearth-host `image materialize`): it creates a machine from that image only
-- when the request names the artifact. A template gives such an image to one
-- team. Only that team's members list it, and they create machines from it
-- by the template's name. Images an operator imported from paths stay the
-- public base images, chosen by name as before.
--
-- A template is one build (its manifest digest). Every host that holds the
-- build has its own receipt, keyed by (host, artifact): artifact ids are each
-- host's own, so one build is a different artifact on every host. A template
-- is ready on exactly the hosts that have a receipt for it.
CREATE TABLE image_templates (
    id               uuid PRIMARY KEY,
    team_id          uuid NOT NULL REFERENCES teams(id) ON DELETE RESTRICT,
    name             text NOT NULL CHECK (name ~ '^[a-z]([a-z0-9-]{0,38}[a-z0-9])?$'),
    manifest_sha256  text NOT NULL CHECK (manifest_sha256 ~ '^[0-9a-f]{64}$'),
    os               text NOT NULL CHECK (os IN ('ubuntu', 'nixos')),
    size_gib         integer NOT NULL CHECK (size_gib > 0),
    system           text NOT NULL CHECK (system IN ('aarch64-linux', 'x86_64-linux')),
    -- As the build recorded it, from the first receipt.
    provenance       jsonb NOT NULL,
    created_by       uuid REFERENCES users(id) ON DELETE RESTRICT,
    created_at       timestamptz NOT NULL DEFAULT clock_timestamp(),
    UNIQUE (team_id, name)
);

CREATE TABLE template_hosts (
    host_id      uuid NOT NULL REFERENCES hosts(id) ON DELETE RESTRICT,
    artifact     text NOT NULL CHECK (artifact ~ '^[0-9a-f]{32}$'),
    template_id  uuid NOT NULL REFERENCES image_templates(id) ON DELETE RESTRICT,
    -- The image's name on that host, which machine creates send it.
    host_image   text NOT NULL CHECK (host_image ~ '^[a-z]([a-z0-9-]{0,38}[a-z0-9])?$'),
    -- The host's receipt, as it answered.
    receipt      jsonb NOT NULL,
    recorded_at  timestamptz NOT NULL DEFAULT clock_timestamp(),
    PRIMARY KEY (host_id, artifact),
    UNIQUE (template_id, host_id)
);
