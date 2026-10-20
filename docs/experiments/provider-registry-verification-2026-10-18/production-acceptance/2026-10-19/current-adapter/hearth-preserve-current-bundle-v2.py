from pathlib import Path
import subprocess,time,json,hashlib,gzip,shutil,datetime
base='/home/cno.guest/hearth-native-current-adapter-20261019T043600Z/acceptance-v2-logs';backup=Path('/Volumes/LaCie/HearthAcceptanceArchive-20261019');out=backup/'current-source-bundle-20261019T044336Z.tar.gz';assert not out.exists() and backup.is_dir();until=time.monotonic()+150
while True:
 r=subprocess.run(['limactl','shell','fcnest','--','sudo','-n','cat',base+'/current-bundle-review.json'],capture_output=True,text=True)
 if r.returncode==0:review=json.loads(r.stdout);break
 assert time.monotonic()<until,'bundle review did not become ready';time.sleep(3)
assert review['changedRuntimeInputs']==['native-process.ts','codex.ts','package.json'] and review['publisherAndDependencyEntriesUnchanged'] and review['inventoryEntries']==8540
assert shutil.disk_usage(backup).free>2*1024**3
print('Review pinned:',review['manifestSha256'],'; preserving full archive externally',flush=True)
with out.open('xb') as stream:
 with gzip.GzipFile(fileobj=stream,mode='wb',compresslevel=1,mtime=0) as zipped:
  child=subprocess.Popen(['limactl','shell','fcnest','--','sudo','-n','tar','-cf','-','-C','/var/lib/hearth-native-cleanup-20261018','bundle'],stdout=subprocess.PIPE,stderr=subprocess.PIPE)
  shutil.copyfileobj(child.stdout,zipped,1024*1024);child.stdout.close();error=child.stderr.read();code=child.wait();assert code==0,error[-1000:]
with out.open('rb') as f:h=hashlib.file_digest(f,'sha256').hexdigest()
receipt={'atUtc':datetime.datetime.now(datetime.timezone.utc).isoformat(),'manifestSha256':review['manifestSha256'],'archiveSha256':h,'archiveBytes':out.stat().st_size,'archivePath':str(out),'verifiedFullInventoryBeforeArchive':True}
p=backup/'current-source-bundle-20261019T044336Z-receipt.json';p.write_text(json.dumps(receipt,indent=2)+'\n');local=Path('/private/tmp/hearth-current-bundle-v2-archive-preserved.json');local.write_text(p.read_text());subprocess.run(['limactl','copy',str(local),'fcnest:'+base+'/current-bundle-archive-preserved.json'],check=True,capture_output=True)
print(json.dumps(receipt),flush=True)
