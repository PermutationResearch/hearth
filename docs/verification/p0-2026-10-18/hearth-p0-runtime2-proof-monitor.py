from pathlib import Path
import subprocess,time,shutil,json,sys
lima='/opt/homebrew/bin/limactl';log=Path('/tmp/hearth-p0-runtime2-proof-runner.log');assert shutil.disk_usage('/Users/cno/hearth').free>=4.5*1024**3
samples=[]
with log.open('w') as stream:
 proc=subprocess.Popen([lima,'shell','fcnest','--','python3','/tmp/hearth-p0-runtime2-proof-vm.py'],stdout=stream,stderr=subprocess.STDOUT);start=time.monotonic();stopped=False
 while proc.poll() is None:
  free=shutil.disk_usage('/Users/cno/hearth').free;samples.append({'elapsed':round(time.monotonic()-start,2),'host_data_free':free});print('host_data_free_gib',round(free/1024**3,3),flush=True)
  if not stopped and (free<4*1024**3 or time.monotonic()-start>170):
   subprocess.run([lima,'shell','fcnest','--','python3','-c','from pathlib import Path;Path("/tmp/hearth-p0-20261018/runtime2-proof.abort").write_text("host capacity/deadline guard")'],timeout=15);stopped=True
  time.sleep(3)
Path('/tmp/hearth-p0-runtime2-proof-capacity.json').write_text(json.dumps(samples,indent=2)+'\n');print(log.read_text());sys.exit(proc.returncode)
