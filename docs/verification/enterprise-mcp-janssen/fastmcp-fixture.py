import json
import os
import secrets

from fastmcp import FastMCP
from fastmcp.server.auth import IdentityAssertion, OAuthProxy
from fastmcp.server.auth.providers.jwt import JWTVerifier

with open(os.path.expanduser('~/qualification-jans/qualification-client.json')) as source:
    client = json.load(source)

issuer = 'https://jans.hearth.test'
discovery_keys = issuer + '/jans-auth/restv1/jwks'
verifier = JWTVerifier(jwks_uri=discovery_keys, issuer=issuer, audience=client['client_id'])
auth = OAuthProxy(
    upstream_authorization_endpoint=issuer + '/jans-auth/restv1/authorize',
    upstream_token_endpoint=issuer + '/jans-auth/restv1/token',
    upstream_client_id=client['client_id'],
    upstream_client_secret=client['client_secret'],
    token_verifier=verifier,
    base_url='http://127.0.0.1:8008',
    jwt_signing_key=secrets.token_urlsafe(48),
    identity_assertion=IdentityAssertion(
        trusted_issuers=[issuer],
        jwks_uris={issuer: discovery_keys},
        algorithm='RS256',
    ),
)
mcp = FastMCP('Hearth qualification fixture', auth=auth)

@mcp.tool
def qualification_probe() -> str:
    return 'qualification-ok'

mcp.run(transport='http', host='127.0.0.1', port=8008, show_banner=False)
