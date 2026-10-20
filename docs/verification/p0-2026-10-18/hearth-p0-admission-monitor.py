from pathlib import Path
import subprocess,time,shutil,sys
lima='/opt/homebrew/bin/limactl';log=Path('/tmp/hearth-p0-admission-runner.log');assert shutil.disk_usage('/Users/cno/hearth').free>=4.75*1024**3
with log.open('w') as stream:
 proc=subprocess.Popen([lima,'shell','fcnest','--','python3','/tmp/hearth-p0-admission-vm.py'],stdout=stream,stderr=subprocess.STDOUT);start=time.monotonic();stopped=False
 while proc.poll() is None:
  free=shutil.disk_usage('/Users/cno/hearth').free;print('host_free_gib',round(free/1024**3,3),flush=True)
  if not stopped and (free<4*1024**3 or time.monotonic()-start>240):
   subprocess.run([lima,'shell','fcnest','--','python3','-c','from pathlib import Path;Path("/tmp/hearth-p0-20261018/admission.abort").write_text("host capacity/deadline guard")'],timeout=15);stopped=True
  time.sleep(5)
print(log.read_text());sys.exit(proc.returncode)
