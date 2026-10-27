from pathlib import Path
import os, subprocess, hashlib, json
root=Path('/private/tmp/hearth-feedback-audit')
evidence=Path('/private/tmp/hearth-feedback-evidence')
source=root/'crates/hearth-optchat/src/lib.rs'
original=source.read_text()
nightly='/Users/cno/.rustup/toolchains/nightly-aarch64-apple-darwin'
results=[]
def run(name, changed, command, needle, env=None):
    assert changed != original
    source.write_text(changed)
    try:
        result=subprocess.run(command,cwd=root,env=env,stdout=subprocess.PIPE,stderr=subprocess.STDOUT,text=True)
        (evidence/f'{name}.log').write_text(result.stdout)
        caught=result.returncode != 0 and needle in result.stdout
        results.append({'name':name,'exit':result.returncode,'caught':caught})
        print(f'{name}: exit {result.returncode}; expected defect caught: {caught}',flush=True)
        if not caught: raise RuntimeError(result.stdout[-5000:])
    finally:
        source.write_text(original)
block='''        for part in nodes.keys().chain(&state.parts) {
            if part.checked_range().is_none() {
                return Err(RestoreError::NotATiling(format!(
                    "coordinate level {} index {} overflows",
                    part.level, part.index
                )));
            }
        }
'''
assert original.count(block)==1
night_env=os.environ.copy()
night_env.update(PATH=nightly+'/bin:/Users/cno/.cargo/bin:/opt/homebrew/bin:'+night_env['PATH'],RUSTC_WORKSPACE_WRAPPER='',RUSTC_WRAPPER='',CARGO_BUILD_JOBS='1',CARGO_INCREMENTAL='0',CARGO_PROFILE_DEV_DEBUG='0',HSM_BUILD_QUEUE_TIMEOUT_SECS='300')
run('fuzz-without-restore-fix',original.replace(block,''),[
    'bash','/Users/cno/hyper-stigmergic-morphogenesisII/scripts/build-queue.sh','run','--','env',f'DYLD_LIBRARY_PATH={nightly}/lib',
    '/Users/cno/.cargo/bin/cargo-fuzz','run','optchat_restore',str(root/'fuzz/seeds/optchat_restore'),
    '--fuzz-dir','/private/tmp/hearth-feedback-fuzz','--target-dir','/private/tmp/hearth-feedback-fuzz-target','--dev','--','-runs=0','-seed=271026'
], 'attempt to shift left with overflow',night_env)
push='        self.view.push(Part { level: 0, index });\n'
assert original.count(push)==1
run('schedule-drops-history',original.replace(push,''),[
    '/private/tmp/hearth-feedback-cargo','test','--locked','--offline','-p','hearth-optchat','--test','state_properties',
    'generated_memory_schedules_preserve_history_and_replay','--','--exact','--nocapture'
], 'minimal failing input')
closing='        out.push_str("</chat>");'
assert original.count(closing)==1
run('expect-render-changes',original.replace(closing,'        out.push_str("<changed>");'),[
    '/private/tmp/hearth-feedback-cargo','test','--locked','--offline','-p','hearth-optchat','--test','output_expectations','--','--nocapture'
], 'memory output changed')
assert source.read_text()==original
(evidence/'mutation-results.json').write_text(json.dumps(results,indent=2)+'\n')
regression=root/'crates/hearth-optchat/tests/proptest-regressions/state_properties.txt'
if regression.exists():
    (evidence/'schedule-shrunk-regression.txt').write_bytes(regression.read_bytes())
    regression.unlink()
print('Restored the exact fixed source after every mutation.',flush=True)
