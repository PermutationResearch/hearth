from pathlib import Path
import subprocess,os,json,hashlib
root=Path('/home/cno.guest/hearth-provider-20261018'); os.chdir(root)
mutations=[('restart','crates/hearth-guest-session/src/launcher.rs','root_restart_reconciles_active_unit_and_refuses_stale_launch'),('disconnect','crates/hearth-guest-session/src/service.rs','accepted_unix_disconnect_stops_and_reaps_complete_unit')]
records=[]
def build():
 p=subprocess.run(['python3','/tmp/hearth-guest-build-20261018.py'],text=True,stdout=subprocess.PIPE,stderr=subprocess.STDOUT,timeout=240)
 assert p.returncode==0,p.stdout[-6000:]
def run(name,case=None):
 cmd=['sudo','env']
 if case: cmd.append('HEARTH_MANAGED_TEST='+case)
 cmd+=['python3','/tmp/hearth-root-run-green-20261018.py']
 p=subprocess.run(cmd,text=True,stdout=subprocess.PIPE,stderr=subprocess.STDOUT,timeout=180)
 log=root/('root-'+name+'-guard-20261018.log');log.write_text(p.stdout)
 print(p.stdout[-7000:],flush=True)
 records.append({'name':name,'exit':p.returncode,'sha256':hashlib.sha256(p.stdout.encode()).hexdigest(),'log':log.name})
 return p
for name,relative,case in mutations:
 path=root/relative; source=path.read_text()
 if name=='restart':
  start=source.index('        for handle in pending {');end=source.index('        Ok(Self {',start)
  mutated=source[:start]+'        let _ = pending;\n'+source[end:]
 else:
  old='''            let _ = service
                .stop(uid, &session.ready.handle, StopReason::TransportLost)
                .await;'''
  assert source.count(old)==1;mutated=source.replace(old,'            // Qualification counterfactual: skip explicit disconnect stop.')
 try:
  path.write_text(mutated);build(); p=run(name+'-red',case)
  assert p.returncode!=0 and 'test result: FAILED. 0 passed; 1 failed;' in p.stdout,(name,p.stdout[-6000:])
 finally:
  path.write_text(source)
  (root/'root-guard-proof-20261018.json').write_text(json.dumps(records,indent=2))
build();p=run('restored-green');assert p.returncode==0 and 'test result: ok. 6 passed; 0 failed;' in p.stdout
(root/'root-guard-proof-20261018.json').write_text(json.dumps(records,indent=2))
