import json,os,pathlib,subprocess,time
root=pathlib.Path('/home/cno.guest/hearth-agentbox-01a16eaa'); os.chdir(root)
out=root/'verification-final';out.mkdir(exist_ok=True)
env=os.environ.copy();env.update(CARGO_TARGET_DIR='/home/cno.guest/hearth-target',CARGO_INCREMENTAL='0',HEARTH_TEST_DATABASE_URL='host=/var/run/postgresql dbname=postgres')
base=['cargo','test','--release','--locked','--offline','-j1','--config','profile.release.package.hearth-control.opt-level=0','-p','hearth-control']
source=root/'crates/hearth-control/src/threads/calls.rs'; original=source.read_bytes(); needle=b'"fleet_cancel" | "fleet_complete"'; assert original.count(needle)==1
red=out/'completion-route-red.log'; green=out/'affected-green.log'
def run(args,path):
 start=time.monotonic()
 with path.open('w') as log: p=subprocess.run(base+args,env=env,stdin=subprocess.DEVNULL,stdout=log,stderr=subprocess.STDOUT)
 return p.returncode,round(time.monotonic()-start,3)
try:
 source.write_bytes(original.replace(needle,b'"fleet_cancel"'))
 print('running removed-route regression',flush=True)
 rc,secs=run(['--test','fleet_tools','complete_tool_reaches_the_ledger_and_refuses_an_empty_fleet','--','--exact','--nocapture'],red)
finally: source.write_bytes(original)
text=red.read_text()
assert rc!=0 and '1 failed' in text and 'completion must reach the ledger gate' in text, text[-6000:]
print('expected red proof confirmed',rc,secs,flush=True)
print('running restored-route affected suites',flush=True)
gc,gs=run(['--test','fleet_driver','--test','thread_fleet','--test','fleet_tools'],green)
print(green.read_text()[-6500:],flush=True)
result={'red':{'exit':rc,'seconds':secs,'proof':'removed fleet_complete dispatch; one test fails at ledger-gate assertion'},'green':{'exit':gc,'seconds':gs},'calls_restored':source.read_bytes()==original}
(out/'result.json').write_text(json.dumps(result,indent=2)+'\n');print(json.dumps(result),flush=True)
assert gc==0
