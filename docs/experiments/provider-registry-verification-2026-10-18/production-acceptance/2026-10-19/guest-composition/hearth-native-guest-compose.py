"""Audited one-guest fixture. Run as root in fcnest with the reviewed archive on stdin."""
from pathlib import Path
import base64,datetime,grp,hashlib,io,json,os,pwd,re,resource,shlex,shutil,signal,subprocess,sys,tarfile,threading,time,traceback,uuid

assert os.geteuid()==0
spec=json.loads(Path(sys.argv[1]).read_text())
candidate=Path(spec['candidate']); evidence=candidate/('guest-compose-'+time.strftime('%Y%m%dT%H%M%SZ',time.gmtime()))
evidence.mkdir(mode=0o700)
stage=Path('/var/lib/hearth-native-cleanup-20261018');state=stage/'host-state';backing=stage/'backing.img'
pool='hearthnativecompose20261019';name='m-202610190001';login='hthprovider20261018'
host=Path('/home/cno.guest/hearth-account-cutover-20261018-RwslHdXf/frozen/release/hearth-host')
host_pin='457916027848df8fcb9af89d1344a5b982758bebb87c6e7c1a3511a06ba28bd4'
manifest_pin='46de6edcf3f1ef106d16f4d8c4ebc9802dfcca489de282749ad63390ee156e4b'
archive_pin='4a657dbb02acb76429e9327e6c3a1cbaa4fb3bb31ebbe10d1f72f41a9dca1bb8'
fixed='/usr/local/libexec/hearth-guest-launcher relay --socket /run/hearth-provider/control.sock'
guard='/usr/local/libexec/hearth-native-fixture-relay'
hh=[str(host),'--root',str(state),'--pool',pool,'--boot-timeout-secs','90','--stop-timeout-secs','15']
owned=False;created=False;control=None;error=None;cleanup_errors=[];cert_record=None;db_clean=None;databases_before=None

class DiagnosticComplete(Exception):pass

def run(args,**kw):
 kw.setdefault('input',b'')
 r=subprocess.run(args,capture_output=True,timeout=kw.pop('timeout',90),**kw)
 if r.returncode:raise RuntimeError('command failed '+repr(args[:7])+': '+r.stderr.decode(errors='replace')[-2000:])
 return r.stdout
def rpc(request):
 r=json.loads(run(hh+['rpc'],input=json.dumps(request).encode()))
 if not r.get('ok'):raise RuntimeError('Host RPC failed '+str(r.get('error')))
 return r['result']
def ssh(cmd,**kw):return run(hh+['machine','ssh',name,'--',cmd],**kw)
def guest_files(files):
 b=io.BytesIO()
 with tarfile.open(fileobj=b,mode='w') as a:
  for path,data,mode in files:
   assert path.startswith('/') and '..' not in Path(path).parts
   m=tarfile.TarInfo(path.lstrip('/'));m.uid=m.gid=0;m.mode=mode;m.size=len(data);a.addfile(m,io.BytesIO(data))
 ssh('tar --no-same-owner -xf - -C /',input=b.getvalue())
def pub(seed):
 der=bytes.fromhex('302e020100300506032b657004220420')+bytes([seed])*32
 out=run(['openssl','pkey','-inform','DER','-pubout','-outform','DER'],input=der)
 assert len(out)==44
 return out[-32:]
def capacity():
 assert shutil.disk_usage('/').free>=1024**3,'guest backing filesystem below1GiB'
 assert not (candidate/'abort-capacity').exists(),'Mac capacity monitor requested teardown'
def abort_signal(signum,frame):raise InterruptedError('fixture interrupted; mandatory teardown')
signal.signal(signal.SIGTERM,abort_signal)
assert hashlib.file_digest(host.open('rb'),'sha256').hexdigest()==host_pin
assert not stage.exists() and not stage.is_symlink()
for get,key in [(pwd.getpwnam,login),(pwd.getpwuid,25000),(grp.getgrnam,login),(grp.getgrgid,25000)]:
 try:get(key)
 except KeyError:pass
 else:raise RuntimeError('outer fixture identity exists; refuse modifying it')
