-- A provider is an immutable thread identity, separate from the model route.
ALTER TABLE threads ADD COLUMN provider text NOT NULL DEFAULT 'builtin'
    CHECK (provider IN ('builtin', 'codex', 'claude_agent', 'synthetic'));
-- Existing history predates descriptor pinning. Label it honestly instead of
-- inventing a digest for an artifact or policy that was never recorded.
ALTER TABLE threads ADD COLUMN provider_binding jsonb NOT NULL DEFAULT
    '{"version":0,"provider":"builtin","legacy":true}'::jsonb;
ALTER TABLE threads ADD CONSTRAINT provider_binding_matches_id CHECK (
    coalesce(provider_binding->'snapshot'->'descriptor'->>'id' = provider, false)
    OR (provider = 'builtin' AND provider_binding =
        '{"version":0,"provider":"builtin","legacy":true}'::jsonb));
ALTER TABLE routines ADD COLUMN provider text NOT NULL DEFAULT 'builtin'
    CHECK (provider IN ('builtin', 'codex', 'claude_agent', 'synthetic'));
ALTER TABLE teammates ADD COLUMN provider text NOT NULL DEFAULT 'builtin'
    CHECK (provider IN ('builtin', 'codex', 'claude_agent', 'synthetic'));
CREATE FUNCTION hearth_immutable_provider_binding() RETURNS trigger LANGUAGE plpgsql AS $$
BEGIN
    IF NEW.provider IS DISTINCT FROM OLD.provider
       OR NEW.provider_binding IS DISTINCT FROM OLD.provider_binding
       OR NEW.model IS DISTINCT FROM OLD.model THEN
        RAISE EXCEPTION 'thread provider binding and model route are immutable; create a new thread';
    END IF;
    RETURN NEW;
END;
$$;
CREATE TRIGGER threads_provider_binding_immutable BEFORE UPDATE ON threads
    FOR EACH ROW EXECUTE FUNCTION hearth_immutable_provider_binding();
