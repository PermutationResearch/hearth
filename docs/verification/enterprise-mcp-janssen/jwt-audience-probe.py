import json
import os
import base64
import hashlib
import requests
import ssl
from html.parser import HTMLParser
from urllib.parse import urljoin, urlparse, parse_qs
from requests.adapters import HTTPAdapter
from cryptography.hazmat.primitives.asymmetric import rsa, padding
from cryptography.hazmat.primitives import hashes

class DemoCAAdapter(HTTPAdapter):
    def init_poolmanager(self, *args, **kwargs):
        context = ssl.create_default_context()
        context.verify_flags &= ~ssl.VERIFY_X509_STRICT
        kwargs['ssl_context'] = context
        return super().init_poolmanager(*args, **kwargs)

base = 'https://jans.hearth.test'
ca = os.path.expanduser('~/qualification-jans/jans-aio-demo/templates/ca.crt')
s = requests.Session()
s.mount('https://', DemoCAAdapter())
s.verify = ca
s.trust_env = False
r = s.post(base + '/jans-auth/restv1/register', json={
    'application_type': 'web',
    'redirect_uris': ['http://127.0.0.1:37621/callback'],
    'response_types': ['code'],
    'grant_types': ['authorization_code', 'urn:ietf:params:oauth:grant-type:token-exchange', 'urn:ietf:params:oauth:grant-type:jwt-bearer'],
    'token_endpoint_auth_method': 'client_secret_basic',
    'scope': 'openid profile email',
    'additional_audience': ['https://mcp.hearth.test/'],
    'access_token_as_jwt': True,
}, timeout=20)
print('registration status:', r.status_code)
if not r.ok:
    print('registration error:', r.json().get('error'))
    raise SystemExit(1)
client = r.json()
path = os.path.expanduser('~/qualification-jans/qualification-client.json')
fd = os.open(path, os.O_WRONLY | os.O_CREAT | os.O_TRUNC, 0o600)
with os.fdopen(fd, 'w') as f:
    json.dump(client, f)
print('grant types:', client.get('grant_types'))
print('registered additional audience:', client.get('additional_audience'))
print('registered jwt access tokens:', client.get('access_token_as_jwt'))
verifier = 'qualification-verifier-0123456789-0123456789-abcdef'
challenge = base64.urlsafe_b64encode(hashlib.sha256(verifier.encode()).digest()).rstrip(b'=').decode()
r = s.get(base + '/jans-auth/restv1/authorize', params={
    'response_type': 'code', 'client_id': client['client_id'],
    'redirect_uri': 'http://127.0.0.1:37621/callback', 'scope': 'openid profile email',
    'state': 'qualification-state', 'nonce': 'qualification-nonce',
    'code_challenge': challenge, 'code_challenge_method': 'S256',
}, timeout=30)
print('authorization status:', r.status_code)
print('authorization final path:', requests.utils.urlparse(r.url).path)

class FormParser(HTMLParser):
    def __init__(self):
        super().__init__()
        self.fields = {}
        self.action = ''
    def handle_starttag(self, tag, attrs):
        attrs = dict(attrs)
        if tag == 'form':
            self.action = attrs.get('action', '')
            print('form method:', attrs.get('method', 'GET'), 'action path:', requests.utils.urlparse(attrs.get('action', '')).path)
        if tag == 'input':
            print('input:', attrs.get('type', 'text'), attrs.get('name', ''))
            if attrs.get('name'):
                self.fields[attrs['name']] = attrs.get('value', '')
        if tag in ('button', 'select'):
            print(tag + ':', attrs.get('type', ''), attrs.get('name', ''), attrs.get('value', ''))
            if tag == 'button' and attrs.get('name'):
                self.fields[attrs['name']] = attrs.get('value', '')
        if tag == 'a':
            print('link id:', attrs.get('id', ''), 'name:', attrs.get('name', ''), 'onclick:', bool(attrs.get('onclick')))

form = FormParser()
form.feed(r.text)
with open(os.path.expanduser('~/qualification-jans/jans-aio-demo/templates/configuration.json')) as f:
    password = json.load(f)['_secret']['admin_password']
