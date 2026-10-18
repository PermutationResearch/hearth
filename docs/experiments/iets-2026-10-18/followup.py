import hashlib,json,os,pathlib,subprocess,time,statistics
root=pathlib.Path('/home/cno.guest/hearth-iets-spike-20261018');out=root/'results'
base=json.loads((out/'runs.json').read_text());results=[]
try:
 subprocess.run(['sudo','sysctl','-w','vm.overcommit_memory=1'],check=True)
 for rep in range(5):
  profiles=['nix','iets-1','iets-4'];profiles=profiles[rep%3:]+profiles[:rep%3]
  for p in profiles:
   env=os.environ.copy();env.update({'XDG_CACHE_HOME':str(root/'client-caches'/p),'IETS_CACHE_DIR':str(root/'client-caches'/p/'iets'),'IETS_OFFLINE':'1','IETS_NO_FALLBACK':'1','NO_COLOR':'1','TERM':'dumb'})
   cmd=next(x['command'] for x in base if x['profile']==p and x['label']=='warm-1')
   stem=out/f'precise-warm-{rep+1}-{p}'
   with open(str(stem)+'.stdout','w') as so,open(str(stem)+'.stderr','w') as se:
    start=time.perf_counter();x=subprocess.run(['/usr/bin/time','-f','%M','-o',str(stem)+'.rss',*cmd],stdout=so,stderr=se,env=env,timeout=30);elapsed=time.perf_counter()-start
   results.append({'profile':p,'rep':rep+1,'wall_s':elapsed,'max_rss_kib':int(pathlib.Path(str(stem)+'.rss').read_text()),'exit':x.returncode,'stdout':pathlib.Path(str(stem)+'.stdout').read_text(),'command':cmd})
 # Trace an actual uncached native evaluation, outside timed measurements.
 env=os.environ.copy();env.update({'IETS_CACHE_DIR':str(root/'client-caches/iets-1/iets'),'IETS_OFFLINE':'1','IETS_NO_FALLBACK':'1'})
 cmd=next(x['command'] for x in base if x['profile']=='iets-1' and x['label']=='uncached-1')
 with open(out/'native-audit.stdout','w') as so,open(out/'native-audit.stderr','w') as se:
  audit=subprocess.run(['strace','-f','-e','trace=execve','-o',str(out/'native-audit.execve'),*cmd],env=env,stdout=so,stderr=se,timeout=60)
 (out/'precise-warm.json').write_text(json.dumps(results,indent=2)+'\n')
 summary={p:{'n':5,'wall_median_s':statistics.median(r['wall_s'] for r in results if r['profile']==p),'wall_min_s':min(r['wall_s'] for r in results if r['profile']==p),'wall_max_s':max(r['wall_s'] for r in results if r['profile']==p),'rss_median_kib':statistics.median(r['max_rss_kib'] for r in results if r['profile']==p)} for p in ['nix','iets-1','iets-4']}
 (out/'precise-summary.json').write_text(json.dumps(summary,indent=2)+'\n')
 print(json.dumps({'precise_warm':summary,'audit_exit':audit.returncode,'execve':(out/'native-audit.execve').read_text()}),flush=True)
finally:
 subprocess.run(['sudo','sysctl','-w','vm.overcommit_memory='+(root/'original-overcommit').read_text().strip()],check=True)
