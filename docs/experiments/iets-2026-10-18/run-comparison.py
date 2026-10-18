#!/usr/bin/env python3
import hashlib,json,os,pathlib,resource,shutil,signal,statistics,subprocess,time
root=pathlib.Path('/home/cno.guest/hearth-iets-spike-20261018'); out=root/'results';out.mkdir(exist_ok=True)
flake=root/'flake'; realnix=pathlib.Path(shutil.which('nix')).resolve(); iets=root/'iets'
original={f.name:hashlib.sha256(f.read_bytes()).hexdigest() for f in flake.iterdir()}
(out/'source-hashes.json').write_text(json.dumps(original,indent=2)+'\n')
(root/'failure-type').mkdir(exist_ok=True);(root/'failure-syntax').mkdir(exist_ok=True)
for name in ('failure-type','failure-syntax'):
 for f in flake.iterdir():shutil.copy2(f,root/name/f.name)
p=root/'failure-type/guest.nix';p.write_text(p.read_text().replace('networking.firewall.enable = false;','networking.firewall.enable = "spike-invalid-boolean";'))
p=root/'failure-syntax/guest.nix';p.write_text(p.read_text().replace('imports = [ "${modulesPath}/profiles/minimal.nix" ];','imports = [ "${modulesPath}/profiles/minimal.nix" ]'))
profiles=['nix','iets-1','iets-4']; rows=[]
def command(profile,path,attr,uncached=False,structured=False):
 if profile=='nix':
  args=[str(realnix),'--extra-experimental-features','nix-command flakes','eval','--offline','--no-write-lock-file','--raw']
  if uncached:args+=['--option','eval-cache','false']
 else:
  args=[str(iets),'eval','--workers','1' if profile=='iets-1' else '4','--raw']
  if uncached:args+=['--no-cache']
 if structured:args+=['--log-format','internal-json','--show-trace']
 args+=[('path:' if profile=='nix' else '')+str(path)+'#'+attr];return args

def tree_rss(pid):
 seen=set();total=0;pending=[pid]
 while pending:
  p=pending.pop()
  if p in seen:continue
  seen.add(p)
  try:
   status=pathlib.Path(f'/proc/{p}/status').read_text()
   total+=next((int(l.split()[1]) for l in status.splitlines() if l.startswith('VmRSS:')),0)
   pending+=list(map(int,pathlib.Path(f'/proc/{p}/task/{p}/children').read_text().split()))
  except (FileNotFoundError,ProcessLookupError,PermissionError):pass
 return total

def run(label,profile,attr='packages.aarch64-linux.rootfs.drvPath',path=flake,uncached=False,structured=False):
 env=os.environ.copy();env.update({'XDG_CACHE_HOME':str(root/'client-caches'/profile),'IETS_CACHE_DIR':str(root/'client-caches'/profile/'iets'),'IETS_OFFLINE':'1','IETS_NO_FALLBACK':'1','IETS_NIX_BIN_DIR':str(realnix.parent),'NO_COLOR':'1','TERM':'dumb'})
 args=command(profile,path,attr,uncached,structured);base=out/(label+'-'+profile)
 start=time.monotonic();peak=0;guard=None
 with open(str(base)+'.stdout','w') as so,open(str(base)+'.stderr','w') as se:
  proc=subprocess.Popen(['/usr/bin/time','-f','{"wall_s":%e,"user_s":%U,"sys_s":%S,"max_rss_kib":%M,"exit":%x}','-o',str(base)+'.time.json',*args],stdout=so,stderr=se,env=env,start_new_session=True,preexec_fn=lambda:resource.setrlimit(resource.RLIMIT_CORE,(0,0)))
  while proc.poll() is None:
   peak=max(peak,tree_rss(proc.pid))
   if peak>2*1024*1024:guard='RSS exceeded 2 GiB'
   elif time.monotonic()-start>150:guard='150s timeout'
   if guard:
    os.killpg(proc.pid,signal.SIGKILL);break
   time.sleep(.08)
  rc=proc.wait()
 elapsed=time.monotonic()-start
 timing=pathlib.Path(str(base)+'.time.json').read_text()
 try:m=json.loads(timing.splitlines()[-1])
 except (ValueError,IndexError):m={}
 row={'label':label,'profile':profile,'command':args,'uncached':uncached,'structured':structured,'exit':rc,'wall_s':m.get('wall_s',elapsed),'user_s':m.get('user_s'),'sys_s':m.get('sys_s'),'max_rss_kib':m.get('max_rss_kib'),'sampled_tree_peak_kib':peak,'guard':guard,'stdout':pathlib.Path(str(base)+'.stdout').read_text(),'stderr_file':base.name+'.stderr'}
 rows.append(row);(out/'runs.json').write_text(json.dumps(rows,indent=2)+'\n')
 print(json.dumps({k:row[k] for k in ('label','profile','exit','wall_s','max_rss_kib','guard')}),flush=True)
 if guard:raise RuntimeError(guard)
 return row

