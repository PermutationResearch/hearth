-- Verifying a gateway grant takes its row FOR SHARE and revoking it takes the
-- row FOR UPDATE, so that a revocation cannot slip between a verifier's checks.
-- A locking read needs UPDATE on the table, which the serving role does not
-- hold here: native_gateway_grants is append-only, and db::apply_runtime_grants
-- takes UPDATE back from every table an append-only trigger guards. This
-- function takes the lock as the owner and writes nothing; the serving role
-- still cannot update a grant.
CREATE FUNCTION native_gateway_grant_lock(p_jti uuid, p_exclusive boolean)
RETURNS SETOF native_gateway_grants
LANGUAGE plpgsql SECURITY DEFINER SET search_path = public, pg_temp AS $$
BEGIN
    IF p_exclusive THEN
        RETURN QUERY SELECT * FROM native_gateway_grants WHERE jti = p_jti FOR UPDATE;
    ELSE
        RETURN QUERY SELECT * FROM native_gateway_grants WHERE jti = p_jti FOR SHARE;
    END IF;
END
$$;

-- Only the serving role may call it (db::apply_runtime_grants grants it).
REVOKE ALL ON FUNCTION native_gateway_grant_lock(uuid, boolean) FROM PUBLIC;
