-- Browser sign-in. A web login has no CLI loopback leg: the callback creates
-- the session directly and sets it as an HttpOnly cookie. Sessions record
-- which way they were made, and each kind is accepted only on its own path:
-- CLI sessions as a bearer token, web sessions as the cookie.

ALTER TABLE login_requests
    ADD COLUMN kind text NOT NULL DEFAULT 'cli' CHECK (kind IN ('cli', 'web')),
    ADD COLUMN web_return_to text,
    ALTER COLUMN cli_redirect_uri DROP NOT NULL,
    ALTER COLUMN cli_state DROP NOT NULL,
    ALTER COLUMN cli_code_challenge DROP NOT NULL,
    ADD CONSTRAINT login_requests_kind_fields CHECK (
        (kind = 'cli' AND cli_redirect_uri IS NOT NULL AND cli_state IS NOT NULL
                      AND cli_code_challenge IS NOT NULL AND web_return_to IS NULL)
     OR (kind = 'web' AND web_return_to IS NOT NULL AND cli_redirect_uri IS NULL
                      AND cli_state IS NULL AND cli_code_challenge IS NULL)
    );

ALTER TABLE sessions
    ADD COLUMN kind text NOT NULL DEFAULT 'cli' CHECK (kind IN ('cli', 'web'));
