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
with open(os.path.expanduser('~/qualification-jans/qualification-client.json')) as f:
    client = json.load(f)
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

auth_base = 'http://127.0.0.1:8008'
resource = auth_base + '/mcp'
metadata = s.get(auth_base + '/.well-known/oauth-authorization-server', timeout=20).json()
auth_issuer = metadata['issuer']
token_endpoint = metadata['token_endpoint']
print('FastMCP issuer:', auth_issuer)
print('FastMCP advertises id-jag:', 'urn:ietf:params:oauth:grant-profile:id-jag' in metadata.get('authorization_grant_profiles_supported', []))

def issue_jag(target, audience=None):
    response = s.post(base + '/jans-auth/restv1/token', auth=(client['client_id'], client['client_secret']), data={
        'grant_type': 'urn:ietf:params:oauth:grant-type:token-exchange',
        'requested_token_type': 'urn:ietf:params:oauth:token-type:id-jag',
        'subject_token_type': 'urn:ietf:params:oauth:token-type:id_token',
        'subject_token': identity, 'audience': audience or auth_issuer, 'resource': target, 'scope': 'openid',
    }, timeout=30)
    print('IdP exchange status:', response.status_code)
    response.raise_for_status()
    return response.json()['access_token']

def exchange(jag):
    return s.post(token_endpoint, data={
        'client_id': client['client_id'],
        'grant_type': 'urn:ietf:params:oauth:grant-type:jwt-bearer',
        'assertion': jag, 'resource': resource,
    }, timeout=30)

scope_jag = issue_jag(resource)
scope_test = s.post(token_endpoint, data={
    'client_id': client['client_id'],
    'grant_type': 'urn:ietf:params:oauth:grant-type:jwt-bearer',
    'assertion': scope_jag, 'resource': resource, 'scope': 'forbidden_scope',
}, timeout=30)
print('ungranted scope exchange status:', scope_test.status_code)
if scope_test.ok:
    scoped_token = scope_test.json()['access_token'].split('.')[1]
    scoped_claims = json.loads(base64.urlsafe_b64decode(scoped_token + '=' * (-len(scoped_token) % 4)))
    scope_value = scoped_claims.get('scope', '')
    granted = scope_value.split() if isinstance(scope_value, str) else scope_value
    print('ungranted scope absent:', 'forbidden_scope' not in granted)
    if 'forbidden_scope' in granted:
        raise SystemExit('FAIL: ungranted scope was added')

jag = issue_jag(resource)
good = exchange(jag)
print('FastMCP exchange status:', good.status_code)
if not good.ok:
    print('FastMCP exchange error:', good.json().get('error'))
    raise SystemExit(1)
token = good.json()['access_token']
payload = token.split('.')[1]
claims = json.loads(base64.urlsafe_b64decode(payload + '=' * (-len(payload) % 4)))
id_payload = identity.split('.')[1]
id_claims = json.loads(base64.urlsafe_b64decode(id_payload + '=' * (-len(id_payload) % 4)))
print('subject matches signed-in test user:', claims.get('sub') == id_claims.get('sub'))
if claims.get('sub') != id_claims.get('sub'):
    raise SystemExit('FAIL: token subject mismatch')
aud = claims.get('aud')
print('issued token audience:', aud)
if not (aud == resource or isinstance(aud, list) and resource in aud):
    raise SystemExit('FAIL: token audience does not include intended resource')
replay = exchange(jag)
print('ID-JAG replay status:', replay.status_code)
if replay.ok:
    raise SystemExit('FAIL: replay accepted')
other_jag = issue_jag(auth_base + '/different-mcp')
wrong = exchange(other_jag)
print('wrong-resource exchange status:', wrong.status_code)
if wrong.ok:
    raise SystemExit('FAIL: wrong-resource grant accepted')
wrong_audience = exchange(issue_jag(resource, 'https://wrong.hearth.test/'))
print('wrong-audience exchange status:', wrong_audience.status_code)
if wrong_audience.ok:
    raise SystemExit('FAIL: wrong-audience grant accepted')
valid_jag = issue_jag(resource)
segments = valid_jag.split('.')
segments[2] = ('A' if segments[2][0] != 'A' else 'B') + segments[2][1:]
tampered = exchange('.'.join(segments))
print('tampered-signature exchange status:', tampered.status_code)
if tampered.ok:
    raise SystemExit('FAIL: tampered signature accepted')

headers = {'Authorization': 'Bearer ' + token, 'Accept': 'application/json, text/event-stream', 'Content-Type': 'application/json'}
unauth = s.post(resource, headers={'Accept': 'application/json, text/event-stream'}, json={
    'jsonrpc': '2.0', 'id': 0, 'method': 'tools/call', 'params': {'name': 'qualification_probe', 'arguments': {}}
}, timeout=30)
print('unauthenticated MCP call status:', unauth.status_code)
if unauth.status_code != 401:
    raise SystemExit('FAIL: unauthenticated MCP request was not denied')
init = s.post(resource, headers=headers, json={'jsonrpc': '2.0', 'id': 1, 'method': 'initialize', 'params': {
    'protocolVersion': '2025-03-26', 'capabilities': {}, 'clientInfo': {'name': 'hearth-qualification', 'version': '0.1'}
}}, timeout=30)
print('MCP initialize status:', init.status_code)
if not init.ok:
    raise SystemExit('FAIL: MCP initialize refused')
session = init.headers.get('mcp-session-id')
if session:
    headers['Mcp-Session-Id'] = session
    s.post(resource, headers=headers, json={'jsonrpc': '2.0', 'method': 'notifications/initialized'}, timeout=30)
call = s.post(resource, headers=headers, json={'jsonrpc': '2.0', 'id': 2, 'method': 'tools/call', 'params': {
    'name': 'qualification_probe', 'arguments': {}
}}, timeout=30)
print('MCP tools/call status:', call.status_code)
print('MCP tool result verified:', call.ok and 'qualification-ok' in call.text)
if not call.ok or 'qualification-ok' not in call.text:
    raise SystemExit('FAIL: MCP call did not return expected result')
