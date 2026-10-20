from pathlib import Path
import subprocess,time,shutil,json,sys
lima='/opt/homebrew/bin/limactl';samples=[];assert shutil.disk_usage('/Users/cno/hearth').free>=4*1024**3
for src in ['/tmp/hearth-fs-ownership-original-rebuild-vm-20261018.py']:
 subprocess.run([lima,'copy',src,'fcnest:'+src],check=True,timeout=10)
log=Path('/tmp/hearth-fs-ownership-original-rebuild-runner-20261018.log')
with log.open('w') as stream:
 proc=subprocess.Popen([lima,'shell','fcnest','--','python3','/tmp/hearth-fs-ownership-original-rebuild-vm-20261018.py'],stdout=stream,stderr=subprocess.STDOUT);start=time.monotonic();stopped=False
 while proc.poll() is None:
  free=shutil.disk_usage('/Users/cno/hearth').free;samples.append({'elapsed':round(time.monotonic()-start,2),'host_free':free})
  if not stopped and (free<4*1024**3 or time.monotonic()-start>28):
   subprocess.run([lima,'shell','fcnest','--','python3','-c','from pathlib import Path;Path("/tmp/hearth-filesystem-20261018/ownership-original-rebuild.abort").write_text("capacity/deadline")'],timeout=10);stopped=True
  time.sleep(.5)
Path('/tmp/hearth-fs-ownership-original-rebuild-capacity-20261018.json').write_text(json.dumps(samples,indent=2)+'\n');print(log.read_text());sys.exit(proc.returncode)
