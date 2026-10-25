import hashlib,json,os,shutil,subprocess,tarfile,time
from pathlib import Path
lab=['limactl','shell','hearth','--'];env={**os.environ,'LIMA_HOME':'/Volumes/HearthVM/lima'}
root=Path('/Users/cno/Library/Application Support/Hearth/qualification/01a16eaa/agentbox-ssd')
assert shutil.disk_usage('/').free>6*1024**3
root.mkdir(mode=0o700,parents=True,exist_ok=False)
def vm(args,**kw):return subprocess.run(lab+args,env=env,check=True,**kw)
vm(['sudo','systemctl','stop','hearth-closure-control-6101aac8cbb0.service'])
vm(['sudo','systemctl','stop','hearth-abx-closure-hub.service'])
check=r'''import subprocess,json,os
from pathlib import Path
docker=['/var/lib/hearth-abx01a16/tooling/docker/docker','--host=unix:///var/lib/hearth-abx01a16/run/docker.sock']
assert not subprocess.check_output(docker+['ps','-q'],text=True).strip(),'private Docker still has active containers'
mount=json.loads(subprocess.check_output(['findmnt','-J','/var/lib/hearth-abx01a16/docker-data'],text=True))['filesystems'][0]
assert mount['source']=='/dev/loop0' and mount['target']=='/var/lib/hearth-abx01a16/docker-data'
back=Path('/sys/block/loop0/loop/backing_file').read_text().strip();assert back=='/var/lib/hearth-abx01a16/docker-data.ext4',back
print('exact private disk and no running containers verified',flush=True)
'''
vm(['sudo','python3','-u','-c',check])
vm(['sudo','systemctl','stop','hearth-abx-closure-docker.service'])
vm(['sudo','umount','/var/lib/hearth-abx01a16/docker-data'])
print('private services stopped and original disk cleanly unmounted; copying sparse cold image',flush=True)
archive=root/'docker-data-sparse.tar'
p=subprocess.Popen(lab+['sudo','tar','--sparse','--format=gnu','-C','/var/lib/hearth-abx01a16','-cf','-','docker-data.ext4'],env=env,stdout=subprocess.PIPE)
count=0;last=time.monotonic()
try:
 with archive.open('xb') as f:
  archive.chmod(0o600)
  while chunk:=p.stdout.read(1024*1024):
   count+=len(chunk);assert count<2*1024**3,'sparse transfer exceeded expected allocated data'
   assert shutil.disk_usage('/').free>4*1024**3,'Mac reserve reached; original remains untouched'
   f.write(chunk)
   if time.monotonic()-last>20:print(json.dumps(dict(sparse_bytes=count)),flush=True);last=time.monotonic()
 assert p.wait()==0
finally:
 if p.poll() is None:p.terminate();p.wait()
with tarfile.open(archive) as t:
 members=t.getmembers();assert len(members)==1 and members[0].name=='docker-data.ext4' and members[0].size==8589934592
 t.extract(members[0],root,filter='data')
disk=root/'docker-data.ext4';disk.chmod(0o600)
def digest(p):
 h=hashlib.sha256()
 with p.open('rb') as f:
  for b in iter(lambda:f.read(8*1024*1024),b''):h.update(b)
 return h.hexdigest()
ours=digest(disk)
old=subprocess.check_output(lab+['sudo','sha256sum','/var/lib/hearth-abx01a16/docker-data.ext4'],env=env,text=True).split()[0]
assert ours==old,'cold image bytes differ; no SSD mount permitted'
manifest=dict(source='/var/lib/hearth-abx01a16/docker-data.ext4',destination=str(disk),size=disk.stat().st_size,allocated=disk.stat().st_blocks*512,sha256=ours,source_unmodified=True,cold_copy=True,mac_free=shutil.disk_usage('/').free)
(root/'cold-copy.json').write_text(json.dumps(manifest,indent=2)+'\n');(root/'cold-copy.json').chmod(0o600)
archive.unlink()
print(json.dumps(manifest),flush=True)
