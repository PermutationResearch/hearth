"""Mac-side capacity watchdog; stream the externally retained bundle into fcnest."""
from pathlib import Path
import json,os,subprocess,sys,time
archive=Path('/Volumes/LaCie/HearthAcceptanceArchive-20261019/current-source-bundle-20261019T044336Z.tar.gz')
candidate=sys.argv[1]
assert candidate.startswith('/home/cno.guest/hearth-native-guest-compose-') and '/' not in candidate.removeprefix('/home/cno.guest/')
log=Path('/private/tmp')/(Path(candidate).name+'-run.log')
samples=[];abort=False
def available():
 s=os.statvfs('/System/Volumes/Data');return s.f_bavail*s.f_frsize
assert available()>=4*1024**3+800*1024**2,'Mac backing must fit the700MiB bounded pool and margin above4GiB'
with archive.open('rb') as source,log.open('wb') as output:
 child=subprocess.Popen(['limactl','shell','fcnest','--','sudo','-n','python3',candidate+'/hearth-native-guest-compose.py',candidate+'/guest-compose-spec.json'],stdin=source,stdout=output,stderr=subprocess.STDOUT)
 started=time.monotonic()
 while child.poll() is None:
  free=available();samples.append({'elapsedSeconds':round(time.monotonic()-started,2),'availableBytes':free})
  if (free<4*1024**3 or time.monotonic()-started>540) and not abort:
   abort=True
   subprocess.run(['limactl','shell','fcnest','--','touch',candidate+'/abort-capacity'],check=True,timeout=15)
  time.sleep(1)
 result=child.wait()
record={'exit':result,'log':str(log),'aborted':abort,'minimumMacAvailableBytes':min(s['availableBytes'] for s in samples),'samples':samples}
log.with_suffix('.json').write_text(json.dumps(record,indent=2)+'\n')
print(json.dumps({k:v for k,v in record.items() if k!='samples'}))
print(log.read_text()[-14000:])
sys.exit(result)
