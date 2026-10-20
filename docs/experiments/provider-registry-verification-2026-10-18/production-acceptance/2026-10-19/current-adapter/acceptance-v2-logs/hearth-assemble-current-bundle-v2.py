from pathlib import Path
import json,hashlib,os,stat,shutil
stage=Path('/var/lib/hearth-native-cleanup-20261018');bundle=stage/'bundle';source=Path('/home/cno.guest/hearth-adapter-source-20261019T044336Z');frozen=json.loads(source.with_suffix('.json').read_text());expected={e['path']:e['sha256'] for e in frozen['files']}
for relative,h in expected.items():
 p=source/relative;assert p.is_file() and not p.is_symlink() and hashlib.file_digest(p.open('rb'),'sha256').hexdigest()==h
manifest=json.loads((bundle/'manifest.json').read_text());old={e['path']:e.copy() for e in manifest['files']};assert manifest['productionAvailable'] is False
runtime=['adapter.ts','backend.ts','launch.ts','native-process.ts','codex.ts','claude.ts','server.ts','bundle.ts','runtime-admission.ts','package.json','package-lock.json','compatibility.json'];changed=[]
for name in runtime:
 e=old[name];assert e['kind']=='file'
 if e['sha256']!=expected[name]:changed.append(name)
assert set(changed)=={'codex.ts','native-process.ts','package.json'},changed
for name in changed:
 dest=bundle/name;assert dest.is_file() and not dest.is_symlink() and dest.stat().st_uid==0
 dest.chmod(0o644);dest.write_bytes((source/name).read_bytes());dest.chmod(0o444)
for e in manifest['files']:
 if e['path'] in changed:e['sha256']=expected[e['path']]
p=bundle/'manifest.json';p.chmod(0o644);p.write_text(json.dumps(manifest,indent=2)+'\n');p.chmod(0o444)
new_digest=hashlib.file_digest(p.open('rb'),'sha256').hexdigest();entries={e['path']:e for e in manifest['files']};seen=set()
for current,dirs,files in os.walk(bundle,followlinks=False):
 for name in dirs+files:
  p=Path(current)/name;info=p.lstat();assert info.st_uid==0
  if stat.S_ISDIR(info.st_mode):assert info.st_mode&0o222==0;continue
  assert info.st_nlink==1;relative=p.relative_to(bundle).as_posix()
  if relative=='manifest.json':continue
  e=entries[relative]
  if e['kind']=='file':assert stat.S_ISREG(info.st_mode) and info.st_mode&0o222==0 and hashlib.file_digest(p.open('rb'),'sha256').hexdigest()==e['sha256'],relative
  else:
   assert stat.S_ISLNK(info.st_mode) and os.readlink(p)==e['target'] and p.resolve().is_relative_to(bundle)
   assert hashlib.sha256(('symlink:'+e['target']).encode()).hexdigest()==e['sha256']
  if relative not in changed:assert e==old[relative]
  seen.add(relative)
assert seen==set(entries)
owned_source=stage/'current-source';owned_source.mkdir(mode=0o755)
for name,h in expected.items():
 p=owned_source/name;p.parent.mkdir(parents=True,exist_ok=True);shutil.copyfile(source/name,p);p.chmod(0o444);assert hashlib.file_digest(p.open('rb'),'sha256').hexdigest()==h
os.symlink(bundle/'node_modules',owned_source/'node_modules')
for current,dirs,files in os.walk(owned_source,topdown=False,followlinks=False):os.chmod(current,0o555)
review={'manifestSha256':new_digest,'previousManifestSha256':'5c573aa83422ac5fa3843cc3249a625616323fb54c362930e52a1139cb8a2a50','changedRuntimeInputs':changed,'runtimeInputs':[{ 'path':p,'sha256':expected[p]} for p in runtime],'qualifiedSources':frozen,'inventoryEntries':len(seen),'publisherAndDependencyEntriesUnchanged':True,'rootOwnedReadonly':True,'productionAvailable':False}
base=Path('/home/cno.guest/hearth-native-current-adapter-20261019T043600Z/acceptance-v2-logs');(base/'current-bundle-manifest.json').write_bytes((bundle/'manifest.json').read_bytes());(base/'current-bundle-review.json').write_text(json.dumps(review,indent=2)+'\n')
print(json.dumps({'currentBundleReviewReady':True,'manifestSha256':new_digest,'changed':changed,'inventoryEntries':len(seen)}),flush=True)
