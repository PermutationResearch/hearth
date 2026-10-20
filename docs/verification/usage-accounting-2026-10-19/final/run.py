from pathlib import Path
import hashlib,json,os,shutil,signal,subprocess,tarfile,time
base=Path(__file__).resolve().parent
source=base/'source';source.mkdir()
with tarfile.open(base/'source.tar.gz') as archive:archive.extractall(source,filter='data')
manifest=json.loads((base/'source-manifest.json').read_text())
assert all(hashlib.sha256((source/path).read_bytes()).hexdigest()==digest for path,digest in manifest.items())
assert shutil.disk_usage('/').free>=2*1024**3,'VM initial capacity below 2 GiB'
env=dict(os.environ,RUSTC_WRAPPER='',CARGO_INCREMENTAL='0',CARGO_TARGET_DIR='/home/cno.guest/hearth-target',HEARTH_TEST_DATABASE_URL='host=/var/run/postgresql dbname=postgres',CARGO_TERM_COLOR='never')
cmd=['/home/cno.guest/.cargo/bin/cargo','test','--release','--locked','--offline','-j1','--config','profile.release.package.hearth-control.opt-level=0','-p','hearth-control','--features','synthetic-provider','--test','usage_accounting','--test','prompt_cache','--test','threads','--test','optchat_durability','--test','gateway_meter','--test','gateway_proxy','--test','gateway_accounting','--test','native_gateway','--test','console_telemetry','--no-fail-fast','--','--test-threads=1']
minimum=shutil.disk_usage('/').free;stop=None;started=time.monotonic()
with (base/'tests.log').open('w') as log:
    child=subprocess.Popen(cmd,cwd=source,env=env,stdout=log,stderr=subprocess.STDOUT,start_new_session=True)
    while child.poll() is None:
        minimum=min(minimum,shutil.disk_usage('/').free)
        if (base/'abort').exists():stop='Mac capacity guard'
        elif minimum<1024**3:stop='VM capacity guard'
        elif time.monotonic()-started>600:stop='600-second limit'
        if stop:
            os.killpg(child.pid,signal.SIGTERM)
            try:child.wait(10)
            except subprocess.TimeoutExpired:os.killpg(child.pid,signal.SIGKILL);child.wait()
            break
        time.sleep(1)
    result=child.wait()
record={'command':cmd,'exit':result,'stop':stop,'seconds':time.monotonic()-started,'minimumVmAvailableBytes':minimum,'sourceUnchanged':all(hashlib.sha256((source/path).read_bytes()).hexdigest()==digest for path,digest in manifest.items())}
(base/'result.json').write_text(json.dumps(record,indent=2)+'\n')
print(json.dumps(record),flush=True)
print((base/'tests.log').read_text()[-14000:],flush=True)
