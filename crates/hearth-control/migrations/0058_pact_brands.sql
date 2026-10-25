-- Operator-registered remote Brands. Audience is assigned by the Provider,
-- never inferred from the card or interface URL. Card snapshots pin endpoints.
CREATE TABLE pact_brands (
    id uuid PRIMARY KEY,
    card_url text NOT NULL UNIQUE,
    audience text NOT NULL CHECK (length(audience) > 0),
    card jsonb NOT NULL CHECK (jsonb_typeof(card) = 'object'),
    enabled boolean NOT NULL DEFAULT true,
    created_at timestamptz NOT NULL DEFAULT clock_timestamp()
);
