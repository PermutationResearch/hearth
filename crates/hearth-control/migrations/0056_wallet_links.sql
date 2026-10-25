-- Ownership links carry no signing keys and grant no payment authority.
CREATE TABLE wallet_link_challenges (
    id uuid PRIMARY KEY,
    person_id uuid NOT NULL REFERENCES users(id) ON DELETE RESTRICT,
    address text NOT NULL CHECK (address ~ '^0x[0-9a-f]{40}$'),
    chain_id bigint NOT NULL CHECK (chain_id BETWEEN 1 AND 9007199254740991),
    message text NOT NULL,
    expires_at bigint NOT NULL CHECK (expires_at > 0),
    used_at timestamptz,
    created_at timestamptz NOT NULL DEFAULT clock_timestamp()
);

CREATE TABLE wallet_links (
    id uuid PRIMARY KEY,
    person_id uuid NOT NULL REFERENCES users(id) ON DELETE RESTRICT,
    address text NOT NULL CHECK (address ~ '^0x[0-9a-f]{40}$'),
    chain_id bigint NOT NULL CHECK (chain_id BETWEEN 1 AND 9007199254740991),
    created_at timestamptz NOT NULL DEFAULT clock_timestamp(),
    unlinked_at timestamptz,
    UNIQUE(person_id,address,chain_id)
);
