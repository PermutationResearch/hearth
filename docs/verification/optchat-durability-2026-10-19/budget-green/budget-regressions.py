from pathlib import Path
import hashlib,json,os,re,shutil,signal,subprocess,time
base=Path(__file__).resolve().parent;source=base/'source';manifest=json.loads((base/'source-manifest.json').read_text())
assert all(hashlib.sha256((source/p).read_bytes()).hexdigest()==sha for p,sha in manifest.items())
env=dict(os.environ,RUSTC_WRAPPER='',CARGO_INCREMENTAL='0',CARGO_TARGET_DIR='/home/cno.guest/hearth-target',HEARTH_TEST_DATABASE_URL='host=/var/run/postgresql dbname=postgres',CARGO_TERM_COLOR='never')
common=['/home/cno.guest/.cargo/bin/cargo','test','--release','--locked','--offline','-j1','--config','profile.release.package.hearth-control.opt-level=0','-p','hearth-control']
minimum=shutil.disk_usage('/').free;results=[]
phases=[('threads',common+['--test','threads','--','--test-threads=1'],18),('ancestor-budget',common+['--test','subagents','--','--exact','subagents_spend_from_the_parents_budget','--nocapture'],1)]
for name,cmd,expected in phases:
    started=time.monotonic();stop=None
    with (base/(name+'.log')).open('w') as log:
        child=subprocess.Popen(cmd,cwd=source,env=env,stdout=log,stderr=subprocess.STDOUT,start_new_session=True)
        while child.poll() is None:
            minimum=min(minimum,shutil.disk_usage('/').free)
            if (base/'abort').exists():stop='Mac capacity guard'
            elif minimum<1024**3:stop='VM capacity guard'
            elif time.monotonic()-started>180:stop='phase time limit'
            if stop:
                os.killpg(child.pid,signal.SIGTERM)
                try:child.wait(10)
                except subprocess.TimeoutExpired:os.killpg(child.pid,signal.SIGKILL);child.wait()
                break
            time.sleep(1)
        code=child.wait()
    text=(base/(name+'.log')).read_text()
    counts=[dict(zip(['passed','failed','ignored','measured','filtered'],map(int,m))) for m in re.findall(r'test result: \w+\. (\d+) passed; (\d+) failed; (\d+) ignored; (\d+) measured; (\d+) filtered out',text)]
    result={'name':name,'command':cmd,'exit':code,'stop':stop,'counts':counts,'seconds':time.monotonic()-started};results.append(result)
    print(json.dumps(result),flush=True)
    (base/'budget-regression-results.json').write_text(json.dumps({'results':results,'minimumVmAvailableBytes':minimum},indent=2)+'\n')
    assert code==0 and len(counts)==1 and counts[0]['passed']==expected and counts[0]['failed']==0,'regression failed or selected no tests'
record={'results':results,'minimumVmAvailableBytes':minimum,'sourceUnchanged':all(hashlib.sha256((source/p).read_bytes()).hexdigest()==sha for p,sha in manifest.items())}
(base/'budget-regression-results.json').write_text(json.dumps(record,indent=2)+'\n');print(json.dumps(record),flush=True)
