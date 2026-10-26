import json, os, pathlib, shutil, signal, subprocess, sys, time
root='/Users/cno/hearth-wt/heartbox-standalone'
env=os.environ.copy()
toolchain='/Users/cno/.rustup/toolchains/stable-aarch64-apple-darwin/bin'
env.update(RUSTC=toolchain+'/rustc',RUSTDOC=toolchain+'/rustdoc',RUSTC_WRAPPER='',RUSTC_WORKSPACE_WRAPPER='',CARGO_TARGET_DIR='/private/tmp/hearth-heartbox-target',CARGO_INCREMENTAL='0',CARGO_PROFILE_DEV_DEBUG='0')
log=pathlib.Path(sys.argv[1]); args=[toolchain+'/cargo',*sys.argv[2:]]
reserve=1024**3
if shutil.disk_usage('/private/tmp').free<reserve: raise SystemExit('1GiB disk reserve not met before Cargo')
started=time.monotonic(); aborted=False
with log.open('w') as output:
    process=subprocess.Popen(args,cwd=root,env=env,stdout=output,stderr=subprocess.STDOUT,start_new_session=True)
    while process.poll() is None:
        if shutil.disk_usage('/private/tmp').free<reserve:
            aborted=True; os.killpg(process.pid,signal.SIGINT)
            try: process.wait(timeout=5)
            except subprocess.TimeoutExpired:
                os.killpg(process.pid,signal.SIGKILL);process.wait()
            break
        time.sleep(.25)
    code=process.wait()
result={'command':args,'exit_code':code,'elapsed_secs':round(time.monotonic()-started,3),'disk_free_bytes':shutil.disk_usage('/private/tmp').free,'reserve_aborted':aborted,'log':str(log)}
print(json.dumps(result))
print('\n'.join(log.read_text().splitlines()[-32:]))
log.with_suffix(log.suffix+'.json').write_text(json.dumps(result,indent=2)+'\n')
sys.exit(code if code>=0 else 128-code)