assert not [i for i in json.loads(run(['ip','-j','link','show'])) if i['ifname'].startswith('hth')]
assert subprocess.run(['pgrep','-x','firecracker'],capture_output=True).returncode==1
assert pool not in run(['zpool','list','-H','-o','name']).decode().splitlines()
assert not subprocess.run(['pgrep','-x','rustc'],capture_output=True).stdout
for key in ['launcher','bridge','test']:
 p=Path(spec[key]['path']);assert p.is_file()
 assert hashlib.file_digest(p.open('rb'),'sha256').hexdigest()==spec[key]['sha256']
capacity()
stage.mkdir(mode=0o755)
(stage/'owner.json').write_text(json.dumps({'owner':'native-guest-compose-20261019','authorization':'human-authorized single guest UID25000, certificate<=5minutes, root-enforced fixed relay, no password/authorized_keys/sudo; mandatory guest/key cleanup, no production enablement/commit/release/Nix'}))
try:
 (stage/'bin').mkdir(mode=0o755)
 shutil.copyfile(host,stage/'bin/host');(stage/'bin/host').chmod(0o555)
 for key in ['launcher','bridge','test']:
  dest=stage/'bin'/key;shutil.copyfile(spec[key]['path'],dest);dest.chmod(0o555)
 keys=stage/'keys';keys.mkdir(mode=0o700)
 agent=stage/'control';agent.mkdir(mode=0o700);os.chown(agent,501,1000)
 temporary=agent/'tmp';temporary.mkdir(mode=0o700);os.chown(temporary,501,1000)
 run(['ssh-keygen','-q','-t','ed25519','-N','','-C','one-guest-fixture-ca','-f',str(keys/'ca')])
 run(['setpriv','--reuid=501','--regid=1000','--clear-groups','ssh-keygen','-q','-t','ed25519','-N','','-C','one-guest-fixture-agent','-f',str(agent/'agent')])
 with backing.open('xb') as f:f.truncate(4*1024**3)
 backing.chmod(0o600)
 run(['zpool','create','-O','compression=zstd-10',pool,str(backing)]);owned=True
 run(['zfs','set','quota=700M',pool])
 run(hh+['image','import','ubuntu','--kernel','/home/cno.guest/fc/vmlinux','--rootfs-squashfs','/home/cno.guest/fc/rootfs.squashfs','--size-gib','2'],timeout=120)
 machine=rpc({'op':'create','name':name,'image':'ubuntu','disk_gib':3,'vcpus':2,'mem_mib':1100,'cert_access':{'user_ca':(keys/'ca.pub').read_text().strip(),'principals':[]}});created=True
 machine=rpc({'op':'start','name':name,'accounts':[{'name':login,'uid':25000,'sudo':False}]})
 (evidence/'observed-machine.json').write_text(json.dumps(machine,indent=2))
 assert machine['host_key'] and machine['guest_ip'] and machine['host_ip']
 # Root SSH is the isolated host's generated management key, never the test person's key.
 ssh('test ! -e /etc/sudoers.d/hearth; test ! -e /home/'+login+'/.ssh/authorized_keys; install -d -m0755 /usr/local/libexec /var/lib/hearth-native-cleanup-20261018 /run/hearth-provider; install -d -m0700 /var/lib/hearth-provider; install -d -o25000 -g25000 -m0700 /home/'+login+'/project /home/'+login+'/.local /home/'+login+'/.local/state /home/'+login+'/.local/state/hearth')
 # Provision exactly the previously reviewed, explicitly offline Ubuntu D-Bus prerequisite.
 bus=Path('/home/cno.guest/hearth-provider-20261018/ubuntu-bus-prerequisite-1.14.10-4ubuntu4.1')
 assert hashlib.file_digest((bus/'manifest.json').open('rb'),'sha256').hexdigest()=='92f06645586ebbec19988b6b7faa0339dee010914db8750cedc7bbec62f546de'
 assert hashlib.file_digest((bus/'prerequisite-root.tar').open('rb'),'sha256').hexdigest()=='c309f827d851b096391df2ba81558d7011b26d12b9bcb1773d7826c33ad58f98'
 bus_manifest=json.loads((bus/'manifest.json').read_text())
 for entry in bus_manifest['packages']:
  assert hashlib.file_digest((bus/'packages'/Path(entry['Filename']).name).open('rb'),'sha256').hexdigest()==entry['SHA256']
 ssh('tar --no-same-owner -xf - -C /',input=(bus/'prerequisite-root.tar').read_bytes())
 files=[]
 for entry in bus_manifest['runtime_libraries']:
  blob=(bus/'runtime-libraries'/entry['soname']).read_bytes();assert hashlib.sha256(blob).hexdigest()==entry['sha256']
  assert '/' not in entry['soname'];files.append(('/var/lib/hearth-native-cleanup-20261018/'+entry['soname'],blob,0o644))
 guest_files(files)
 for entry in bus_manifest['runtime_libraries']:
  source='/var/lib/hearth-native-cleanup-20261018/'+entry['soname'];dest='/usr/lib/aarch64-linux-gnu/'+entry['soname']
  ssh('if ! test -e '+shlex.quote(dest)+'; then install -m0644 '+shlex.quote(source)+' '+shlex.quote(dest)+'; fi')
 ssh('systemd-sysusers /usr/lib/sysusers.d/dbus.conf && systemd-tmpfiles --create /usr/lib/tmpfiles.d/dbus.conf && dbus-uuidgen --ensure=/var/lib/dbus/machine-id && systemctl daemon-reload && systemctl start dbus.socket dbus.service && systemctl is-active dbus.service')
 (evidence/'bus-prerequisite.json').write_text(json.dumps(bus_manifest,indent=2))
 if spec.get('diagnosticOnly',False):
  probes=[('zero-64k','dd if=/dev/zero of=/dev/null bs=65536 count=4096 status=none'),('zero-1m','dd if=/dev/zero of=/dev/null bs=1048576 count=256 status=none'),('random-1m','dd if=/dev/urandom of=/dev/null bs=1048576 count=16 status=none'),('kernel','uname -a; cat /proc/cpuinfo; zcat /proc/config.gz 2>/dev/null | sed -n "/CONFIG_ARM64.*PAN/p;/CONFIG_ARM64.*UAO/p;/CONFIG_ARM64.*MTE/p;/CONFIG_HARDENED_USERCOPY/p"; true')]
  for label,command in probes:
   started=time.monotonic();out=ssh(command,timeout=45)
   with (evidence/'read-diagnostics.jsonl').open('a') as f:f.write(json.dumps({'case':label,'elapsedSeconds':time.monotonic()-started,'stdout':out.decode(errors='replace')})+'\n')
  raise DiagnosticComplete()
 # Direct compressed stream. Never keep a second expanded bundle in outer fcnest.
 (evidence/'guest-transfer-tools.txt').write_bytes(ssh('command -v tar; command -v gzip; df -k /; mount | head -4'))
 transfer_error_path=evidence/'bundle-transfer.stderr';transfer_errors=transfer_error_path.open('wb')
 transfer=subprocess.Popen(hh+['machine','ssh',name,'--','tar xzf - --same-owner -C /var/lib/hearth-native-cleanup-20261018'],stdin=subprocess.PIPE,stdout=subprocess.DEVNULL,stderr=transfer_errors,preexec_fn=lambda:resource.setrlimit(resource.RLIMIT_FSIZE,(8*1024**2,8*1024**2)))
 transfer_timer=threading.Timer(300,transfer.kill);transfer_timer.daemon=True;transfer_timer.start()
 sha=hashlib.sha256();total=0
 try:
  while True:
   chunk=sys.stdin.buffer.read(1024*1024)
   if not chunk:break
   if total==0:assert chunk[:2]==b'\x1f\x8b','archive stdin was consumed before transfer'
   sha.update(chunk);total+=len(chunk);transfer.stdin.write(chunk)
   capacity()
   if total%(64*1024*1024)==0:print('bundle compressed bytes fed',total,flush=True)
   if total%(128*1024*1024)==0:
    (evidence/('guest-transfer-'+str(total)+'.txt')).write_bytes(ssh('du -sk /var/lib/hearth-native-cleanup-20261018/bundle; df -k /; sync'))
  transfer.stdin.close();transfer.stdin=None
  out,err=transfer.communicate(timeout=90)
  err=transfer_error_path.read_bytes()
  assert transfer.returncode==0,err.decode(errors='replace')[-2000:]
 except BaseException:
  if transfer.stdin is not None:
   try:transfer.stdin.close()
   except BrokenPipeError:pass
   transfer.stdin=None
  try:out,err=transfer.communicate(timeout=10)
  except subprocess.TimeoutExpired:transfer.kill();out,err=transfer.communicate()
  err=transfer_error_path.read_bytes()
  (evidence/'bundle-transfer.stderr').write_bytes(err)
  (evidence/'bundle-transfer-progress.json').write_text(json.dumps({'bytesFed':total,'exit':transfer.returncode,'stderrTail':err.decode(errors='replace')[-2000:]}))
  raise
 finally:
  transfer_timer.cancel();transfer_timer.join()
  if transfer.poll() is None:transfer.kill();transfer.wait()
  transfer_errors.close()
 assert sha.hexdigest()==archive_pin and total==371664447
 observed=ssh('sha256sum /var/lib/hearth-native-cleanup-20261018/bundle/manifest.json /var/lib/hearth-native-cleanup-20261018/bundle/hearth-acp')
 assert observed.decode().splitlines()[0].split()[0]==manifest_pin
 assert observed.decode().splitlines()[1].split()[0]=='98235b2d2d6eb3f0162205028d4a1bb5847fa7e41fc1f647ef24b55e26e56275'
 guest_files([('/usr/local/libexec/hearth-guest-launcher',(stage/'bin/launcher').read_bytes(),0o555),('/usr/local/libexec/hearth-native-fixture-bridge',(stage/'bin/bridge').read_bytes(),0o555)])
 if spec.get('diagnosticAfterTransfer',False):
  listing=ssh('find /var/lib/hearth-native-cleanup-20261018/bundle -type f -size +50M -printf "%s %p\\n" | sort -nr | head -6').decode()
  (evidence/'large-files.txt').write_text(listing)
  target='/var/lib/hearth-native-cleanup-20261018/bundle/node_modules/@openai/codex-linux-arm64/vendor/aarch64-unknown-linux-musl/bin/codex'
  for size,nonblock in [(32768,False),(1048576,False),(65536,False),(8192,False),(262144,False),(32768,True),(1048576,True),(32768,False)]:
   command="TIMEFORMAT='%R %U %S'; time dd if="+shlex.quote(target)+' of=/dev/null bs='+str(size)+' count='+str((128*1024*1024)//size)+(' iflag=nonblock' if nonblock else '')+' status=none'
   started=time.monotonic();out=ssh(command+' 2>&1',timeout=45)
   with (evidence/'read-diagnostics.jsonl').open('a') as f:f.write(json.dumps({'case':'read-size','bufferBytes':size,'nonblock':nonblock,'file':target,'bytes':128*1024*1024,'elapsedSeconds':time.monotonic()-started,'stdout':out.decode(errors='replace')})+'\n')
  (evidence/'guest-vmstat.txt').write_bytes(ssh('grep -E "pgscan|pgsteal|workingset|pgmajfault" /proc/vmstat; head -8 /proc/meminfo'))
  raise DiagnosticComplete()
 passes=spec.get('warmReadPasses',0);assert isinstance(passes,int) and 0<=passes<=2
 for index in range(passes):
  started=time.monotonic();ssh('find /var/lib/hearth-native-cleanup-20261018/bundle -type f -exec sha256sum {} + >/dev/null',timeout=100)
  with (evidence/'explicit-cache-conditioning.jsonl').open('a') as f:f.write(json.dumps({'pass':index+1,'elapsedSeconds':time.monotonic()-started,'condition':'test-only full-file read; admission still independently verifies every artifact; cold-start performance is unqualified'})+'\n')
  capacity()
 pins={}
 for label,path in [('bootstrap','/usr/local/libexec/hearth-guest-launcher'),('systemd_run','/usr/bin/systemd-run'),('systemctl','/usr/bin/systemctl'),('setpriv','/usr/bin/setpriv')]:
  digest=ssh('sha256sum '+path).decode().split()[0];assert re.fullmatch('[0-9a-f]{64}',digest);pins[label]={'path':path,'sha256':digest}
 machine_uuid=str(uuid.uuid4());boot=ssh('cat /proc/sys/kernel/random/boot_id').decode().strip();uuid.UUID(boot)
 rootconfig={'machine':machine_uuid,'issuer_public_key':list(pub(42)),**pins,'state_root':'/var/lib/hearth-provider','runtime_root':'/run/hearth-provider','gateway_socket':'/run/hearth-provider/gateway.sock','artifacts':[{'artifact':{'name':'hearth-native-guest-acceptance','sha256':manifest_pin},'executable':'/var/lib/hearth-native-cleanup-20261018/bundle/hearth-acp','arguments':[],'provider':'codex','immutable_files':[],'bundle':{'root':'/var/lib/hearth-native-cleanup-20261018/bundle','entrypoint_sha256':'98235b2d2d6eb3f0162205028d4a1bb5847fa7e41fc1f647ef24b55e26e56275'}}]}
 guest_files([('/var/lib/hearth-provider/config.json',json.dumps(rootconfig).encode(),0o600),('/var/lib/hearth-provider/root-receipt.key',bytes([71])*32,0o600)])
 ssh('systemd-run --quiet --unit=hearth-native-fixture-root --property=RuntimeMaxSec=400 --property=TimeoutStopSec=15 -- /usr/local/libexec/hearth-guest-launcher serve --config /var/lib/hearth-provider/config.json --receipt-key /var/lib/hearth-provider/root-receipt.key')
 end=time.monotonic()+120;next_status=0
 while subprocess.run(hh+['machine','ssh',name,'--','test -S /run/hearth-provider/control.sock'],capture_output=True).returncode:
  capacity()
  if time.monotonic()>=next_status:
   with (evidence/'root-startup-status.txt').open('ab') as log:
    log.write(ssh('systemctl show hearth-native-fixture-root --property=ActiveState,SubState,Result,MainPID,ExecMainCode,ExecMainStatus,CPUUsageNSec,MemoryCurrent'))
   next_status=time.monotonic()+10
  assert time.monotonic()<end,'root service did not become ready within120s';time.sleep(.25)
 # Defense in depth: identical certificate critical forced-command and sshd ForceCommand.
 script='#!/bin/sh\n[ "${SSH_ORIGINAL_COMMAND-}" = '+shlex.quote(fixed)+' ] || exit 126\nexec '+fixed+'\n'
 match='\nMatch User '+login+'\n    ForceCommand '+guard+'\n    DisableForwarding yes\n    PermitTTY no\n    PasswordAuthentication no\n    KbdInteractiveAuthentication no\n    AuthorizedKeysFile none\nMatch all\n'
 guest_files([(guard,script.encode(),0o555),('/etc/ssh/sshd_config.d/00-hearth-native-fixture.conf',match.encode(),0o600)])
 ssh('sshd -t && systemctl reload ssh; test ! -e /home/'+login+'/.ssh/authorized_keys; test ! -e /etc/sudoers.d/hearth; getent shadow '+login)
 effective=ssh('sshd -T -C user='+login+',host=fixture,addr='+machine['host_ip'])
 (evidence/'effective-sshd.txt').write_bytes(effective)
 for expected in ['forcecommand '+guard,'disableforwarding yes','permittty no','passwordauthentication no','kbdinteractiveauthentication no','authorizedkeysfile none']:
  assert expected in effective.decode().splitlines(),expected
 principal=name+'.'+login;now=int(time.time());before=now+235
 def cert(label,principal,after,until):
  public=keys/(label+'.pub');public.write_text((agent/'agent.pub').read_text());public.chmod(0o600)
  fmt=lambda t:time.strftime('%Y%m%d%H%M%S',time.gmtime(t))
  run(['ssh-keygen','-q','-s',str(keys/'ca'),'-z','1' if label=='valid' else '2' if label=='expired' else '3','-I','one-guest-'+label,'-n',principal,'-V',fmt(after)+':'+fmt(until),'-O','clear','-O','force-command='+guard,'-O','source-address='+machine['host_ip']+'/32',str(public)],env={**os.environ,'TZ':'UTC'})
  p=keys/(label+'-cert.pub');os.chown(p,501,1000);p.chmod(0o644)
  raw=base64.b64decode(p.read_text().split()[1],validate=True);offset=0
  def number(size):
   nonlocal offset
   assert offset+size<=len(raw);n=int.from_bytes(raw[offset:offset+size],'big');offset+=size;return n
  def string():
   nonlocal offset
   n=number(4);assert n<=65536 and offset+n<=len(raw);v=raw[offset:offset+n];offset+=n;return v
  assert string()==b'ssh-ed25519-cert-v01@openssh.com';string();assert len(string())==32
  serial=number(8);assert serial==(1 if label=='valid' else 2 if label=='expired' else 3)
  assert number(4)==1;assert string().decode()=='one-guest-'+label
  principals=string();assert principals==len(principal.encode()).to_bytes(4,'big')+principal.encode()
  actual_after=number(8);actual_until=number(8)
  assert (actual_after,actual_until)==(after,until) and 0<actual_until-actual_after<=300
  critical=string();expected={}
  for k,v in [('force-command',guard),('source-address',machine['host_ip']+'/32')]:
   payload=len(v.encode()).to_bytes(4,'big')+v.encode();expected[k.encode()]=payload
  found={};pos=0
  while pos<len(critical):
   n=int.from_bytes(critical[pos:pos+4],'big');pos+=4;k=critical[pos:pos+n];pos+=n
   n=int.from_bytes(critical[pos:pos+4],'big');pos+=4;v=critical[pos:pos+n];pos+=n;assert k not in found;found[k]=v
  assert found==expected and pos==len(critical)
  assert string()==b'' and string()==b''
  assert string()==base64.b64decode((keys/'ca.pub').read_text().split()[1],validate=True)
  assert string() and offset==len(raw)
  return p
 good=cert('valid',principal,now-5,before)
 expired=cert('expired',principal,now-245,now-5)
 wrong=cert('wrong-machine','other-machine.'+login,now-5,before)
 cert_record={'validAfterUnix':now-5,'validBeforeUnix':before,'validitySeconds':240,'principal':principal,'sourceAddress':machine['host_ip']+'/32','forcedCommand':guard,'acceptedOriginalCommand':fixed,'guestMachine':machine_uuid,'guestBoot':boot}
 assert cert_record['validitySeconds']<=300
 (evidence/'certificate-scope.json').write_text(json.dumps(cert_record,indent=2))
 known=agent/'known_hosts';known.write_text(machine['guest_ip']+' '+machine['host_key']+'\n');os.chown(known,501,1000)
 # Publish only public test certificates to a private control-owned directory.
 for label,path in [('valid',good),('expired',expired),('wrong',wrong)]:
  shutil.copyfile(path,agent/(label+'-cert.pub'));os.chown(agent/(label+'-cert.pub'),501,1000)
 probes=[]
 def probe(label,certfile,command,user=login):
  args=['setpriv','--reuid=501','--regid=1000','--clear-groups','ssh','-F','/dev/null','-T','-oBatchMode=yes','-oIdentitiesOnly=yes','-oIdentityAgent=none','-oStrictHostKeyChecking=yes','-oConnectTimeout=5','-oUserKnownHostsFile='+str(known),'-oGlobalKnownHostsFile=/dev/null','-oCertificateFile='+str(agent/certfile),'-i',str(agent/'agent'),user+'@'+machine['guest_ip'],command]
  r=subprocess.run(args,input=b'',capture_output=True,timeout=10)
  assert not r.stdout,'denied probe emitted data'
  probes.append({'case':label,'exit':r.returncode,'stderrSha256':hashlib.sha256(r.stderr).hexdigest()})
  assert r.returncode==126 if label=='alternate-command' else r.returncode==255,(label,r.returncode,r.stderr.decode(errors='replace'))
 probe('alternate-command','valid-cert.pub','id')
 probe('expired','expired-cert.pub',fixed)
 probe('wrong-machine','wrong-cert.pub',fixed)
 probe('wrong-login','valid-cert.pub',fixed,'root')
 (evidence/'ssh-refusals.json').write_text(json.dumps(probes,indent=2))
 config={'machine':machine_uuid,'boot':boot,'guest_address':machine['guest_ip'],'guest_host_key':machine['host_key'],'host_machine_name':name,'host_binary':str(stage/'bin/host'),'host_state':str(state),'host_pool':pool,'agent_key_directory':str(agent),'certificate':good.read_text().strip(),'certificate_valid_before':before,'issuer_seed_hex':bytes([42]*32).hex(),'root_public_key_hex':pub(71).hex(),'workspace':'/home/'+login+'/project','gateway_bind_address':machine['host_ip']}
 configpath=agent/'config.json';configpath.write_text(json.dumps(config));configpath.chmod(0o600);os.chown(configpath,501,1000)
 with (evidence/'control.stdout').open('wb') as output,(evidence/'control.stderr').open('wb') as errors:
  env={'PATH':'/usr/sbin:/usr/bin:/sbin:/bin','HOME':'/home/cno.guest','TMPDIR':str(temporary),'HEARTH_TEST_DATABASE_URL':'host=/var/run/postgresql dbname=postgres','HEARTH_NATIVE_GUEST_ACCEPTANCE_CONFIG':str(configpath),'RUST_BACKTRACE':'1'}
  databases_before=run(['setpriv','--reuid=501','--regid=1000','--clear-groups','psql','-X','-At','-d','postgres','-c',"SELECT datname FROM pg_database WHERE datname LIKE 'hearth_t_%'"]).decode().splitlines()
  control=subprocess.Popen(['setpriv','--reuid=501','--regid=1000','--clear-groups',str(stage/'bin/test'),'--ignored','--nocapture','--test-threads=1'],stdout=output,stderr=errors,env=env)
  deadline=time.monotonic()+210
  ready=agent/'control-ready.json'
  while not ready.exists():
   assert control.poll() is None,'control exited before gateway ready'
   assert time.monotonic()<deadline,'control ready deadline';capacity();time.sleep(.1)
  port=json.loads(ready.read_text())['gateway_port'];assert 1<=port<=65535
  ssh('systemd-run --quiet --unit=hearth-native-fixture-gateway --property=RuntimeMaxSec=260 --property=TimeoutStopSec=5 -- /usr/local/libexec/hearth-native-fixture-bridge --gateway-bridge --socket /run/hearth-provider/gateway.sock --target '+machine['host_ip']+':'+str(port))
  end=time.monotonic()+5
  while subprocess.run(hh+['machine','ssh',name,'--','test -S /run/hearth-provider/gateway.sock'],capture_output=True).returncode:
   assert time.monotonic()<end;time.sleep(.1)
  ready=agent/'guest-ready.json';ready.write_text('{}');os.chown(ready,501,1000)
  next_measure=0
  while control.poll() is None:
   if time.monotonic()>=next_measure:
    measurement='fixture_root_pid=$(systemctl show hearth-native-fixture-root --property=MainPID --value); printf "root-process\\n"; cat /proc/$fixture_root_pid/stat /proc/$fixture_root_pid/io; printf "provider-units\\n"; systemctl list-units --all --no-legend --plain "hearth-provider-*.service"; true'
    with (evidence/'native-root-measurements.txt').open('ab') as log:
     log.write(('elapsed='+str(round(time.monotonic()-(deadline-210),2))+'\n').encode());log.write(ssh(measurement,timeout=10))
    db_marker=agent/'test-db.json'
    if db_marker.exists():
     d=json.loads(db_marker.read_text());assert d['machine']==machine_uuid and re.fullmatch('hearth_t_[0-9a-f]{32}',d['database'])
     query="SELECT json_build_object('events',coalesce((SELECT json_agg(s) FROM (SELECT seq,kind,payload FROM thread_events WHERE kind IN ('turn.started','turn.failed','turn.completed','provider.session.interrupted','provider.session.stopped','provider.session.cleanup_uncertain') ORDER BY seq DESC LIMIT 8) s),'[]'::json),'gateway_calls',(SELECT count(*) FROM model_calls WHERE purpose='gateway'))"
     checked=subprocess.run(['setpriv','--reuid=501','--regid=1000','--clear-groups','psql','-X','-At','-d',d['database'],'-c',query],input=b'',capture_output=True,timeout=5)
     with (evidence/'control-progress.jsonl').open('ab') as log:
      if checked.returncode==0:log.write(checked.stdout)
      else:log.write(json.dumps({'queryExit':checked.returncode}).encode()+b'\n')
    next_measure=time.monotonic()+5
   assert time.monotonic()<deadline,'native acceptance execution exceeded certificate budget';capacity();time.sleep(.25)
  assert control.returncode==0,'production native guest acceptance failed'
  text=(evidence/'control.stdout').read_text();assert '1 passed; 0 failed; 0 ignored' in text and 'running 1 test' in text,'zero/wrong test selection'
 (evidence/'guest-effect.txt').write_bytes(ssh('stat -c "%u:%g:%a" /home/'+login+'/project/effect.txt; cat /home/'+login+'/project/effect.txt; test ! -e /home/'+login+'/project/recovery.txt'))
 print('production guest acceptance PASSED',flush=True)
except DiagnosticComplete:
 print("read-only diagnostics completed; mandatory teardown",flush=True)
except BaseException as e:
 error=type(e).__name__+': '+str(e);traceback.print_exc()
finally:
 if control and control.poll() is None:
  control.terminate()
  try:control.wait(timeout=5)
  except subprocess.TimeoutExpired:control.kill();control.wait()
 marker=stage/'control/test-db.json'
 if marker.exists():
  try:
   m=json.loads(marker.read_text());database=m['database']
   assert re.fullmatch('hearth_t_[0-9a-f]{32}',database) and database not in databases_before
   assert m['machine']==machine_uuid
   pg=['setpriv','--reuid=501','--regid=1000','--clear-groups','psql','-X','-At','-d','postgres','-c']
   for attempt in range(20):
    exists=run(pg+["SELECT 1 FROM pg_database WHERE datname='"+database+"'"]).strip()
    if not exists:db_clean=True;break
    dropped=subprocess.run(pg+['DROP DATABASE '+database],input=b'',capture_output=True,timeout=10)
    if dropped.returncode==0:db_clean=True;break
    time.sleep(.25)
   assert db_clean,'owned test database remains after control process exit'
  except BaseException as e:cleanup_errors.append('test database: '+str(e))
 if created:
  try:(evidence/'owned-pool-usage.txt').write_bytes(run(['zfs','list','-H','-o','name,used,available','-r',pool]))
  except BaseException as e:cleanup_errors.append('pool diagnostic '+str(e))
  for label,command in [('root-journal','journalctl -b --no-pager -o cat -u hearth-native-fixture-root -u hearth-native-fixture-gateway'),('guest-cleanup-before-destroy','pgrep -u25000 || true; systemctl list-units --all --no-legend --plain "hearth-provider-*.service"')]:
   try:(evidence/(label+'.txt')).write_bytes(ssh(command,timeout=15))
   except BaseException as e:cleanup_errors.append('diagnostic '+str(e))
  for op in ['stop','delete']:
   for attempt in range(4):
    try:rpc({'op':op,'name':name});break
    except BaseException as e:
     if op=='delete' and 'dataset is busy' in str(e) and attempt<3:time.sleep(.5);continue
     cleanup_errors.append(op+': '+str(e));break
 if owned:
  try:run(['zpool','destroy',pool],timeout=30)
  except BaseException as e:cleanup_errors.append('destroy pool: '+str(e))
 # Never remove state/key/backing while an owned guest/pool remains live.
 pools=run(['zpool','list','-H','-o','name']).decode().splitlines()
 vmms=subprocess.run(['pgrep','-x','firecracker'],capture_output=True).stdout.decode().strip()
 taps=[i['ifname'] for i in json.loads(run(['ip','-j','link','show'])) if i['ifname'].startswith('hth')]
 if pool not in pools and not vmms and not taps:
  assert json.loads((stage/'owner.json').read_text())['owner']=='native-guest-compose-20261019'
  shutil.rmtree(stage)
 else:cleanup_errors.append('resource remains; preserving protected state for safe recovery')
 record={'atUtc':datetime.datetime.now(datetime.timezone.utc).isoformat(),'error':error,'cleanupErrors':cleanup_errors,'ownedStageRemoved':not stage.exists(),'ownedPoolAbsent':pool not in pools,'remainingVmm':vmms,'remainingTaps':taps,'outerFixtureIdentityNeverCreated':True,'ownedTestDatabaseAbsent':db_clean,'certificateScope':cert_record,'commitReleaseNativeEnablementBlocked':True,'nixBlocked':True}
 (evidence/'audit.json').write_text(json.dumps(record,indent=2)+'\n');print(json.dumps({'evidence':str(evidence),**record}),flush=True)
 if not stage.exists():
  for f in evidence.iterdir():f.chmod(0o600)
  os.chown(evidence,501,1000)
if error or cleanup_errors:sys.exit(1)
