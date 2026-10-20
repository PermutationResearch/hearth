from pathlib import Path
import os,subprocess,json,time
root=Path('/home/cno.guest/hearth-provider-20261018');os.chdir(root)
env=os.environ.copy();env['CARGO_TARGET_DIR']='/home/cno.guest/hearth-target'
p=subprocess.run(['cargo','test','--offline','--release','--locked','-j1','-p','hearth-guest-session','--test','bundle','--test','bundle_state','--test','bundle_tree','--no-run','--message-format=json'],env=env,text=True,stdout=subprocess.PIPE,stderr=subprocess.PIPE,timeout=180)
print(p.stderr[-5000:],flush=True);assert p.returncode==0
artifacts={}
for line in p.stdout.splitlines():
 try: item=json.loads(line)
 except json.JSONDecodeError: continue
 if item.get('reason')=='compiler-artifact' and item.get('executable') and item['target']['name'] in ['bundle','bundle_state','bundle_tree']:
  artifacts[item['target']['name']]=item['executable']
assert len(artifacts)==3,artifacts
for name,expected in [('bundle','test result: ok. 10 passed; 0 failed;'),('bundle_state','test result: ok. 4 passed; 0 failed;'),('bundle_tree','test result: ok. 6 passed; 0 failed;')]:
 cmd=[artifacts[name],'--test-threads=1']
 if name!='bundle':cmd=['sudo','env','HEARTH_TEST_UID=25000']+cmd+['--ignored']
 r=subprocess.run(cmd,text=True,stdout=subprocess.PIPE,stderr=subprocess.STDOUT,timeout=120)
 (root/(name+'-real-layout-green-'+time.strftime('%Y%m%dT%H%M%SZ',time.gmtime())+'.log')).write_text(r.stdout);print(r.stdout,flush=True)
 assert expected in r.stdout,(name,expected)
