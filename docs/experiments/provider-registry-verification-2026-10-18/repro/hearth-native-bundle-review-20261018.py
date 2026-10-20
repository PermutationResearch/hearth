from pathlib import Path
import json,hashlib,os,stat,base64,tarfile,time
root=Path('/home/cno.guest/hearth-acp-manifest-v2.KNgbneu0');bundle=root/'bundle-manifest-v2'
expected='2e0257c00692f5e5def1c71c633ce0e534e8a8692ec5b6b5d72e064a73918aea'
def hashed(path,algorithm='sha256'):
 h=hashlib.new(algorithm)
 with open(path,'rb') as f:
  for chunk in iter(lambda:f.read(65536),b''):h.update(chunk)
 return h.hexdigest()
assert stat.S_ISREG(os.lstat(bundle/'manifest.json').st_mode)
assert hashed(bundle/'manifest.json')==expected
manifest=json.loads((bundle/'manifest.json').read_bytes());assert manifest['version']==2 and manifest['platform']=='linux' and manifest['architecture']=='arm64' and manifest['productionAvailable'] is False
assert manifest['versions']=={'node':'24.21.0','acp':'1.9.0','codex':'0.163.0','claudeAgentSdk':'0.3.302'}
assert len(manifest['files'])<=30000
entries={entry['path']:entry for entry in manifest['files']};assert len(entries)==len(manifest['files'])
actual={};total=0;nodes=0
for directory,dirs,files in os.walk(bundle,followlinks=False):
 for name in dirs+files:
  path=Path(directory)/name;relative=path.relative_to(bundle).as_posix();meta=os.lstat(path);nodes+=1
  assert nodes<=60000 and len(path.relative_to(bundle).parts)<=64
  if stat.S_ISDIR(meta.st_mode):continue
  if relative=='manifest.json':continue
  assert relative in entries,relative
  if stat.S_ISLNK(meta.st_mode):
   target=os.readlink(path);assert not os.path.isabs(target) and path.resolve(strict=True).is_relative_to(bundle)
   record={'path':relative,'kind':'symlink','target':target,'sha256':hashlib.sha256(('symlink:'+target).encode()).hexdigest()}
  else:
   assert stat.S_ISREG(meta.st_mode) and meta.st_size<=512*1024**2
   total+=meta.st_size;assert total<=4*1024**3
   record={'path':relative,'kind':'file','sha256':hashed(path)}
  assert record==entries[relative],relative;actual[relative]=record
assert actual==entries
pins={'bin/node':'0f8949d1028f6d61506b2d5bc57e7e6fe893d7b1997509b7847294fc9c616584','node_modules/@anthropic-ai/claude-agent-sdk-linux-arm64/claude':'2bd4f4e5ed5cb09955b490098f745321cb5491e7ea8c752ba1e3bb010cdadb10','node_modules/@anthropic-ai/claude-agent-sdk/package.json':'1f4a8eea732e9678f25f94fc7660888c9b6a58d7323bfc50bc4a84c5cda7e850','hearth-acp':'98235b2d2d6eb3f0162205028d4a1bb5847fa7e41fc1f647ef24b55e26e56275'}
for path,digest in pins.items():assert actual[path]['sha256']==digest
archive=hashed(root/'bundle-manifest-v2.tar.gz');assert archive=='7fe3378d8df5f8dbf10fe2bf62724ec37ae9294ca5a0b13badbffb250403c03a'
lock=json.loads((bundle/'package-lock.json').read_bytes());assert actual['package-lock.json']['sha256']=='8f7705d8dbb2c2914245d2b848a5555dc67d85de60431b25be6665073617fedf'
package=lock['packages']['node_modules/@openai/codex-linux-arm64'];integrity=package['integrity'];digest=base64.b64decode(integrity.removeprefix('sha512-')).hex();cache=Path('/home/cno.guest/.npm/_cacache/content-v2/sha512')/digest[:2]/digest[2:4]/digest[4:]
assert hashed(cache,'sha512')==digest
found=[]
with tarfile.open(cache,'r|gz') as archivefile:
 for member in archivefile:
  if member.name.endswith('/vendor/aarch64-unknown-linux-musl/bin/codex'):
   assert member.isfile() and member.size<=512*1024**2
   file=archivefile.extractfile(member);h=hashlib.sha256()
   for chunk in iter(lambda:file.read(65536),b''):h.update(chunk)
   found.append(h.hexdigest())
assert found==[actual['node_modules/@openai/codex-linux-arm64/vendor/aarch64-unknown-linux-musl/bin/codex']['sha256']]
record={'checkedAtUtc':time.strftime('%Y-%m-%dT%H:%M:%SZ',time.gmtime()),'manifestSha256':expected,'archiveSha256':archive,'entrypointSha256':pins['hearth-acp'],'completeInventoryVerified':len(actual),'regularFiles':sum(e['kind']=='file' for e in actual.values()),'symlinks':sum(e['kind']=='symlink' for e in actual.values()),'regularBytes':total,'fixedPinsVerified':pins,'codexPublisherArchiveIntegrity':integrity,'codexPublisherEntrySha256':found[0],'publisherArchiveMatched':True,'rootOwnedReadonlyGuestAdmission':False,'nativeExecutedByThisReview':False}
(root/'independent-root-review.json').write_text(json.dumps(record,indent=2)+'\n');print(json.dumps(record,indent=2))