form.fields['loginForm:username'] = 'admin'
form.fields['loginForm:password'] = password
r = s.post(urljoin(r.url, form.action), data=form.fields, timeout=30, allow_redirects=False)
for _ in range(12):
    print('login response status:', r.status_code)
    location = r.headers.get('Location')
    if not location:
        consent = FormParser()
        consent.feed(r.text)
        if 'authorizeForm' not in consent.fields:
            raise SystemExit('unexpected authorization form')
        consent.fields['authorizeForm:allowButton'] = 'authorizeForm:allowButton'
        r = s.post(urljoin(r.url, consent.action), data=consent.fields, timeout=30, allow_redirects=False)
        continue
    target = urljoin(r.url, location)
    parsed = urlparse(target)
    if parsed.hostname == '127.0.0.1':
        query = parse_qs(parsed.query)
        if 'code' not in query:
            print('authorization error:', query.get('error', ['unknown'])[0])
            raise SystemExit(1)
        break
    r = s.get(target, timeout=30, allow_redirects=False)
else:
    raise SystemExit('too many redirects')
r = s.post(base + '/jans-auth/restv1/token', auth=(client['client_id'], client['client_secret']), data={
    'grant_type': 'authorization_code', 'code': query['code'][0],
    'redirect_uri': 'http://127.0.0.1:37621/callback', 'code_verifier': verifier,
}, timeout=30)
print('code exchange status:', r.status_code)
if not r.ok:
    print('code exchange error:', r.json().get('error'))
    raise SystemExit(1)
identity = r.json().get('id_token')
print('identity assertion received:', bool(identity))
if not identity:
    raise SystemExit(1)
r = s.post(base + '/jans-auth/restv1/token', auth=(client['client_id'], client['client_secret']), data={
    'grant_type': 'urn:ietf:params:oauth:grant-type:token-exchange',
    'requested_token_type': 'urn:ietf:params:oauth:token-type:id-jag',
    'subject_token_type': 'urn:ietf:params:oauth:token-type:id_token',
    'subject_token': identity, 'audience': base, 'resource': 'https://mcp.hearth.test/',
    'scope': 'openid',
}, timeout=30)
print('id-jag exchange status:', r.status_code)
if not r.ok:
    print('id-jag exchange error:', r.json().get('error'))
    raise SystemExit(1)
result = r.json()
jag = result.get('access_token', '')
print('issued token type:', result.get('issued_token_type'))
print('id-jag received:', bool(jag))
if not jag:
    raise SystemExit(1)
payload = jag.split('.')[1]
claims = json.loads(base64.urlsafe_b64decode(payload + '=' * (-len(payload) % 4)))
print('id-jag issuer matches:', claims.get('iss') == base)
print('id-jag audience matches:', claims.get('aud') == base or base in (claims.get('aud') if isinstance(claims.get('aud'), list) else []))
print('id-jag resource matches:', claims.get('resource') == 'https://mcp.hearth.test/')
r = s.post(base + '/jans-auth/restv1/token', auth=(client['client_id'], client['client_secret']), data={
    'grant_type': 'urn:ietf:params:oauth:grant-type:jwt-bearer', 'assertion': jag,
    'resource': 'https://mcp.hearth.test/',
}, timeout=30)
print('resource token exchange status:', r.status_code)
if not r.ok:
    print('resource token exchange error:', r.json().get('error'))
    raise SystemExit(1)
token = r.json()
print('access token received:', bool(token.get('access_token')))
print('access token lifetime:', token.get('expires_in'))
print('access token type:', token.get('token_type'))
access = token.get('access_token', '')
print('access token has JWT structure:', len(access.split('.')) == 3)
if len(access.split('.')) == 3:
    raw = access.split('.')[1]
    access_claims = json.loads(base64.urlsafe_b64decode(raw + '=' * (-len(raw) % 4)))
    print('unverified access-token audience:', access_claims.get('aud'))
    header_raw, body_raw, sig_raw = access.split('.')
    decode = lambda value: base64.urlsafe_b64decode(value + '=' * (-len(value) % 4))
    header = json.loads(decode(header_raw))
    discovery = s.get(base + '/.well-known/openid-configuration', timeout=20).json()
    keys = s.get(discovery['jwks_uri'], timeout=20).json()['keys']
    key = next(k for k in keys if k.get('kid') == header['kid'])
    if header.get('alg') != 'RS256' or key.get('kty') != 'RSA':
        raise SystemExit('unsupported JWT signing algorithm for qualification')
    public_key = rsa.RSAPublicNumbers(int.from_bytes(decode(key['e']), 'big'), int.from_bytes(decode(key['n']), 'big')).public_key()
    public_key.verify(decode(sig_raw), (header_raw + '.' + body_raw).encode(), padding.PKCS1v15(), hashes.SHA256())
    print('access-token signature verifies:', True)
