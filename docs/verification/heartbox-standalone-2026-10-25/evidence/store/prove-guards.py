import hashlib,json,os,subprocess
from pathlib import Path
root=Path('/Users/cno/hearth-wt/heartbox-standalone')
env=os.environ.copy()
env.update(RUSTC_WRAPPER='',RUSTC_WORKSPACE_WRAPPER='',RUSTC='/Users/cno/.rustup/toolchains/stable-aarch64-apple-darwin/bin/rustc',CARGO_TARGET_DIR='/private/tmp/hearth-heartbox-target',CARGO_INCREMENTAL='0',CARGO_PROFILE_DEV_DEBUG='0',HEARTH_TEST_DATABASE_URL='host=/private/tmp/hb-pg-01a1744e port=55479 dbname=postgres user=cno')
cmd=['cargo','test','--offline','-j','1','-p','hearth-control','--test','heartbox_store']
proofs=[('historical-owner',root/'crates/hearth-control/src/heartbox/store.rs','if s.owner_id != user {','if false && s.owner_id != user {','stable_create_identity_is_owner_bound_and_never_reserves_again'),('sql-owner-identity',root/'crates/hearth-control/migrations/0061_heartbox_sessions.sql',"ARRAY['state','generation','active_command','last_artifact','destroy_receipt','error','updated_at']","ARRAY['owner_id','state','generation','active_command','last_artifact','destroy_receipt','error','updated_at']",'database_guards_seal_owner_terminal_results_and_append_only_evidence')]
results=[]
for name,path,old,new,test in proofs:
 original=path.read_bytes();text=original.decode();assert old in text
 try:
  path.write_text(text.replace(old,new))
  run=subprocess.run(cmd+[test,'--','--exact'],cwd=root,env=env,stdout=subprocess.PIPE,stderr=subprocess.STDOUT)
  Path('/private/tmp/heartbox-store-source/'+name+'-red.log').write_bytes(run.stdout)
  assert run.returncode==101 and b'1 failed' in run.stdout,run.stdout.decode(errors='replace')[-6000:]
 finally:
  path.write_bytes(original)
 assert path.read_bytes()==original
 results.append({'name':name,'red_exit':run.returncode,'restored_sha256':hashlib.sha256(original).hexdigest()})
green=subprocess.run(cmd+['--test','heartbox_sessions_migration'],cwd=root,env=env,stdout=subprocess.PIPE,stderr=subprocess.STDOUT)
Path('/private/tmp/heartbox-store-source/restored-green.log').write_bytes(green.stdout)
results.append({'restored_green_exit':green.returncode})
Path('/private/tmp/heartbox-store-source/guard-proof.json').write_text(json.dumps(results,indent=2)+'\n')
print(json.dumps(results))
print(green.stdout.decode(errors='replace')[-4500:])
assert green.returncode==0
