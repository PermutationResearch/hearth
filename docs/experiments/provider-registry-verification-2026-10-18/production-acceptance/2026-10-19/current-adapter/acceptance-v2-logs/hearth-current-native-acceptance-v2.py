# Explicit human-authorized locked UID fixture; mandatory finally cleanup on every result.
from pathlib import Path
import datetime,grp,hashlib,json,os,pwd,re,shutil,subprocess,sys,traceback
assert os.geteuid()==0
phase=sys.argv[1];assert phase in {'native-current'}
base=Path('/home/cno.guest/hearth-native-current-adapter-20261019T043600Z/acceptance-v2-logs')
stage=Path('/var/lib/hearth-native-cleanup-20261018');home=Path('/home/hthprovider20261018');name=home.name;uid=25000
assert not stage.exists() and not stage.is_symlink() and not home.exists() and not home.is_symlink()
for getter,key in [(pwd.getpwnam,name),(pwd.getpwuid,uid),(grp.getgrnam,name),(grp.getgrgid,uid)]:
 try:getter(key)
 except KeyError:pass
 else:raise RuntimeError('preexisting identity: refusing fixture')
# PINS replaced from independently observed compile artifact record before invocation.
artifacts={'hearth-managed-native-fixture': {'path': '/home/cno.guest/hearth-target/release/hearth-managed-native-fixture', 'sha256': '0e51239a2b9d07a1308b85b6e07ab91406ec8cea48aca3db9c929354b55bbb8d'}, 'hearth-guest-launcher': {'path': '/home/cno.guest/hearth-target/release/hearth-guest-launcher', 'sha256': '883616a003ce96a074057ee44467132bc222a2cb2d9c3db9483bef38e897d0b3'}, 'hearth-guest-fixture': {'path': '/home/cno.guest/hearth-target/release/hearth-guest-fixture', 'sha256': '11938a536d28be7af64fef0ea8c193bc740a23642b302ff6305dad2cace99786'}, 'managed': {'path': '/home/cno.guest/hearth-target/release/deps/managed-b91d4d4e8f1814f6', 'sha256': 'ce2f85aae910be08fceedc0c40ef0242775ac2056b6b014459efd94a1314900c'}}
assert set(artifacts)=={'managed','hearth-guest-launcher','hearth-guest-fixture','hearth-managed-native-fixture'}
for n,e in artifacts.items():
 p=Path(e['path']); assert p.resolve().is_relative_to(Path('/home/cno.guest/hearth-target')) and p.is_file()
 assert hashlib.file_digest(p.open('rb'),'sha256').hexdigest()==e['sha256'],n
