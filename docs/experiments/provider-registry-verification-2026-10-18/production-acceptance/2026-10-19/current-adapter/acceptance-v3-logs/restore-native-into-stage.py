from pathlib import Path,PurePosixPath
import copy,hashlib,json,os,stat,tarfile
assert os.geteuid()==0
stage=Path('/var/lib/hearth-native-cleanup-20261018');bundle=stage/'bundle'
assert stage.is_dir() and not stage.is_symlink() and stage.stat().st_uid==0
assert json.loads((stage/'fixture-owner.json').read_text())['owner']=='hearth-native-cleanup-20261018'
assert not bundle.exists() and not bundle.is_symlink()
archive=Path('/home/cno.guest/hearth-acp-manifest-v2.KNgbneu0/bundle-source-provenance-v2.tar.gz')
archive_sha='c63dbce4087adec4c241f605551d27baf994aad78af95beb1b45ae904ce811fb'
manifest_sha='5c573aa83422ac5fa3843cc3249a625616323fb54c362930e52a1139cb8a2a50'
def digest(p):
 with p.open('rb') as f:return hashlib.file_digest(f,'sha256').hexdigest()
assert digest(archive)==archive_sha
with tarfile.open(archive,'r:gz') as t:
 members=t.getmembers();assert len(members)==9369
 total=sum(m.size for m in members);assert total<1500*1024*1024
 v=os.statvfs('/');assert v.f_bavail*v.f_frsize>=1024**3+total+len(members)*16384,'guest floor after archive staging'
 bundle.mkdir(mode=0o755)
 for original in members:
  p=PurePosixPath(original.name)
  assert p.parts and p.parts[0]=='bundle-source-provenance-v2' and all(x not in {'.','..'} for x in p.parts)
  assert not p.is_absolute() and (original.isfile() or original.isdir() or original.issym()) and not original.islnk()
  if len(p.parts)==1:assert original.isdir();continue
  m=copy.copy(original);m.name=PurePosixPath(*p.parts[1:]).as_posix();m.uid=0;m.gid=0;m.uname=None;m.gname=None
  if not m.issym():m.mode=m.mode & ~0o222
  t.extract(m,bundle,filter='data')
for current,dirs,files in os.walk(bundle,topdown=False,followlinks=False):
 for name in dirs+files:
  p=Path(current)/name;info=p.lstat();os.chown(p,0,0,follow_symlinks=False)
  if not stat.S_ISLNK(info.st_mode):p.chmod(stat.S_IMODE(info.st_mode)&~0o222)
 os.chown(current,0,0);os.chmod(current,0o555)
assert digest(bundle/'manifest.json')==manifest_sha
entries=json.loads((bundle/'manifest.json').read_text())['files'];expected={e['path']:e for e in entries};seen=set()
for current,dirs,files in os.walk(bundle,followlinks=False):
 for name in dirs+files:
  p=Path(current)/name;info=p.lstat();assert info.st_uid==0
  if p.is_dir() and not p.is_symlink():assert info.st_mode & 0o222==0;continue
  assert info.st_nlink==1
  rel=p.relative_to(bundle).as_posix()
  if rel=='manifest.json':continue
  e=expected[rel]
  if e['kind']=='file':assert stat.S_ISREG(info.st_mode) and info.st_mode & 0o222==0 and digest(p)==e['sha256'],rel
  else:
   assert e['kind']=='symlink' and p.is_symlink() and os.readlink(p)==e['target']
   assert hashlib.sha256(('symlink:'+e['target']).encode()).hexdigest()==e['sha256']
   assert p.resolve().is_relative_to(bundle)
  seen.add(rel)
assert seen==set(expected)
print(json.dumps({'action':'restore-verified-complete-archive-directly-into-disposable-root-stage','manifestSha256':manifest_sha,'archiveSha256':archive_sha,'tarEntries':len(members),'inventoryEntries':len(seen),'rootOwnedReadonly':True,'vendorCodeExecutedAsRoot':False}))
