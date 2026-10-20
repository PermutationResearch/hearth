from pathlib import Path
import subprocess,os,json,hashlib,time
root=Path('/home/cno.guest/hearth-provider-20261018');os.chdir(root)
path=root/'crates/hearth-control/src/gateway_proxy.rs';source=path.read_text()
base=['cargo','test','--offline','--release','--locked','-j1','--config','profile.release.package.hearth-control.opt-level=0','-p','hearth-control','--features','synthetic-provider','--test','gateway_proxy']
env=os.environ.copy();env.update(CARGO_TARGET_DIR='/home/cno.guest/hearth-target',HEARTH_TEST_DATABASE_URL='host=/var/run/postgresql dbname=postgres')
records=[]
def run(label,case=None):
 args=base+([case,'--','--exact'] if case else [])
 p=subprocess.run(args,env=env,text=True,stdout=subprocess.PIPE,stderr=subprocess.STDOUT,timeout=180)
 log=root/('manager-'+label+'-'+time.strftime('%Y%m%dT%H%M%SZ',time.gmtime())+'.log');log.write_text(p.stdout)
 record={'label':label,'exit':p.returncode,'log':log.name,'sha256':hashlib.sha256(p.stdout.encode()).hexdigest()};records.append(record)
 print(json.dumps(record),flush=True);print(p.stdout[-6500:],flush=True);return p
p=run('initial-green');assert p.returncode==0 and 'test result: ok. 15 passed; 0 failed;' in p.stdout
try:
 start=source.index('    match recover_all(&context.accounting).await {');end=source.index('    let mut tasks = JoinSet::new();',start)
 path.write_text(source[:start]+'    // Qualification counterfactual: no startup recovery.\n'+source[end:])
 p=run('startup-red','recovery::manager_startup_recovery_blocks_admission_until_the_durable_orphan_is_classified')
 assert p.returncode==101 and 'test result: FAILED. 0 passed; 1 failed;' in p.stdout
finally:path.write_text(source)
try:
 anchor='_=recovery.tick(),if !closing=>';assert source.count(anchor)==1
 path.write_text(source.replace(anchor,'_=recovery.tick(),if false && !closing=>'))
 p=run('periodic-red','recovery::manager_periodic_recovery_classifies_an_orphan_without_any_http_model_stream')
 assert p.returncode==101 and 'test result: FAILED. 0 passed; 1 failed;' in p.stdout
finally:
 path.write_text(source)
 (root/'manager-recovery-guard-proof-20261018.json').write_text(json.dumps(records,indent=2)+'\n')
p=run('restored-green');assert p.returncode==0 and 'test result: ok. 15 passed; 0 failed;' in p.stdout
(root/'manager-recovery-guard-proof-20261018.json').write_text(json.dumps(records,indent=2)+'\n')
