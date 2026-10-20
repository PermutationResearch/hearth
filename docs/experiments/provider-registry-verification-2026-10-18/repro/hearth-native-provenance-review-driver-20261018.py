from pathlib import Path
import subprocess, json, hashlib, sys

manifest_pin,archive_pin=sys.argv[1:]
repo=Path('/Users/cno/hearth')
folder=repo/'docs/experiments/provider-registry-verification-2026-10-18'
frozen=json.loads((repo/'adapters/acp/qualification/reviewed-source-literal-20261018.json').read_text())
for relative,digest in frozen['sourceSha256'].items():
    assert hashlib.sha256((repo/'adapters/acp'/relative).read_bytes()).hexdigest()==digest,relative
original=Path('/private/tmp/hearth-native-bundle-review-20261018.py').read_text()
script=Path('/private/tmp/hearth-native-provenance-review-20261018.py').read_text()
script=script.replace("source=Path('/tmp/hearth-native-bundle-review-20261018.py').read_text()",'source='+repr(original))
script+='\nfrozen_source='+repr(frozen['sourceSha256'])+'\n'
script+='''
for relative,digest in frozen_source.items():
    assert hashed(root/'source'/relative)==digest,relative
runtime_inputs=['adapter.ts','backend.ts','launch.ts','native-process.ts','codex.ts','claude.ts','server.ts','bundle.ts','runtime-admission.ts','package.json','package-lock.json','compatibility.json']
for relative in runtime_inputs:
    assert actual[relative]['sha256']==frozen_source[relative],relative
record.update(frozenSourceFilesChecked=len(frozen_source),bundledRuntimeInputsChecked=len(runtime_inputs),sourceMismatches=[])
(root/'independent-source-provenance-review.json').write_text(json.dumps(record,indent=2)+chr(10))
print('HEARTH_REVIEW_JSON '+json.dumps(record))
'''
result=subprocess.run(['/opt/homebrew/bin/limactl','shell','fcnest','--','python3','-','bundle-source-provenance-v2',manifest_pin,archive_pin],input=script,text=True,capture_output=True,timeout=240)
if result.returncode:
    print(result.stdout[-5000:])
    print(result.stderr[-3000:])
    raise SystemExit(result.returncode)
lines=[line for line in result.stdout.splitlines() if line.startswith('HEARTH_REVIEW_JSON ')]
assert len(lines)==1
record=json.loads(lines[0].removeprefix('HEARTH_REVIEW_JSON '))
assert record['archiveContentInventoryVerified'] and record['frozenSourceFilesChecked']==23 and record['bundledRuntimeInputsChecked']==12
(folder/'independent-source-provenance-review.json').write_text(json.dumps(record,indent=2)+'\n')
print(json.dumps(record,indent=2))