assert not subprocess.run(['/usr/bin/systemctl','list-units','--all','--no-legend','--plain','hearth-provider-test-*.service','hearth-native-cleanup-20261018-root.service'],capture_output=True,text=True,check=True).stdout.strip()
record={'owner':'hearth-native-cleanup-20261018','phase':'preparing','uid':uid,'login':name,'stage':str(stage),'home':str(home),'artifacts':artifacts,'authorization':'Explicit human approval fcnest-only disposable locked UID/GID25000, nologin/no password/SSH/sudo, drop vendor code to UID, remove account/state after batch including failure'}
stage.mkdir(mode=0o755); marker=stage/'fixture-owner.json';marker.write_text(json.dumps(record));marker.chmod(0o600)
stamp=datetime.datetime.now(datetime.timezone.utc).strftime('%Y%m%dT%H%M%S%fZ')
result=None;error=None;results=None;cleanup_error=None;root_contract=None
try:
 bindir=stage/'bin';bindir.mkdir(mode=0o755)
 for n,e in artifacts.items():
  shutil.copyfile(e['path'],bindir/n);(bindir/n).chmod(0o555)
  assert hashlib.file_digest((bindir/n).open('rb'),'sha256').hexdigest()==e['sha256']
 bindir.chmod(0o555)
 subprocess.run(['/usr/sbin/groupadd','--gid',str(uid),name],check=True)
 subprocess.run(['/usr/sbin/useradd','--uid',str(uid),'--gid',str(uid),'--no-user-group','--no-create-home','--home-dir',str(home),'--shell','/usr/sbin/nologin','--no-log-init',name],check=True)
 home.mkdir(mode=0o700);os.chown(home,uid,uid)
 assert not list(home.iterdir()) and not[g.gr_name for g in grp.getgrall() if name in g.gr_mem]
 assert subprocess.run(['/usr/bin/passwd','--status',name],capture_output=True,text=True,check=True).stdout.split()[:2]==[name,'L']
 assert not Path('/var/mail/'+name).exists()
 record['phase']='ready';marker.write_text(json.dumps(record));marker.chmod(0o600)
 env={'PATH':'/usr/sbin:/usr/bin:/sbin:/bin','HEARTH_TEST_UID':str(uid),'HEARTH_ROOT_LAUNCHER_BIN':str(bindir/'hearth-guest-launcher'),'HEARTH_ROOT_FIXTURE_BIN':str(bindir/'hearth-guest-fixture')}
 if phase in {'root-contract','root-and-native'}:
  command=[str(bindir/'managed'),'--ignored','--nocapture','--test-threads=1']
  result=subprocess.run(command,env=env,capture_output=True,text=True,timeout=150)
  (base/('root-contract-'+stamp+'.stdout')).write_text(result.stdout);(base/('root-contract-'+stamp+'.stderr')).write_text(result.stderr)
  print(result.stdout,flush=True);print(result.stderr,flush=True)
  assert 'running 16 tests' in result.stdout,'zero/wrong-count root test selection'
  root_contract={'exit':result.returncode,'stdoutSha256':hashlib.sha256(result.stdout.encode()).hexdigest(),'stderrSha256':hashlib.sha256(result.stderr.encode()).hexdigest()}
  if result.returncode:raise RuntimeError('root contract batch failed; native execution not started')
 if phase=='native-current':
  installer=base/'restore-native-into-stage.py';code=installer.read_text()
  assert hashlib.sha256(code.encode()).hexdigest()=='6585f36bb8b2320f01aa2d2fb37bf5edb03ebf3f8186c394819a56aa0cca4e81'
  exec(compile(code,str(installer),'exec'),{'__name__':'__main__'})
  assembly=base/'hearth-assemble-current-bundle-v2.py'
  assert hashlib.sha256(assembly.read_bytes()).hexdigest()=='09d6bd44496eec54e23070eb1ce62143fab24d241401aeca1b3b030004db65c8'
  exec(compile(assembly.read_text(),str(assembly),'exec'),{'__name__':'__main__'})
  reviewed=json.loads((base/'current-bundle-review.json').read_text());manifest=reviewed['manifestSha256']
  import time
  until=time.monotonic()+180
  while not (base/'current-bundle-archive-preserved.json').exists():
   if time.monotonic()>=until:raise RuntimeError('external archive preservation did not complete; refusing vendor tests')
   time.sleep(0.25)
  archive_receipt=json.loads((base/'current-bundle-archive-preserved.json').read_text())
  assert archive_receipt['manifestSha256']==manifest and re.fullmatch('[0-9a-f]{64}',archive_receipt['archiveSha256'])
  source=stage/'current-source';node=stage/'bundle/bin/node';suite_records=[]
  def suite(label,arguments,passed=None,deadline=190):
   global result
   command=['/usr/bin/systemd-run','--unit=hearth-native-cleanup-20261018-root','--wait','--pipe','--collect','--property=PrivateNetwork=yes','--property=MemoryMax=1200M','--property=MemorySwapMax=0','--property=CPUQuota=150%','--property=TasksMax=128','--property=KillMode=control-group','--property=RuntimeMaxSec='+str(deadline),'--property=TimeoutStopSec=10','/usr/bin/setpriv','--reuid=25000','--regid=25000','--clear-groups','--inh-caps=-all','--ambient-caps=-all','--bounding-set=-all','--no-new-privs','/usr/bin/env','-i','HOME='+str(home),'PATH='+str(node.parent)+':/usr/bin:/bin','HEARTH_ACP_BUNDLE='+str(stage/'bundle'),'HEARTH_ACP_EXPECT_MANIFEST='+manifest,str(node),*arguments]
   result=subprocess.run(command,env=env,cwd=source,capture_output=True,text=True,timeout=deadline+20)
   (base/(label+'.stdout')).write_text(result.stdout);(base/(label+'.stderr')).write_text(result.stderr)
   counters={name:int(value) for name,value in re.findall(r'^# (pass|fail|skipped|cancelled|tests) ([0-9]+)$',result.stdout,re.M)}
   record={'suite':label,'exit':result.returncode,'counts':counters,'stdoutSha256':hashlib.sha256(result.stdout.encode()).hexdigest()};suite_records.append(record);print(json.dumps(record),flush=True)
   assert result.returncode==0,label
   if passed is not None:assert counters.get('pass')==passed and counters.get('fail')==0 and counters.get('cancelled')==0,(label,counters)
  import shlex
  package=json.loads((source/'package.json').read_text());arguments=shlex.split(package['scripts']['test']);assert arguments[:2]==['node','--test']
  suite('current-linux-package',['--test','--test-reporter=tap','--test-concurrency=1',*[str(source/p) for p in arguments[2:]]],74)
  suite('current-linux-typescript',[str(source/'node_modules/typescript/lib/tsc.js'),'--noEmit','--project',str(source/'tsconfig.json')])
  suite('current-native-baseline',['--test','--test-reporter=tap','--test-concurrency=1',*[str(source/p) for p in ['qualification/claude-settings.test.ts','qualification/native.test.ts','qualification/adapters-native.test.ts','native-process.test.ts']]],22)
  suite('current-native-admission-policy',['--test','--test-reporter=tap','--test-concurrency=1',str(source/'qualification/admission-native.test.ts'),str(source/'qualification/claude-config-native.test.ts')],3)
  suite('current-codex-running-cleanup',['--test','--test-reporter=tap','--test-concurrency=1','--test-name-pattern=^codex ',str(source/'qualification/remaining-native.test.ts')],3)
  (base/'current-native-suite-results.json').write_text(json.dumps({'manifestSha256':manifest,'suites':suite_records},indent=2)+'\n')
  command=['/usr/bin/systemd-run','--unit=hearth-native-cleanup-20261018-root','--wait','--pipe','--collect','--property=PrivateNetwork=yes','--property=MemoryMax=1200M','--property=CPUQuota=150%','--property=TasksMax=128','--property=KillMode=control-group','--property=RuntimeMaxSec=210','--property=TimeoutStopSec=10',str(bindir/'hearth-managed-native-fixture'),'--source',str(stage/'current-source'),'--manifest-sha256',manifest]
  result=subprocess.run(command,env=env,capture_output=True,text=True,timeout=240)
  (base/('native-'+stamp+'.stdout')).write_text(result.stdout);(base/('native-'+stamp+'.stderr')).write_text(result.stderr)
  print('nativeBatchExit',result.returncode,flush=True)
  for p in stage.glob('evidence-*/results.json'):results=json.loads(p.read_text())
  for log in stage.glob('evidence-*/managed-*.log'):
   assert log.is_file() and not log.is_symlink() and log.stat().st_size<=2*1024*1024+2
   saved=base/('private-audit-'+stamp+'-'+log.name);shutil.copyfile(log,saved);saved.chmod(0o600)
  print(json.dumps({'nativeResults':results}),flush=True)

