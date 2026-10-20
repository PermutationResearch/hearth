from pathlib import Path
import subprocess,json,os,tempfile

folder=Path('/Users/cno/hearth/docs/experiments/provider-registry-verification-2026-10-18')
proof=json.loads((folder/'independent-archived-bundle-review.json').read_text())
assert proof['archiveContentInventoryVerified'] and proof['completeInventoryVerified']==8540
script='''from pathlib import Path
import os,json,hashlib,shutil,subprocess,time
root=Path('/home/cno.guest/hearth-acp-manifest-v2.KNgbneu0')
expanded=root/'bundle-manifest-v2'
archive=root/'bundle-manifest-v2.tar.gz'
new=root/'bundle-source-provenance-v2'
def digest(p):
 h=hashlib.sha256()
 with p.open('rb') as f:
  for chunk in iter(lambda:f.read(65536),b''):h.update(chunk)
 return h.hexdigest()
review=json.loads((root/'independent-archived-bundle-review.json').read_text())
assert review['archiveContentInventoryVerified'] and review['completeInventoryVerified']==8540
assert review['manifestSha256']=='2e0257c00692f5e5def1c71c633ce0e534e8a8692ec5b6b5d72e064a73918aea'
assert expanded.is_dir() and not expanded.is_symlink() and expanded.resolve()==expanded
assert expanded.parent==root and expanded!=new
assert archive.is_file() and not archive.is_symlink()
assert digest(archive)==review['archiveSha256']=='7fe3378d8df5f8dbf10fe2bf62724ec37ae9294ca5a0b13badbffb250403c03a'
assert digest(expanded/'manifest.json')==review['manifestSha256']
assert digest(new/'manifest.json')=='5c573aa83422ac5fa3843cc3249a625616323fb54c362930e52a1139cb8a2a50'
assert digest(new/'bin/node')=='0f8949d1028f6d61506b2d5bc57e7e6fe893d7b1997509b7847294fc9c616584'
in_use=[]
for proc in Path('/proc').iterdir():
 if not proc.name.isdigit():continue
 for leaf in ('exe','cwd'):
  try: target=os.readlink(proc/leaf)
  except OSError:continue
  if target==str(expanded) or target.startswith(str(expanded)+'/'):in_use.append({'pid':proc.name,'kind':leaf})
assert not in_use,in_use
before=os.statvfs(root).f_bavail*os.statvfs(root).f_frsize//1024
size=int(subprocess.run(['du','-sk',str(expanded)],capture_output=True,text=True,check=True).stdout.split()[0])
shutil.rmtree(expanded)
assert not expanded.exists() and archive.is_file() and new.is_dir()
after=os.statvfs(root).f_bavail*os.statvfs(root).f_frsize//1024
record={'atUtc':time.strftime('%Y-%m-%dT%H:%M:%SZ',time.gmtime()),'removedOnly':str(expanded),'expandedKiBBefore':size,'retainedCompleteArchive':str(archive),'retainedArchiveSha256':review['archiveSha256'],'streamedArchiveInventoryVerified':True,'oldArtifactRestorableFromArchive':True,'guestAvailableKiBBefore':before,'guestAvailableKiBAfter':after,'requiredFloorKiB':1048576,'floorMet':after>=1048576,'newBundleManifestSha256':digest(new/'manifest.json'),'newNodeSha256':digest(new/'bin/node'),'nativeExecuted':False,'otherChatTargetRemoved':False}
(root/'expanded-duplicate-reclamation.json').write_text(json.dumps(record,indent=2)+chr(10))
print(json.dumps(record))
'''
r=subprocess.run(['/opt/homebrew/bin/limactl','shell','fcnest','--','python3','-'],input=script,text=True,capture_output=True,timeout=90)
if r.returncode:
 print(r.stdout[-1500:]);print(r.stderr[-2500:]);raise SystemExit(r.returncode)
record=json.loads(r.stdout)
with tempfile.NamedTemporaryFile(mode='w',dir=folder,prefix='.reclaimed-',delete=False) as f:
 stage=Path(f.name);json.dump(record,f,indent=2);f.write('\n');f.flush();os.fsync(f.fileno())
os.replace(stage,folder/'expanded-duplicate-reclamation.json')
print(json.dumps(record,indent=2))
assert record['floorMet']
