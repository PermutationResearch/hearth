#!/usr/bin/env python3
"""One affected target at a time; preserve receipts before reclaiming owned executables."""
import hashlib,json,os,pathlib,re,shutil,signal,subprocess,sys,time
root=pathlib.Path('/private/tmp/heartbox-phase2-design');candidate='/Users/cno/hearth-wt/heartbox-standalone'
runner='/private/tmp/heartbox-standalone-design/run-private-cargo.py'
env=os.environ.copy();env['HEARTH_TEST_CLI_BIN']='/private/tmp/hearth-heartbox-target/debug/hearth'
env['HEARTH_TEST_DATABASE_URL']='host=/private/tmp/hb-pg-01a1744e port=55479 dbname=postgres user=cno'
tmp=root/'legacy-temp';tmp.mkdir(exist_ok=True);env['TMPDIR']=str(tmp)
receipt={'targets':[],'reclaimed':[]}
def run(command,log,environment=env,limit=300):
 with log.open('w') as stream:
  process=subprocess.Popen(command,cwd=candidate,env=environment,stdout=stream,stderr=subprocess.STDOUT,start_new_session=True)
  started=time.monotonic()
  while process.poll() is None:
   if runner not in command and (time.monotonic()-started>limit or shutil.disk_usage('/private/tmp').free<1024**3):
    os.killpg(process.pid,signal.SIGINT)
    try:process.wait(timeout=10)
    except subprocess.TimeoutExpired:os.killpg(process.pid,signal.SIGKILL);process.wait()
    break
   time.sleep(1)
  return process.wait()
def reclaim(executable):
 for path in [executable,executable.with_suffix('.d')]:
  if path.is_file():
   receipt['reclaimed'].append({'path':str(path),'bytes':path.stat().st_size,'sha256':hashlib.sha256(path.read_bytes()).hexdigest()});path.unlink()
for target in ['fleet_integration','heartbox_native','heartbox_runtime','heartbox_store','heartbox_sessions_migration']:
 print('START '+target,flush=True)
 if target=='fleet_integration':
  build=root/f'baseline-{target}-build.log';outer=root/f'baseline-{target}-build-runner.log'
  code=run([sys.executable,runner,'--log',str(build),'--timeout-secs','240','test','-p','hearth-control','--test',target,'--offline','--locked','-j','1','--no-run'],outer)
  if code:raise SystemExit('build failed '+target)
  found=re.search(r'Executable tests/'+target+r'\.rs \(([^)]+)\)',build.read_text());assert found,build.read_text()
  executable=pathlib.Path(found.group(1));log=root/f'baseline-{target}.log'
  portable=env.copy();portable['PATH']=str(root/'portable-bin')+':'+env.get('PATH','')
  code=run([str(executable),'--test-threads=1','--nocapture'],log,portable)
 else:
  log=root/f'baseline-{target}.log';outer=root/f'baseline-{target}-runner.log'
  code=run([sys.executable,runner,'--log',str(log),'--timeout-secs','240','test','-p','hearth-control','--test',target,'--offline','--locked','-j','1','--','--include-ignored','--test-threads=1','--nocapture'],outer)
  found=re.search(r'Running tests/'+target+r'\.rs \(([^)]+)\)',log.read_text());assert found,log.read_text()
  executable=pathlib.Path(found.group(1))
 output=log.read_text();summaries=re.findall(r'test result: ok\. (\d+) passed; (\d+) failed; (\d+) ignored',output)
 record={'target':target,'exit':code,'log':str(log),'summaries':summaries,'executable_sha256':hashlib.sha256(executable.read_bytes()).hexdigest() if executable.exists() else None,'fixture_path_compatibility':target=='fleet_integration'}
 receipt['targets'].append(record);(root/'compatibility-gates-manifest.json').write_text(json.dumps(receipt,indent=2)+'\n')
 print(json.dumps(record),flush=True)
 if code or not summaries or sum(int(s[0]) for s in summaries)==0 or any(int(s[1]) for s in summaries):raise SystemExit('gate failed '+target)
 assert executable.parent==pathlib.Path('/private/tmp/hearth-heartbox-target/debug/deps') and executable.name.startswith(target+'-')
 reclaim(executable);(root/'compatibility-gates-manifest.json').write_text(json.dumps(receipt,indent=2)+'\n')
 print('FINISHED '+target+' free_bytes='+str(shutil.disk_usage('/private/tmp').free),flush=True)
print('ALL_REQUESTED_COMPATIBILITY_GATES_PASSED',flush=True)
