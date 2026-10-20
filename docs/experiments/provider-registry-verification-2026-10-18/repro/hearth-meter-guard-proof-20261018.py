from pathlib import Path
import json, subprocess, os, hashlib, re
root=Path('/home/cno.guest/hearth-provider-20261018'); os.chdir(root)
path=root/'crates/hearth-control/src/gateway_meter.rs'; source=path.read_text()
records=json.loads(Path('/tmp/hearth-gateway-meter-mutations.json').read_text())
env=os.environ.copy(); env.update(CARGO_TARGET_DIR='/home/cno.guest/hearth-target',HEARTH_TEST_DATABASE_URL='host=/var/run/postgresql dbname=postgres')
base=['cargo','test','--offline','--release','--locked','-j1','--config','profile.release.package.hearth-control.opt-level=0','-p','hearth-control','--features','synthetic-provider','--test','gateway_meter']
summary=[]
try:
 for item in records:
  assert source.count(item['old'])==1,item['name']
  path.write_text(source.replace(item['old'],item['new']))
  run=subprocess.run(base+[item['test'],'--','--exact'],env=env,text=True,stdout=subprocess.PIPE,stderr=subprocess.STDOUT,timeout=180)
  log=root/('meter-guard-'+item['name']+'-red.log'); log.write_text(run.stdout)
  good=run.returncode==101 and re.search(r'test result: FAILED\. 0 passed; 1 failed;',run.stdout)
  summary.append({'guard':item['name'],'red':bool(good),'exit':run.returncode,'log':log.name,'sha256':hashlib.sha256(run.stdout.encode()).hexdigest()})
  print(json.dumps(summary[-1]),flush=True)
  if not good: print(run.stdout[-5000:],flush=True); raise RuntimeError('mutation did not produce exactly one test failure')
finally:
 path.write_text(source)
 (root/'meter-guard-proof-20261018.json').write_text(json.dumps(summary,indent=2))
run=subprocess.run(base,env=env,text=True,stdout=subprocess.PIPE,stderr=subprocess.STDOUT,timeout=180)
(root/'meter-guards-restored-green.log').write_text(run.stdout); print(run.stdout[-5000:],flush=True)
assert run.returncode==0 and 'test result: ok. 9 passed; 0 failed;' in run.stdout
