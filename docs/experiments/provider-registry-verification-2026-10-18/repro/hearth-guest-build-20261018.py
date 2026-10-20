from pathlib import Path
from datetime import datetime,timezone
import os,subprocess,json,hashlib,sys
root=Path('/home/cno.guest/hearth-provider-20261018'); os.chdir(root)
os.environ['CARGO_TARGET_DIR']='/home/cno.guest/hearth-target'
cmd=['cargo','test','--offline','--release','--locked','-j1','-p','hearth-guest-session','--tests','--bins','--no-run','--message-format=json']
result=subprocess.run(cmd,stdout=subprocess.PIPE,stderr=subprocess.PIPE,text=True,timeout=240)
print(result.stderr[-5000:],flush=True); artifacts={}
for line in result.stdout.splitlines():
 try: item=json.loads(line)
 except json.JSONDecodeError: continue
 if item.get('reason')=='compiler-message': print(item['message'].get('rendered','')[-3000:],flush=True)
 if item.get('reason')=='compiler-artifact' and item.get('executable'):
  name=item['target']['name']
  if name=='managed' or (name in ['hearth-guest-launcher','hearth-guest-fixture'] and not item['profile']['test']):
   path=Path(item['executable']); artifacts[name]={'path':str(path),'sha256':hashlib.sha256(path.read_bytes()).hexdigest()}
if result.returncode: raise SystemExit(result.returncode)
assert set(artifacts)=={'managed','hearth-guest-launcher','hearth-guest-fixture'},artifacts
stamp=datetime.now(timezone.utc).strftime('%Y%m%dT%H%M%S%fZ')
history=root/('managed-artifacts-'+stamp+'.json')
history.write_text(json.dumps(artifacts))
(root/'managed-green-artifacts.json').write_text(json.dumps(artifacts))
print('Preserved artifact record',history.name,flush=True)
print(json.dumps(artifacts,indent=2),flush=True)
