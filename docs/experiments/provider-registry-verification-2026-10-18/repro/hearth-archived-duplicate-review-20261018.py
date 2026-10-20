from pathlib import Path
import subprocess,json

folder=Path('/Users/cno/hearth/docs/experiments/provider-registry-verification-2026-10-18')
original=Path('/private/tmp/hearth-native-bundle-review-20261018.py').read_text()
original=original.replace("root/'independent-root-review.json'","root/'independent-archived-bundle-review.json'")
stream=Path('/private/tmp/hearth-native-provenance-review-20261018.py').read_text().split('# Stream the actual transport archive independently, without another extraction.')[1]
stream=stream.replace("root/'independent-source-provenance-review.json'","root/'independent-archived-bundle-review.json'")
script=original+"\nbundle_name='bundle-manifest-v2'\n"+stream+"\nprint('HEARTH_ARCHIVED_REVIEW '+json.dumps(record))\n"
r=subprocess.run(['/opt/homebrew/bin/limactl','shell','fcnest','--','python3','-'],input=script,text=True,capture_output=True,timeout=240)
if r.returncode:
 print(r.stdout[-4000:]);print(r.stderr[-2500:]);raise SystemExit(r.returncode)
lines=[line for line in r.stdout.splitlines() if line.startswith('HEARTH_ARCHIVED_REVIEW ')]
assert len(lines)==1
record=json.loads(lines[0].removeprefix('HEARTH_ARCHIVED_REVIEW '))
assert record['archiveContentInventoryVerified'] and record['completeInventoryVerified']==8540
(folder/'independent-archived-bundle-review.json').write_text(json.dumps(record,indent=2)+'\n')
print(json.dumps(record,indent=2))
