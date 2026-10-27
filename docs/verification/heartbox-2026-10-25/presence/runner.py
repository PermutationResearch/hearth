from pathlib import Path
import os,subprocess,json,hashlib,difflib
root=Path('/home/cno.guest/heartbox-01a1722f'); evidence=Path('/home/cno.guest/heartbox-evidence-01a1722f');os.chdir(root)
os.environ.update(CARGO_TARGET_DIR='/home/cno.guest/hearth-target',CARGO_INCREMENTAL='0',HEARTH_BUILD='7d873b6-heartbox-wip',TMPDIR='/dev/shm/heartbox-tests-01a1722f',HEARTH_TEST_DATABASE_URL='host=/dev/shm/heartbox-pg-01a1722f/socket port=55437 dbname=postgres')
cargo=str(Path.home()/'.cargo/bin/cargo')
flags=['--release','--locked','--offline','-j1']
for package in ['hearth-control','hearth-optchat','hearth-host']: flags+=['--config',f'profile.release.package.{package}.opt-level=0']
def run(label,args):
 with (evidence/(label+'.log')).open('w') as log:
  result=subprocess.run(args,stdout=log,stderr=subprocess.STDOUT)
 (evidence/(label+'.exit')).write_text(str(result.returncode)+'\n');print(label,result.returncode,flush=True)
 print((evidence/(label+'.log')).read_text()[-4000:],flush=True);return result.returncode
path=root/'crates/hearth-host/src/host/presence.rs';original=path.read_bytes()
old=b'Ok(inventory.lines().any(|entry| entry == dataset))';assert original.count(old)==1
mutated=original.replace(old,b'let _ = (inventory, dataset);\n        Ok(false)')
(evidence/'host-presence-mutation-012.patch').write_text(''.join(difflib.unified_diff(original.decode().splitlines(True),mutated.decode().splitlines(True),fromfile='a/crates/hearth-host/src/host/presence.rs',tofile='b/crates/hearth-host/src/host/presence.rs')))
try:
 path.write_bytes(mutated)
 code=run('host-presence-red-012',[cargo,'test','-p','hearth-host','--test','resource_presence',*flags,'failed_rollback_dataset_remains_present_without_a_machine_record','--','--exact','--test-threads=1'])
 assert code==101
 assert 'test failed_rollback_dataset_remains_present_without_a_machine_record ... FAILED' in (evidence/'host-presence-red-012.log').read_text()
finally:
 path.write_bytes(original);assert path.read_bytes()==original
 (evidence/'host-presence-restored-012.json').write_text(json.dumps({'path':str(path.relative_to(root)),'sha256':hashlib.sha256(original).hexdigest(),'restored':True},indent=2)+'\n')
assert run('host-presence-related-green-012',[cargo,'test','-p','hearth-host','--test','resource_presence','--test','create_failure','--test','lifecycle_recovery','--test','cert_and_rpc',*flags,'--','--test-threads=1'])==0
assert run('clippy-presence-inventory-012',[cargo,'clippy','-p','hearth-control','-p','hearth-host','--all-targets',*flags])==0
