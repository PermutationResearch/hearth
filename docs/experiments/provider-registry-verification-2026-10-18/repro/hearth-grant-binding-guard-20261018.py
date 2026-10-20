from pathlib import Path
import subprocess,os,json,hashlib
root=Path('/home/cno.guest/hearth-provider-20261018');os.chdir(root)
path=root/'crates/hearth-control/src/gateway_grants.rs';source=path.read_text()
old='let bound = authorized.bind_grant(claims.jti, claims.digest()?, claims.exp)?;'
assert source.count(old)==1
base=['cargo','test','--offline','--release','--locked','-j1','--config','profile.release.package.hearth-control.opt-level=0','-p','hearth-control','--features','synthetic-provider','--test','gateway_grants']
env=os.environ.copy();env.update(CARGO_TARGET_DIR='/home/cno.guest/hearth-target',HEARTH_TEST_DATABASE_URL='host=/var/run/postgresql dbname=postgres')
try:
 path.write_text(source.replace(old,'let bound = authorized;'))
 p=subprocess.run(base+['revocation_is_durable_idempotent_and_audited_without_mutating_the_mint','--','--exact'],env=env,text=True,stdout=subprocess.PIPE,stderr=subprocess.STDOUT,timeout=180)
 (root/'grant-binding-guard-red-20261018.log').write_text(p.stdout);print(p.stdout[-6000:],flush=True)
 assert p.returncode==101 and 'test result: FAILED. 0 passed; 1 failed;' in p.stdout
finally:path.write_text(source)
p=subprocess.run(base,env=env,text=True,stdout=subprocess.PIPE,stderr=subprocess.STDOUT,timeout=180)
(root/'grant-binding-restored-green-20261018.log').write_text(p.stdout);print(p.stdout[-6000:],flush=True)
assert p.returncode==0 and 'test result: ok. 9 passed; 0 failed;' in p.stdout
