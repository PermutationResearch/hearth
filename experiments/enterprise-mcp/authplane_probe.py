import base64, datetime, hashlib, http.server, ipaddress, json, os, pathlib, secrets, signal, ssl, subprocess, sys, tempfile, threading, time, urllib.error, urllib.parse, urllib.request
from cryptography import x509
from cryptography.hazmat.primitives import hashes, serialization
from cryptography.hazmat.primitives.asymmetric import padding, rsa
from cryptography.x509.oid import NameOID

BASE = pathlib.Path.home() / 'hearth-authplane-qualification'
BINARY = BASE / 'authserver'
IDP = 'https://8.8.8.8:18443'
ROUTE_TEST = os.environ.get('HEARTH_AUTHPLANE_ROUTE_TEST') == '1'
ISSUER = 'https://authz.example.test' if ROUTE_TEST else 'http://127.0.0.1:19000'
RESOURCE = 'https://resource.example.test/mcp'
OTHER = 'https://other.example.test/mcp'
GRANT = 'urn:ietf:params:oauth:grant-type:jwt-bearer'
NOW = lambda: int(time.time())
enc = lambda b: base64.urlsafe_b64encode(b).rstrip(b'=').decode()
dec = lambda s: base64.urlsafe_b64decode(s + '=' * (-len(s) % 4))
opener = urllib.request.build_opener(urllib.request.ProxyHandler({}))
processes = []
links = subprocess.check_output(['/usr/sbin/ip', '-o', 'link', 'show'], text=True).splitlines()
if os.environ.get('HEARTH_QUALIFICATION_NETNS') != '1' or len(links) != 1 or ': lo:' not in links[0]:
    raise SystemExit('requires the disposable loopback-only network namespace')
if os.geteuid() == 0:
    raise SystemExit('run the fixture as an unprivileged user')
if hashlib.sha256(BINARY.read_bytes()).hexdigest() != 'fc4dc645f3db70cd0b4c3b0b40649fa033cdfafb5d1222533b4092b657366179':
    raise SystemExit('requires the checksum-verified AuthPlane v0.2.3 ARM64 binary')

def req(url, method='GET', obj=None, headers=None, form=None):
    headers = dict(headers or {})
    data = None
    if obj is not None:
        data = json.dumps(obj).encode(); headers['Content-Type'] = 'application/json'
    if form is not None:
        data = urllib.parse.urlencode(form).encode(); headers['Content-Type'] = 'application/x-www-form-urlencoded'
    r = urllib.request.Request(url, data=data, headers=headers, method=method)
    try:
        with opener.open(r, timeout=8) as response:
            raw = response.read(); status = response.status
    except urllib.error.HTTPError as e:
        raw = e.read(); status = e.code
    try: body = json.loads(raw) if raw else {}
    except (ValueError, UnicodeError): body = {}
    return status, body

def check(label, condition, status=None, error=None):
    print(json.dumps({'check': label, 'passed': bool(condition), 'status': status, 'error': error}), flush=True)
    if not condition: raise RuntimeError('check failed: ' + label)

def certs(tmp):
    ca_key = rsa.generate_private_key(public_exponent=65537, key_size=2048)
    now = datetime.datetime.now(datetime.timezone.utc)
    name = x509.Name([x509.NameAttribute(NameOID.COMMON_NAME, 'Hearth disposable provider test CA')])
    ca = (x509.CertificateBuilder().subject_name(name).issuer_name(name).public_key(ca_key.public_key())
          .serial_number(x509.random_serial_number()).not_valid_before(now-datetime.timedelta(minutes=1))
          .not_valid_after(now+datetime.timedelta(days=1)).add_extension(x509.BasicConstraints(ca=True, path_length=0), critical=True)
          .add_extension(x509.KeyUsage(True,False,False,False,False,True,True,False,False),critical=True).sign(ca_key,hashes.SHA256()))
    key = rsa.generate_private_key(public_exponent=65537, key_size=2048)
    leaf = (x509.CertificateBuilder().subject_name(x509.Name([x509.NameAttribute(NameOID.COMMON_NAME,'disposable-idp')]))
            .issuer_name(name).public_key(key.public_key()).serial_number(x509.random_serial_number())
            .not_valid_before(now-datetime.timedelta(minutes=1)).not_valid_after(now+datetime.timedelta(days=1))
            .add_extension(x509.SubjectAlternativeName([x509.IPAddress(ipaddress.ip_address('8.8.8.8'))]),critical=False)
            .add_extension(x509.ExtendedKeyUsage([x509.oid.ExtendedKeyUsageOID.SERVER_AUTH]),critical=False)
            .add_extension(x509.BasicConstraints(ca=False,path_length=None),critical=True).sign(ca_key,hashes.SHA256()))
    ca_path=tmp/'ca.pem'; leaf_path=tmp/'server.pem'; key_path=tmp/'server-key.pem'
    ca_path.write_bytes(ca.public_bytes(serialization.Encoding.PEM))
    leaf_path.write_bytes(leaf.public_bytes(serialization.Encoding.PEM))
    key_path.write_bytes(key.private_bytes(serialization.Encoding.PEM,serialization.PrivateFormat.PKCS8,serialization.NoEncryption()))
    return ca_path,leaf_path,key_path

