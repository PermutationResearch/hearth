from pathlib import Path
import os,subprocess,json,hashlib,difflib,re
root=Path('/home/cno.guest/heartbox-01a1722f');out=Path('/home/cno.guest/heartbox-evidence-01a1722f/mutations-006');out.mkdir(exist_ok=False)
files={p:(root/p).read_bytes() for p in ['crates/hearth-control/src/service/heartbox.rs','crates/hearth-control/src/service.rs','crates/hearth-control/src/fleet/worker.rs']}
mutations={
'crates/hearth-control/src/service/heartbox.rs':[
('        self.require_heartbox_current(request.id).await?;\n',''),
('            || view.get("disk_gib").and_then(Value::as_i64) != machine.disk_gib.map(i64::from)\n','')],
'crates/hearth-control/src/service.rs':[
('        self.require_heartbox_machine_current(machine.id).await?;\n',''),
('        let heartbox = self.require_heartbox_delete(machine.id).await?;','        let heartbox = false;')],
'crates/hearth-control/src/fleet/worker.rs':[
('        let created = self.client.create(project.machine, owner).await?;\n        check_cancel(cancel)?;','        let created = self.client.create(project.machine, owner).await?;')],
}
env={**os.environ,'TMPDIR':'/dev/shm/heartbox-tests-01a1722f','CARGO_TARGET_DIR':'/home/cno.guest/hearth-target','CARGO_INCREMENTAL':'0','HEARTH_BUILD':'7d873b6-heartbox-wip','HEARTH_TEST_DATABASE_URL':'host=/dev/shm/heartbox-pg-01a1722f/socket port=55437 dbname=postgres'}
base=['cargo','test','-p','hearth-control','--test','heartbox_native','--test','fleet_driver','--no-run','--release','--locked','--offline','-j1','--config','profile.release.package.hearth-control.opt-level=0']
def run(name,argv):
 with (out/(name+'.log')).open('w') as f:r=subprocess.run(argv,cwd=root,env=env,stdout=f,stderr=subprocess.STDOUT)
 (out/(name+'.exit')).write_text(str(r.returncode)+'\n');print(name,r.returncode,flush=True)
 return r.returncode,(out/(name+'.log')).read_text()
def binary(name):
 a=[p for p in Path(env['CARGO_TARGET_DIR'],'release/deps').glob(name+'-*') if p.is_file() and os.access(p,os.X_OK) and p.read_bytes()[:4]==b'\x7fELF'];assert len(a)==1,a;return str(a[0])
restored=False
try:
 for p,changes in mutations.items():
  old=files[p].decode();new=old
  for a,b in changes:
   expected=2 if 'require_heartbox_machine_current' in a else 1
   assert new.count(a)==expected,(p,a,new.count(a));new=new.replace(a,b)
  (out/(Path(p).name+'.patch')).write_text(''.join(difflib.unified_diff(old.splitlines(True),new.splitlines(True),fromfile='a/'+p,tofile='b/'+p)))
  (root/p).write_text(new)
 assert run('removed-build',base)[0]==0
 code,log=run('removed-native',[binary('heartbox_native'),'--test-threads=1'])
 expected={'native_creation_refuses_an_expired_attempt_before_reserving_a_machine','ordinary_machine_deletion_cannot_bypass_heartbox_artifact_preservation','ordinary_start_cannot_revive_a_cancelled_native_worker','ordinary_tunnel_cannot_wake_a_cancelled_native_worker','native_observation_rejects_live_disk_drift'}
 failed=set(re.findall(r'^---- (\w+) stdout ----$',log,re.M));assert code!=0 and expected<=failed,{'code':code,'expected':sorted(expected),'failed':sorted(failed)}
 code,_=run('removed-watch',[binary('fleet_driver'),'cancellation_after_native_create_never_starts_worker_and_reconciles_stopped','--exact','--test-threads=1']);assert code!=0
finally:
 for p,data in files.items():(root/p).write_bytes(data)
 restored=all((root/p).read_bytes()==data for p,data in files.items());(out/'restore.json').write_text(json.dumps({'restored':restored,'source_sha256':{p:hashlib.sha256(d).hexdigest() for p,d in files.items()}},indent=2)+'\n');assert restored
assert run('restored-build',base)[0]==0
assert run('restored-native',[binary('heartbox_native'),'--test-threads=1'])[0]==0
assert run('restored-watch',[binary('fleet_driver'),'cancellation_after_native_create_never_starts_worker_and_reconciles_stopped','--exact','--test-threads=1'])[0]==0
(out/'result.json').write_text(json.dumps({'green_red_green':True,'native_guards':sorted(expected),'watch_cancel_guard':True,'restored_source':restored},indent=2)+'\n')
