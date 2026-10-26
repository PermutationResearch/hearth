import hashlib,json,os,subprocess
from pathlib import Path
root=Path('/Users/cno/hearth-wt/akv-prototype')
p=root/'crates/agent/provider-http/src/openai.rs'
original=p.read_bytes()
block=b'        if let Some(policy) = self.akv_cache_policy {\n            policy.apply(&mut body).map_err(|error| error.to_string())?;\n        }\n'
assert original.count(block)==1
mutant=original.replace(block,b'')
env=os.environ.copy()
env.update(RUSTC_WRAPPER='',RUSTC_WORKSPACE_WRAPPER='',RUSTC='/Users/cno/.rustup/toolchains/stable-aarch64-apple-darwin/bin/rustc',CARGO_TARGET_DIR='/private/tmp/hearth-akv-target',CARGO_INCREMENTAL='0',CARGO_PROFILE_DEV_DEBUG='0')
cmd=['cargo','test','-p','hearth-agent-provider-http','--no-default-features','--test','akv','--offline','--locked','-j','1']
try:
 p.write_bytes(mutant)
 red=subprocess.run(cmd+['adapter_opt_in_adds_operations_without_changing_the_wire_transcript','--','--exact'],cwd=root,env=env,stdout=subprocess.PIPE,stderr=subprocess.STDOUT)
 Path('/private/tmp/hearth-akv-adapter-red.log').write_bytes(red.stdout)
 assert red.returncode!=0, 'mutation did not fail'
 assert b'1 failed' in red.stdout and b'left: Null' in red.stdout, red.stdout.decode(errors='replace')
finally:
 p.write_bytes(original)
assert hashlib.sha256(p.read_bytes()).digest()==hashlib.sha256(original).digest()
green=subprocess.run(cmd,cwd=root,env=env,stdout=subprocess.PIPE,stderr=subprocess.STDOUT)
Path('/private/tmp/hearth-akv-adapter-green.log').write_bytes(green.stdout)
print(json.dumps({'mutation':'remove encoder AKV policy apply','red_exit':red.returncode,'restored_sha256':hashlib.sha256(original).hexdigest(),'green_exit':green.returncode}))
print(green.stdout.decode(errors='replace'))
assert green.returncode==0