except BaseException as e:
 error=type(e).__name__+': '+str(e)
 print('batchFailure',error,flush=True)
finally:
 try:
  assert json.loads(marker.read_text())['owner']=='hearth-native-cleanup-20261018'
  units=subprocess.run(['/usr/bin/systemctl','list-units','--all','--no-legend','--plain','hearth-provider-test-*.service','hearth-native-cleanup-20261018-root.service'],capture_output=True,text=True,check=True).stdout
  for line in units.splitlines():
   unit=line.split()[0];props=subprocess.run(['/usr/bin/systemctl','show',unit,'--property=ExecStart,MainPID,ControlGroup'],capture_output=True,text=True,check=True).stdout
   assert str(stage/'bin') in props or str(stage/'bundle/bin/node') in props,'unowned unit '+unit
   subprocess.run(['/usr/bin/systemctl','stop',unit],capture_output=True,timeout=20)
   subprocess.run(['/usr/bin/systemctl','reset-failed',unit],capture_output=True,timeout=10)
  # Only staged root launcher daemons surviving a killed test harness may be signalled.
  for p in Path('/proc').glob('[0-9]*'):
   try:
    cmd=(p/'cmdline').read_bytes().split(b'\0')
    if cmd and cmd[0]==str(stage/'bin/hearth-guest-launcher').encode():
     assert p.stat().st_uid==0 and b'serve' in cmd
     os.kill(int(p.name),15)
   except (FileNotFoundError,ProcessLookupError):pass
  remaining=subprocess.run(['/usr/bin/pgrep','-u',str(uid)],capture_output=True,text=True)
  assert remaining.returncode==1 and not remaining.stdout.strip(),'fixture UID processes remain; cannot delete active identity'
  roots=stage/'owned-roots.json'
  if roots.exists():
   for entry in json.loads(roots.read_text()):
    st=Path(entry['state']);rt=Path(entry['runtime']);ws=Path(entry['workspace'])
    suffix=str(st).removeprefix('/var/lib/hearth-provider-test-')
    assert re.fullmatch('[0-9a-f]{16}',suffix) and str(rt)=='/run/hearth-provider-test-'+suffix
    assert ws==home/('native-cleanup-'+suffix)
    for p in [rt,st]:
     if p.exists():assert not p.is_symlink() and p.stat().st_uid==0;shutil.rmtree(p)
  try:u=pwd.getpwnam(name)
  except KeyError:pass
  else:
   assert (u.pw_uid,u.pw_gid,u.pw_dir,u.pw_shell)==(uid,uid,str(home),'/usr/sbin/nologin')
   subprocess.run(['/usr/sbin/userdel',name],check=True)
  try:g=grp.getgrnam(name)
  except KeyError:pass
  else:
   assert g.gr_gid==uid and not g.gr_mem
   subprocess.run(['/usr/sbin/groupdel',name],check=True)
  if home.exists():assert not home.is_symlink();shutil.rmtree(home)
  shutil.rmtree(stage)
  assert not stage.exists() and not home.exists()
  for getter,key in [(pwd.getpwnam,name),(pwd.getpwuid,uid),(grp.getgrnam,name),(grp.getgrgid,uid)]:
   try:getter(key)
   except KeyError:pass
   else:raise RuntimeError('fixture identity remains')
  assert not subprocess.run(['/usr/bin/systemctl','list-units','--all','--no-legend','--plain','hearth-provider-test-*.service','hearth-native-cleanup-20261018-root.service'],capture_output=True,text=True,check=True).stdout.strip()
 except BaseException as e:
  cleanup_error=type(e).__name__+': '+str(e)
  print('CLEANUP_FAILURE',cleanup_error,flush=True)
 audit={'atUtc':datetime.datetime.now(datetime.timezone.utc).isoformat(),'fixture':record,'batch':phase,'exit':result.returncode if result else None,'error':error,'results':results,'rootContract':root_contract,'cleanupError':cleanup_error,'fixtureAccountStageHomeRemoved':cleanup_error is None,'vendorCodeNeverRoot':True,'commitReleaseBlocked':True,'nixBlocked':True}
 out=base/(phase+'-'+stamp+'-audit.json');out.write_text(json.dumps(audit,indent=2)+'\n');out.chmod(0o644);os.chown(out,1000,1000)
 print(json.dumps({'audit':str(out),'cleanupError':cleanup_error,'removed':cleanup_error is None}),flush=True)
if error or cleanup_error or not result or result.returncode:sys.exit(1)