metadata = s.get(base + '/.well-known/openid-configuration', timeout=20).json()
introspection = metadata.get('introspection_endpoint')
if introspection:
    ir = s.post(introspection, auth=(client['client_id'], client['client_secret']), data={'token': access}, timeout=20)
    print('introspection HTTP:', ir.status_code)
    if ir.ok:
        info = ir.json()
        print('introspection active:', info.get('active'))
        print('introspection fields:', ','.join(sorted(info.keys())))
        print('introspection audience:', info.get('aud'))
        print('introspection audience matches client ID:', info.get('aud') == client['client_id'])
        print('introspection resource:', info.get('resource'))
        print('introspection resource matches:', info.get('resource') == 'https://mcp.hearth.test/')
        aud = info.get('aud')
        print('introspection audience contains resource:', aud == 'https://mcp.hearth.test/' or isinstance(aud, list) and 'https://mcp.hearth.test/' in aud)

wrong = s.post(base + '/jans-auth/restv1/token', auth=(client['client_id'], client['client_secret']), data={
    'grant_type': 'urn:ietf:params:oauth:grant-type:token-exchange',
    'requested_token_type': 'urn:ietf:params:oauth:token-type:id-jag',
    'subject_token_type': 'urn:ietf:params:oauth:token-type:id_token',
    'subject_token': identity, 'audience': 'https://wrong.hearth.test/',
    'resource': 'https://mcp.hearth.test/', 'scope': 'openid',
}, timeout=30)
print('wrong-audience ID-JAG request status:', wrong.status_code)
if wrong.ok:
    bad_jag = wrong.json()['access_token']
    refusal = s.post(base + '/jans-auth/restv1/token', auth=(client['client_id'], client['client_secret']), data={
        'grant_type': 'urn:ietf:params:oauth:grant-type:jwt-bearer', 'assertion': bad_jag,
    }, timeout=30)
    print('wrong-audience ID-JAG exchange status:', refusal.status_code)
    if refusal.ok:
        raise SystemExit('FAIL: resource server accepted wrong audience')

other_resource = 'https://other-mcp.hearth.test/'
wrong_resource_jag = s.post(base + '/jans-auth/restv1/token', auth=(client['client_id'], client['client_secret']), data={
    'grant_type': 'urn:ietf:params:oauth:grant-type:token-exchange',
    'requested_token_type': 'urn:ietf:params:oauth:token-type:id-jag',
    'subject_token_type': 'urn:ietf:params:oauth:token-type:id_token',
    'subject_token': identity, 'audience': base, 'resource': other_resource, 'scope': 'openid',
}, timeout=30)
print('other-resource ID-JAG request status:', wrong_resource_jag.status_code)
if wrong_resource_jag.ok:
    other_jag = wrong_resource_jag.json()['access_token']
    other_claims = json.loads(decode(other_jag.split('.')[1]))
    print('other-resource ID-JAG carries other resource:', other_claims.get('resource') == other_resource)
    cross = s.post(base + '/jans-auth/restv1/token', auth=(client['client_id'], client['client_secret']), data={
        'grant_type': 'urn:ietf:params:oauth:grant-type:jwt-bearer', 'assertion': other_jag,
        'resource': 'https://mcp.hearth.test/',
    }, timeout=30)
    print('mismatched-resource exchange status:', cross.status_code)
    if cross.ok:
        cross_token = cross.json()['access_token']
        cross_parts = cross_token.split('.')
        if len(cross_parts) == 3:
            cross_payload = json.loads(decode(cross_parts[1]))
            print('mismatched-resource token audience:', cross_payload.get('aud'))
        raise SystemExit('FAIL: resource server accepted mismatched resource')
