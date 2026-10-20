from pathlib import Path,PurePosixPath
import hashlib,json,tarfile,posixpath
receipt=json.loads(Path('/private/tmp/hearth-current-bundle-v2-archive-preserved.json').read_text());archive=Path(receipt['archivePath']);seen={};manifest=None
with archive.open('rb') as f:assert hashlib.file_digest(f,'sha256').hexdigest()==receipt['archiveSha256']
with tarfile.open(archive,'r|gz') as t:
 for m in t:
  p=PurePosixPath(m.name);assert p.parts and p.parts[0]=='bundle' and not p.is_absolute() and all(s not in {'.','..'} for s in p.parts)
  assert m.uid==0 and (m.isdir() or m.isfile() or m.issym()) and not m.islnk()
  if m.isdir():assert m.mode&0o222==0;continue
  rel=PurePosixPath(*p.parts[1:]).as_posix();assert rel not in seen
  if m.isfile():
   assert m.mode&0o222==0
   f=t.extractfile(m)
   if rel=='manifest.json':
    data=f.read();assert hashlib.sha256(data).hexdigest()==receipt['manifestSha256'];manifest=json.loads(data);continue
   h=hashlib.file_digest(f,'sha256').hexdigest();seen[rel]={'path':rel,'kind':'file','sha256':h}
  else:
   target=posixpath.normpath(posixpath.join(posixpath.dirname(m.name),m.linkname));assert target.startswith('bundle/') and not m.linkname.startswith('/')
   seen[rel]={'path':rel,'kind':'symlink','target':m.linkname,'sha256':hashlib.sha256(('symlink:'+m.linkname).encode()).hexdigest()}
assert manifest and manifest['productionAvailable'] is False and len(seen)==8540
assert seen=={e['path']:e for e in manifest['files']}
frozen=json.loads(Path('/private/tmp/hearth-adapter-source-20261019T044800Z.json').read_text());source={e['path']:e['sha256'] for e in frozen['files']}
runtime=['adapter.ts','backend.ts','launch.ts','native-process.ts','codex.ts','claude.ts','server.ts','bundle.ts','runtime-admission.ts','package.json','package-lock.json','compatibility.json']
assert all(seen[name]['sha256']==source[name] for name in runtime)
review={**receipt,'independentFullArchiveInventoryVerified':True,'inventoryEntries':len(seen),'currentFrozenRuntimeInputsVerified':runtime,'productionAvailable':False}
p=Path('/private/tmp/hearth-current-bundle-v2-independent-review.json');p.write_text(json.dumps(review,indent=2)+'\n');(archive.parent/'current-source-bundle-20261019T044336Z-independent-review.json').write_text(p.read_text());print(json.dumps(review))
