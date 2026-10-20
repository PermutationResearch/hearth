from pathlib import Path
import hashlib,json,os,re,shutil,signal,subprocess,time
base=Path(__file__).resolve().parent;source=base/'source'
manifest=json.loads((base/'source-manifest.json').read_text())
assert all(hashlib.sha256((source/path).read_bytes()).hexdigest()==digest for path,digest in manifest.items())
mutant=base/'history-mutant';shutil.copytree(source,mutant)
p=mutant/'crates/hearth-control/src/memory.rs';text=p.read_text()
old="SELECT kind || ': ' || text FROM thread_memory_log WHERE thread_id = $1 AND seq = $2"
new="SELECT text FROM thread_memory_nodes WHERE thread_id = $1 AND level = 0 AND idx = $2"
assert text.count(old)==1;p.write_text(text.replace(old,new))
(base/'history-mutant-memory.rs.txt').write_text(p.read_text())
env=dict(os.environ,RUSTC_WRAPPER='',CARGO_INCREMENTAL='0',CARGO_TARGET_DIR='/home/cno.guest/hearth-target',HEARTH_TEST_DATABASE_URL='host=/var/run/postgresql dbname=postgres',CARGO_TERM_COLOR='never')
common=['/home/cno.guest/.cargo/bin/cargo','test','--release','--locked','--offline','-j1','--config','profile.release.package.hearth-control.opt-level=0']
minimum=shutil.disk_usage('/').free;results=[]
def run(name,cmd,cwd,limit):
    global minimum
    stop=None;started=time.monotonic()
    with (base/(name+'.log')).open('w') as log:
        child=subprocess.Popen(cmd,cwd=cwd,env=env,stdout=log,stderr=subprocess.STDOUT,start_new_session=True)
        while child.poll() is None:
            minimum=min(minimum,shutil.disk_usage('/').free)
            if (base/'abort').exists():stop='Mac capacity guard'
            elif minimum<1024**3:stop='VM capacity guard'
            elif time.monotonic()-started>limit:stop='phase time limit'
            if stop:
                os.killpg(child.pid,signal.SIGTERM)
                try:child.wait(10)
                except subprocess.TimeoutExpired:os.killpg(child.pid,signal.SIGKILL);child.wait()
                break
            time.sleep(1)
        code=child.wait()
    text=(base/(name+'.log')).read_text()
    counts=[dict(zip(['passed','failed','ignored','measured','filtered'],map(int,m))) for m in re.findall(r'test result: \w+\. (\d+) passed; (\d+) failed; (\d+) ignored; (\d+) measured; (\d+) filtered out',text)]
    result={'name':name,'command':cmd,'exit':code,'stop':stop,'seconds':time.monotonic()-started,'counts':counts}
    results.append(result);(base/'proof-results.json').write_text(json.dumps({'results':results,'minimumVmAvailableBytes':minimum},indent=2)+'\n')
    print(json.dumps(result),flush=True)
    return code,text
code,text=run('history-red',common+['-p','hearth-control','--test','optchat_durability','--','--exact','summarized_history_is_recoverable_through_zoom_and_survives_reload','--nocapture'],mutant,180)
assert code==101 and 'zoom lost the original history' in text and '0 passed; 1 failed' in text,'history mutation did not reach its intended assertion'
# Explicitly recompile original after a mutation shares the artifact cache.
(source/'crates/hearth-control/src/memory.rs').touch()
(source/'crates/hearth-control/tests/optchat_durability.rs').touch()
code,text=run('control-green',common+['-p','hearth-control','--test','optchat_durability','--test','threads','--test','thread_tools','--no-fail-fast','--','--test-threads=1'],source,330)
assert code==0 and len(results[-1]['counts'])==3 and all(c['passed']>0 and not c['failed'] for c in results[-1]['counts']),'control regression suite did not pass'
code,text=run('optchat-core',common+['-p','hearth-optchat'],source,120)
assert code==0 and sum(c['passed'] for c in results[-1]['counts'])>0 and not any(c['failed'] for c in results[-1]['counts']),'OptChat core did not pass'
clippy=['/home/cno.guest/.cargo/bin/cargo','clippy','--release','--locked','--offline','-j1','--config','profile.release.package.hearth-control.opt-level=0','--no-deps','-p','hearth-control','--test','optchat_durability','--','-D','warnings']
code,text=run('clippy',clippy,source,180)
unchanged=all(hashlib.sha256((source/path).read_bytes()).hexdigest()==digest for path,digest in manifest.items())
result={'results':results,'minimumVmAvailableBytes':minimum,'sourceUnchanged':unchanged,'clippyPassed':code==0}
(base/'proof-results.json').write_text(json.dumps(result,indent=2)+'\n');print(json.dumps(result),flush=True)
assert unchanged,'original source bytes changed'
