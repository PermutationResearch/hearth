# Execute only as root in the existing qualification VM after its test window releases.
from pathlib import Path
from datetime import datetime, timezone
import hashlib, json, os, pwd, grp, shutil, stat, subprocess
account='hthprovider20261018'
uid=25000
stage=Path('/var/lib/hearth-provider-test-stage-f55ast3y')
home=Path('/home/hthprovider20261018')
root=Path('/home/cno.guest/hearth-provider-20261018')
marker=Path('/run/hearth-provider-test-account-20261018.json')
assert os.geteuid()==0
u=pwd.getpwnam(account)
assert (u.pw_uid,u.pw_gid,u.pw_dir,u.pw_shell)==(uid,uid,str(home),'/usr/sbin/nologin')
g=grp.getgrgid(uid)
assert g.gr_name==account and not g.gr_mem
assert not [g.gr_name for g in grp.getgrall() if account in g.gr_mem]
assert not stage.is_symlink() and stage.is_dir() and stage.stat().st_uid==0
assert set(p.name for p in stage.iterdir())=={'bin'}
assert not (stage/'bin').is_symlink() and (stage/'bin').stat().st_uid==0
assert not home.is_symlink() and home.is_dir() and home.stat().st_uid==uid
shadow=subprocess.run(['/usr/bin/passwd','--status',account],capture_output=True,text=True,check=True,timeout=10).stdout.split()
assert shadow[:2]==[account,'L'],'fixture must be locked'
artifacts=json.loads((root/'managed-green-artifacts.json').read_text())
assert set(artifacts)=={'managed','hearth-guest-launcher','hearth-guest-fixture'}
assert set(p.name for p in (stage/'bin').iterdir())==set(artifacts)
for name,record in artifacts.items():
 p=stage/'bin'/name
 assert not p.is_symlink() and p.is_file() and p.stat().st_uid==0
 assert hashlib.sha256(p.read_bytes()).hexdigest()==record['sha256']
# A /run marker is expected to disappear across a normal restart. The exact named
# account/stage and all retained executable hashes above establish fixture provenance.
if marker.exists():
 assert not marker.is_symlink() and marker.stat().st_uid==0
 m=json.loads(marker.read_text())
 assert m['owner']=='hearth-provider-20261018' and m['uid']==uid and m['stage']==str(stage)
units=subprocess.run(['/usr/bin/systemctl','list-units','--all','--plain','--no-legend','hearth-provider-test-*.service','hearth-acp-qual-*.service'],capture_output=True,text=True,check=True,timeout=10).stdout
assert not units.strip(),'owned qualification units must be absent before cleanup'
pids=subprocess.run(['/usr/bin/pgrep','-u',str(uid)],capture_output=True,text=True,timeout=10)
assert pids.returncode==1 and not pids.stdout.strip(),'fixture UID must be idle'
for p in Path('/proc').glob('[0-9]*'):
 try:
  for name in ('exe','cwd'):
   target=(p/name).resolve(strict=True)
   assert not (target==stage or target.is_relative_to(stage) or target==home or target.is_relative_to(home)), 'process still uses fixture stage/home'
 except (FileNotFoundError,PermissionError,ProcessLookupError):
  pass
assert not os.path.ismount(stage) and not os.path.ismount(home)
receipt={'atUtc':datetime.now(timezone.utc).isoformat(),'account':account,'uid':uid,'stage':str(stage),'home':str(home),'markerSurvivedRestart':marker.exists(),'artifactHashesMatched':True,'ownedUnitsBefore':0,'fixtureProcessesBefore':0,'retainedSourceAndEvidence':str(root),'action':'remove-only-owned-disposable-test-fixture'}
if os.environ.get('HEARTH_FIXTURE_CLEANUP_APPLY')!='1':
 receipt['dryRun']=True
 print(json.dumps(receipt,indent=2)); raise SystemExit(0)
subprocess.run(['/usr/sbin/userdel',account],check=True,timeout=15)
try:
 grp.getgrnam(account)
except KeyError:
 pass
else:
 subprocess.run(['/usr/sbin/groupdel',account],check=True,timeout=10)
shutil.rmtree(home)
shutil.rmtree(stage)
if marker.exists(): marker.unlink()
try:
 pwd.getpwnam(account)
except KeyError:
 pass
else: raise RuntimeError('fixture account still exists')
assert not stage.exists() and not home.exists() and not marker.exists()
receipt['dryRun']=False
receipt['accountStageHomeRemoved']=True
path=root/'owned-fixture-cleanup-20261018.json'
path.write_text(json.dumps(receipt,indent=2)+'\n')
print(json.dumps(receipt,indent=2))
