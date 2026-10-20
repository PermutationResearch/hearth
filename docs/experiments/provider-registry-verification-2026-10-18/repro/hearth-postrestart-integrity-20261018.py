from pathlib import Path
from datetime import datetime,timezone
import json,subprocess,hashlib,os,tempfile

repo=Path('/Users/cno/hearth')
folder=repo/'docs/experiments/provider-registry-verification-2026-10-18'
failure=json.loads((repo/'adapters/acp/qualification/source-provenance-v2-storage-block-20261018.json').read_text())
frozen=json.loads((repo/'adapters/acp/qualification/reviewed-source-literal-20261018.json').read_text())
prefix=Path('/private/tmp/hearth-native-bundle-review-20261018.py').read_text().split('archive=hashed(')[0]
prefix=prefix.replace("bundle=root/'bundle-manifest-v2'","bundle=root/'bundle-source-provenance-v2'")
prefix=prefix.replace("expected='2e0257c00692f5e5def1c71c633ce0e534e8a8692ec5b6b5d72e064a73918aea'","expected=measured_manifest")
script='''from pathlib import Path
import os,json,hashlib,subprocess,time
root=Path('/home/cno.guest/hearth-acp-manifest-v2.KNgbneu0')
def digest(path):
 h=hashlib.sha256()
 with open(path,'rb') as f:
  for chunk in iter(lambda:f.read(65536),b''):h.update(chunk)
 return h.hexdigest()
result={'checkedAtUtc':time.strftime('%Y-%m-%dT%H:%M:%SZ',time.gmtime()),'bootId':Path('/proc/sys/kernel/random/boot_id').read_text().strip(),'oldEvidenceMismatches':[],'sourceMismatches':[],'nativeExecuted':False}
'''
script+='old_expected='+repr(failure['preservedBeforeBuild'])+'\nfrozen_source='+repr(frozen['sourceSha256'])+'\n'
script+='''for path,expected_hash in old_expected.items():
 try: actual_hash=digest(path)
 except OSError as e: result['oldEvidenceMismatches'].append({'path':path,'error':str(e)});continue
 if actual_hash!=expected_hash:result['oldEvidenceMismatches'].append({'path':path,'expected':expected_hash,'actual':actual_hash})
for relative,expected_hash in frozen_source.items():
 try: actual_hash=digest(root/'source'/relative)
 except OSError as e:result['sourceMismatches'].append({'path':relative,'error':str(e)});continue
 if actual_hash!=expected_hash:result['sourceMismatches'].append({'path':relative,'expected':expected_hash,'actual':actual_hash})
result['oldEvidenceChecked']=len(old_expected)
result['frozenSourceChecked']=len(frozen_source)
measured_manifest=digest(root/'bundle-source-provenance-v2/manifest.json')
'''
script+='inventory_program='+repr(prefix)+'\n'
script+='''try:
 exec(compile(inventory_program,'bounded-readonly-inventory','exec'))
 codex='node_modules/@openai/codex-linux-arm64/vendor/aarch64-unknown-linux-musl/bin/codex'
 assert actual[codex]['sha256']=='8a96f66d059d653e68bfd5f3c79337e6f1d7d170d80bf705eb7d0249b34c0ece'
 runtime_inputs=['adapter.ts','backend.ts','launch.ts','native-process.ts','codex.ts','claude.ts','server.ts','bundle.ts','runtime-admission.ts','package.json','package-lock.json','compatibility.json']
 for relative in runtime_inputs:assert actual[relative]['sha256']==frozen_source[relative],relative
 result.update(bundleInventoryPassed=True,bundleManifestSha256=measured_manifest,bundleEntries=len(actual),bundleRegularBytes=total,bundledRuntimeInputsChecked=len(runtime_inputs),fixedVendorPinsPassed=True)
except Exception as e:
 result.update(bundleInventoryPassed=False,bundleManifestSha256=measured_manifest,bundleError=repr(e))
units=subprocess.run(['systemctl','list-units','--all','--plain','--no-legend','hearth-acp-*.service','hearth-provider-test-*.service'],capture_output=True,text=True,check=True)
result['ownedQualificationUnits']=[line.split()[0] for line in units.stdout.splitlines() if line.strip()]
pids=subprocess.run(['pgrep','-u','25000'],capture_output=True,text=True)
assert pids.returncode in (0,1)
result['retainedRootFixtureUidPids']=pids.stdout.splitlines()
df=subprocess.run(['df','-k','/'],capture_output=True,text=True,check=True)
result['guestAvailableKiB']=int(df.stdout.splitlines()[-1].split()[3])
mount=subprocess.run(['findmnt','-no','SOURCE,FSTYPE,OPTIONS','/'],capture_output=True,text=True,check=True)
result['rootMount']=mount.stdout.strip()
result['postRestartCleanupVerified']=not result['ownedQualificationUnits'] and not result['retainedRootFixtureUidPids']
print(json.dumps(result))
'''
run=subprocess.run(['/opt/homebrew/bin/limactl','shell','fcnest','--','python3','-'],input=script,text=True,capture_output=True,timeout=180)
if run.returncode:
 print(run.stderr[-3000:]);raise SystemExit(run.returncode)
result=json.loads(run.stdout)
result['hostAvailableKiB']=os.statvfs('/Users/cno/hearth').f_bavail*os.statvfs('/Users/cno/hearth').f_frsize//1024
with tempfile.NamedTemporaryFile(mode='w',dir=folder,prefix='.postrestart-',delete=False) as f:
 stage=Path(f.name);json.dump(result,f,indent=2);f.write('\n');f.flush();os.fsync(f.fileno())
os.replace(stage,folder/'postrestart-integrity.json')
print(json.dumps(result,indent=2))
if result['oldEvidenceMismatches'] or result['sourceMismatches'] or not result['bundleInventoryPassed'] or not result['postRestartCleanupVerified']:raise SystemExit(1)
