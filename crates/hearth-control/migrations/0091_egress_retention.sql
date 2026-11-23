-- The request log is an operational record and expires (docs/decisions/
-- guest-egress.md): at the query budget one machine can write 1.4 million DNS
-- rows a day. Refusals that matter are kept for good as audit_events. Rows still
-- cannot be rewritten: UPDATE stays refused, and the serving role loses it.
DROP TRIGGER egress_requests_append_only ON egress_requests;
CREATE TRIGGER egress_requests_no_update BEFORE UPDATE ON egress_requests
    FOR EACH ROW EXECUTE FUNCTION threads_append_only();

-- Measured on 3 million rows (705 MB): finding what has expired took 360 ms
-- without this and 0.02 ms with it (64 MB), and it runs on every sampler tick.
CREATE INDEX egress_requests_at ON egress_requests (at);