def jwk(key,kid):
    p=key.public_key().public_numbers()
    return {'kty':'RSA','use':'sig','alg':'RS256','kid':kid,'n':enc(p.n.to_bytes((p.n.bit_length()+7)//8,'big')),'e':enc(p.e.to_bytes((p.e.bit_length()+7)//8,'big'))}

def jwt(key,kid,claims):
    a=enc(json.dumps({'alg':'RS256','typ':'oauth-id-jag+jwt','kid':kid},separators=(',',':')).encode())
    b=enc(json.dumps(claims,separators=(',',':')).encode()); message=(a+'.'+b).encode()
    return a+'.'+b+'.'+enc(key.sign(message,padding.PKCS1v15(),hashes.SHA256()))

def verified_claims(token):
    a,b,c=token.split('.'); header=json.loads(dec(a)); claims=json.loads(dec(b))
    status,keys=req('http://127.0.0.1:19000/.well-known/jwks.json')
    if status != 200: raise ValueError('authorization server JWKS unavailable')
    key=next(x for x in keys['keys'] if x['kid']==header['kid'])
    pub=rsa.RSAPublicNumbers(int.from_bytes(dec(key['e']),'big'),int.from_bytes(dec(key['n']),'big')).public_key() if key['kty']=='RSA' else None
    if pub is None:
        from cryptography.hazmat.primitives.asymmetric import ec
        pub=ec.EllipticCurvePublicNumbers(int.from_bytes(dec(key['x']),'big'),int.from_bytes(dec(key['y']),'big'),ec.SECP256R1()).public_key()
        from cryptography.hazmat.primitives.asymmetric.utils import encode_dss_signature
        raw=dec(c); sig=encode_dss_signature(int.from_bytes(raw[:32],'big'),int.from_bytes(raw[32:],'big'))
        pub.verify(sig,(a+'.'+b).encode(),ec.ECDSA(hashes.SHA256()))
    else: pub.verify(dec(c),(a+'.'+b).encode(),padding.PKCS1v15(),hashes.SHA256())
    return claims

def verify_access(token):
    claims=verified_claims(token)
    aud=claims.get('aud'); check('signed_access_token_bound_to_resource',RESOURCE in ([aud] if isinstance(aud,str) else aud),200)
    check('signed_access_token_subject',claims.get('sub')==IDP+':alice',200)
    check('signed_access_token_identity_issuer',claims.get('act',{}).get('sub')==IDP,200)
    check('signed_access_token_scope',claims.get('scope')=='tools/echo',200)
    check('access_token_short_lived',0<claims['exp']-claims['iat']<=300,200)
    return claims

with tempfile.TemporaryDirectory(prefix='fixture-',dir=BASE) as d:
    tmp=pathlib.Path(d); os.chmod(tmp,0o700)
    ca,leaf,tls_key=certs(tmp)
    signing={'key':rsa.generate_private_key(public_exponent=65537,key_size=2048),'kid':'test-key-1'}
    class Handler(http.server.BaseHTTPRequestHandler):
        def do_GET(self):
            body=json.dumps({'keys':[jwk(signing['key'],signing['kid'])]}).encode()
            if self.path!='/jwks': self.send_response(404); self.end_headers(); return
            self.send_response(200);self.send_header('Content-Type','application/json');self.send_header('Content-Length',str(len(body)));self.end_headers();self.wfile.write(body)
        def log_message(self,*args): pass
    server=http.server.ThreadingHTTPServer(('8.8.8.8',18443),Handler)
    context=ssl.SSLContext(ssl.PROTOCOL_TLS_SERVER);context.load_cert_chain(str(leaf),str(tls_key));server.socket=context.wrap_socket(server.socket,server_side=True)
    thread=threading.Thread(target=server.serve_forever,daemon=True);thread.start()
    class ResourceHandler(http.server.BaseHTTPRequestHandler):
        calls = 0
        def do_POST(self):
            try:
                scheme,token=self.headers.get('Authorization','').split(' ',1)
                if scheme != 'Bearer': raise ValueError('missing bearer')
                claims=verified_claims(token)
                aud=claims.get('aud'); audience=[aud] if isinstance(aud,str) else aud
                if claims.get('iss') != ISSUER or RESOURCE not in audience or claims['exp'] <= NOW() or 'tools/echo' not in claims.get('scope','').split():
                    raise ValueError('wrong resource or authority')
                request=json.loads(self.rfile.read(int(self.headers['Content-Length'])))
                if request.get('method') == 'initialize': result={'protocolVersion':'2025-06-18','capabilities':{'tools':{}},'serverInfo':{'name':'disposable-resource','version':'1'}}
                elif request.get('method') == 'tools/call':
                    ResourceHandler.calls+=1; result={'content':[{'type':'text','text':'fixture result'}]}
                else: raise ValueError('unsupported method')
                body=json.dumps({'jsonrpc':'2.0','id':request.get('id'),'result':result}).encode()
                self.send_response(200);self.send_header('Content-Type','application/json');self.send_header('Content-Length',str(len(body)));self.end_headers();self.wfile.write(body)
            except Exception:
                self.send_response(401);self.end_headers()
        def log_message(self,*args): pass
    resource_server=http.server.ThreadingHTTPServer(('127.0.0.1',19004),ResourceHandler)
    resource_thread=threading.Thread(target=resource_server.serve_forever,daemon=True);resource_thread.start()
    secret=secrets.token_hex(32);session=secrets.token_hex(32)
    env=dict(os.environ,AUTHPLANE_SERVER_ISSUER=ISSUER,AUTHPLANE_SERVER_ADDRESS='127.0.0.1:19000',AUTHPLANE_ADMIN_ADDRESS='127.0.0.1:19001',AUTHPLANE_ADMIN_API_KEY=secret,AUTHPLANE_SESSION_SECRET=session,AUTHPLANE_SESSION_SECURE='true' if ROUTE_TEST else 'false',AUTHPLANE_STORAGE_SQLITE_PATH=str(tmp/'auth.db'),AUTHPLANE_SIGNING_KEY_PATH=str(tmp/'keys'),AUTHPLANE_XAA_ENABLED='true',AUTHPLANE_XAA_REQUIRE_RESOURCE='true',AUTHPLANE_XAA_SUBJECT_MODE='strict',AUTHPLANE_XAA_TOKEN_EXPIRY='5m',SSL_CERT_FILE=str(ca),NO_PROXY='*')
    for name in ['HTTP_PROXY','HTTPS_PROXY','ALL_PROXY','http_proxy','https_proxy','all_proxy']: env.pop(name,None)
    log=(tmp/'server.log').open('w+')
    def start(port,admin):
        e=dict(env,AUTHPLANE_SERVER_ADDRESS='127.0.0.1:'+str(port),AUTHPLANE_ADMIN_ADDRESS='127.0.0.1:'+str(admin))
        proc=subprocess.Popen([str(BINARY),'serve'],cwd=tmp,env=e,stdout=log,stderr=subprocess.STDOUT); processes.append(proc)
        for _ in range(120):
            if proc.poll() is not None:
                print('server_failed',proc.returncode,flush=True);raise RuntimeError('server exited')
            try:
                status,_=req('http://127.0.0.1:'+str(port)+'/.well-known/oauth-authorization-server')
                if status==200:return proc
            except (OSError,urllib.error.URLError):pass
            time.sleep(.25)
        raise RuntimeError('server did not become ready')
    try:
        a=start(19000,19001)
        headers={'Authorization':'Bearer '+secret}
        def admin(path,obj=None,method='POST'):
            status,body=req('http://127.0.0.1:19001'+path,method,obj,headers)
            if status not in (200,201,204): print(json.dumps({'admin_path':path,'status':status,'error':body.get('error'),'message':body.get('message')}),flush=True);raise RuntimeError('admin setup failed')
            return body
        idp=admin('/admin/idps',{'name':'Disposable IdP','issuer':IDP,'jwks_uri':IDP+'/jwks','audience':ISSUER})
        idp_id=idp['id']
        for slug,uri in [('one',RESOURCE),('two',OTHER)]:
            admin('/admin/resources',{'slug':slug,'uri':uri,'backend_kind':'mint','display_name':slug,'scopes':[{'name':'tools/echo'},{'name':'tools/write'}]})
        client=admin('/admin/clients',{'client_name':'disposable-agent','redirect_uris':['http://127.0.0.1/callback'],'grant_types':[GRANT],'token_endpoint_auth_method':'client_secret_basic','scope':'tools/echo tools/write'})
        cid=client['client_id']; client_secret=client['client_secret']
        admin('/admin/xaa/policies',{'name':'only-one-resource','idp_id':idp_id,'client_ids':[cid],'scopes':['tools/echo'],'resources':[RESOURCE]})
        mapping=admin('/admin/xaa/subject-mappings',{'idp_id':idp_id,'idp_subject':'alice'})
        def assertion(subject='alice',aud=ISSUER,resource=RESOURCE,scope='tools/echo',expiry=None,key=None,kid=None,issuer=IDP):
            now=NOW(); claims={'iss':issuer,'aud':aud,'sub':subject,'client_id':cid,'jti':secrets.token_hex(16),'iat':now,'exp':expiry if expiry is not None else now+120,'resource':resource,'scope':scope}
            return jwt(key or signing['key'],kid or signing['kid'],claims)
        def exchange(assertion,resource=RESOURCE,scope='tools/echo',port=19000):
            auth=base64.b64encode((cid+':'+client_secret).encode()).decode()
            return req('http://127.0.0.1:'+str(port)+'/oauth/token','POST',headers={'Authorization':'Basic '+auth},form={'grant_type':GRANT,'assertion':assertion,'resource':resource,'scope':scope})
        def token_operation(path,token):
            auth=base64.b64encode((cid+':'+client_secret).encode()).decode()
            return req('http://127.0.0.1:19000'+path,'POST',headers={'Authorization':'Basic '+auth},form={'token':token})
        good=assertion(); status,body=exchange(good); check('allowed_exchange',status==200,status,body.get('error'))
        access=body['access_token']; verify_access(access)
        status,keys=req('http://127.0.0.1:19000/.well-known/jwks.json');check('live_hearth_jwks_available',status==200,status)
        test_bin=os.environ.get('HEARTH_AUTHPLANE_TEST_BIN')
        if not test_bin: raise RuntimeError('set HEARTH_AUTHPLANE_TEST_BIN to the compiled Hearth unit-test binary')
        test_env=dict(os.environ,HEARTH_TEST_AUTHPLANE_TOKEN=access,HEARTH_TEST_AUTHPLANE_JWKS=json.dumps(keys))
        if ROUTE_TEST:
            args=[test_bin,'--exact','live_authplane_token_authenticates_through_mcp_route','--ignored','--nocapture']
            marker='AUTHPLANE_LIVE_ROUTE_OK'
        else:
            args=[test_bin,'--exact','enterprise_mcp::tests::authplane_identity_requires_pinned_provenance_and_federated_subject','--nocapture']
            marker='AUTHPLANE_LIVE_VERIFIER_OK'
        live=subprocess.run(args,env=test_env,capture_output=True,text=True,timeout=30)
        check('hearth_verifies_live_provider_token',live.returncode==0 and marker in live.stdout,live.returncode)
        status,body=token_operation('/oauth/introspect',access)
        check('issued_token_introspects_active',status==200 and body.get('active') is True,status,body.get('error'))
        def call_resource(token,method):
            return req('http://127.0.0.1:19004/mcp','POST',{'jsonrpc':'2.0','id':1,'method':method,'params':{}},{'Authorization':'Bearer '+token})
        status,_=call_resource(access,'initialize');check('mcp_resource_initializes_with_access_token',status==200,status)
        status,_=call_resource(access,'tools/call');check('mcp_resource_accepts_scoped_call',status==200 and ResourceHandler.calls==1,status)
        b=start(19002,19003)
        status,body=exchange(good,port=19002); check('cross_process_replay_denied',status!=200,status,body.get('error'))
        for label,grant,resource,scope in [
            ('wrong_resource_denied',assertion(),OTHER,'tools/echo'),
            ('policy_resource_denied',assertion(resource=OTHER),OTHER,'tools/echo'),
            ('scope_escalation_denied',assertion(),'https://resource.example.test/mcp','tools/write'),
            ('wrong_audience_denied',assertion(aud='https://other-as.example.test'),RESOURCE,'tools/echo'),
            ('expired_assertion_denied',assertion(expiry=NOW()-120),RESOURCE,'tools/echo'),
            ('unknown_issuer_denied',assertion(issuer='https://unknown.example.test'),RESOURCE,'tools/echo'),
            ('tampered_signature_denied',assertion(key=rsa.generate_private_key(public_exponent=65537,key_size=2048)),RESOURCE,'tools/echo'),
            ('unmapped_subject_denied',assertion(subject='bob'),RESOURCE,'tools/echo')]:
            status,body=exchange(grant,resource,scope);check(label,status!=200,status,body.get('error'))
        admin('/admin/xaa/policies',{'name':'second-resource-fixture','idp_id':idp_id,'client_ids':[cid],'scopes':['tools/echo'],'resources':[OTHER]})
        status,other=exchange(assertion(resource=OTHER),resource=OTHER);check('second_resource_token_issued',status==200,status,other.get('error'))
        status,_=call_resource(other['access_token'],'tools/call');check('mcp_resource_rejects_other_audience',status==401 and ResourceHandler.calls==1,status)
        a.terminate();a.wait(timeout=10);a=start(19000,19001)
        status,body=exchange(good);check('restart_replay_denied',status!=200,status,body.get('error'))
        old_key,old_kid=signing['key'],signing['kid']
        signing['key']=rsa.generate_private_key(public_exponent=65537,key_size=2048);signing['kid']='test-key-2'
        refresh=admin('/admin/idps/'+idp_id+'/refresh-keys',{})
        status,body=exchange(assertion());check('rotated_idp_key_accepted_after_refresh',status==200,status,body.get('error'))
        status,body=exchange(assertion(key=old_key,kid=old_kid));check('retired_idp_key_denied_after_refresh',status!=200,status,body.get('error'))
        admin('/admin/xaa/subject-mappings/'+mapping['id'],method='DELETE')
        status,body=exchange(assertion());check('deleted_subject_mapping_denied',status!=200,status,body.get('error'))
        status,_=call_resource(access,'tools/call');check('offline_resource_accepts_previous_token_until_expiry',status==200,status)
        status,body=token_operation('/oauth/introspect',access)
        check('introspection_available_after_mapping_deletion',status==200,status,body.get('error'))
        print(json.dumps({'observation':'token_active_after_mapping_deletion','active':body.get('active')}),flush=True)
        status,body=token_operation('/oauth/revoke',access);check('explicit_token_revocation_accepted',status==200,status,body.get('error'))
        status,body=token_operation('/oauth/introspect',access);check('revoked_token_introspects_inactive',status==200 and body.get('active') is False,status,body.get('error'))
        status,_=call_resource(access,'tools/call');check('offline_resource_accepts_revoked_token_until_expiry',status==200,status)
        print(json.dumps({'check':'previous_access_token_offboarding_window','seconds':max(0,verify_access(access)['exp']-NOW()),'note':'offline JWT validation cannot observe revocation; real enterprise IdP offboarding not tested'}),flush=True)
        print('AUTHPLANE_FIXTURE_COMPLETE',flush=True)
    finally:
        for proc in processes:
            if proc.poll() is None: proc.terminate()
        for proc in processes:
            try:proc.wait(timeout=10)
            except subprocess.TimeoutExpired:proc.kill();proc.wait()
        resource_server.shutdown();resource_server.server_close();resource_thread.join(timeout=5)
        server.shutdown();server.server_close();thread.join(timeout=5);log.close()