try:
 # First use of each isolated client cache; OS page cache is not flushed.
 for p in profiles:run('first-isolated-cache',p)
 # Rotation changes which client runs first on each repetition.
 for regime in ('warm','uncached'):
  for rep in range(3):
   for p in profiles[rep:]+profiles[:rep]:run(f'{regime}-{rep+1}',p,uncached=regime=='uncached')
 for attr in ('packages.aarch64-linux.kernel.drvPath','packages.aarch64-linux.default.drvPath','packages.x86_64-linux.rootfs.drvPath','packages.x86_64-linux.kernel.drvPath','packages.x86_64-linux.default.drvPath'):
  for p in profiles:run('path-'+attr.split('.')[1]+'-'+attr.split('.')[2],p,attr)
 for case,path,attr in [('missing-attr',flake,'packages.aarch64-linux.rootfss.drvPath'),('type-error',root/'failure-type','packages.aarch64-linux.rootfs.drvPath'),('syntax-error',root/'failure-syntax','packages.aarch64-linux.rootfs.drvPath')]:
  for p in ('nix','iets-1'):
   run('failure-'+case,p,attr,path=path,uncached=True,structured=True)
 checks={}
 for label in sorted({r['label'] for r in rows if not r['label'].startswith('failure-')}):
  rs=[r for r in rows if r['label']==label]
  checks[label]={'all_succeeded':all(r['exit']==0 for r in rs),'paths_match':len({r['stdout'] for r in rs})==1,'paths':{r['profile']:r['stdout'] for r in rs}}
 summary={'versions':{'nix':subprocess.check_output([str(realnix),'--version'],text=True).strip(),'iets':subprocess.check_output([str(iets),'version'],text=True).strip()},'method':'fresh process per trial; 3 rotated warm and 3 uncached repetitions; no page-cache flush; GNU time max RSS; RSS/timeout guard; no builds','path_checks':checks,'benchmarks':{}}
 for regime in ('warm','uncached'):
  for p in profiles:
   rs=[r for r in rows if r['profile']==p and r['label'].startswith(regime+'-')]
   summary['benchmarks'][regime+'-'+p]={'n':len(rs),'all_succeeded':all(r['exit']==0 for r in rs),'wall_median_s':statistics.median(r['wall_s'] for r in rs),'wall_min_s':min(r['wall_s'] for r in rs),'wall_max_s':max(r['wall_s'] for r in rs),'rss_median_kib':statistics.median(r['max_rss_kib'] for r in rs),'rss_max_kib':max(r['max_rss_kib'] for r in rs)}
 summary['source_hashes_unchanged']=original=={f.name:hashlib.sha256(f.read_bytes()).hexdigest() for f in flake.iterdir()}
 (out/'summary.json').write_text(json.dumps(summary,indent=2)+'\n')
 print(json.dumps(summary),flush=True)
finally:
 old=(root/'original-overcommit').read_text().strip();subprocess.run(['sudo','sysctl','-w','vm.overcommit_memory='+old],check=True)
