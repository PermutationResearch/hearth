from pathlib import Path
from datetime import datetime,timezone
import json,os,tempfile

folder=Path('/Users/cno/hearth/docs/experiments/provider-registry-verification-2026-10-18')
proof=json.loads((folder/'postrestart-integrity.json').read_text())
assert proof['oldEvidenceChecked']==10 and not proof['oldEvidenceMismatches']
assert proof['frozenSourceChecked']==23 and not proof['sourceMismatches']
assert proof['postRestartCleanupVerified']
def save(path,text):
 with tempfile.NamedTemporaryFile(mode='w',dir=path.parent,prefix='.restart-evidence-',delete=False) as f:
  stage=Path(f.name);f.write(text);f.flush();os.fsync(f.fileno())
 os.replace(stage,path)
record={
 'atUtc':datetime.now(timezone.utc).isoformat(),
 'userAuthorization':'coordinate with OMP and restart fcnest yourself, then continue native verification',
 'ompCoordination':'Observed explicit no-active-VM-job confirmation and hold in Tern before restart; only a later serialized assembly window was granted.',
 'normalStop':{'command':'/opt/homebrew/bin/limactl stop fcnest','exitCode':0,'completedAtUtc':'2026-10-18T21:44:22Z'},
 'start':{'command':'/opt/homebrew/bin/limactl start --tty=false --timeout=120s fcnest','exitCode':0,'readyAtUtc':'2026-10-18T21:44:44Z'},
 'instance':'existing fcnest','vmDiskDeleted':False,'vmResized':False,
 'postRestartReadOnlyProof':'postrestart-integrity.json',
 'newBundleRejected':'empty manifest after storage interruption; no native execution',
 'nextWindow':'OMP may record/reclaim only the two failed generated outputs, revalidate inputs and both capacity gates, then reassemble/package/typecheck; independent review required before native execution.',
 'commitReleaseBlocked':True,'nixBlocked':'dedicated remote-builder access required',
}
save(folder/'vm-restart-recovery.json',json.dumps(record,indent=2)+'\n')
report=folder/'README.md'
text=report.read_text()
note='''## Authorized VM restart and recovery, 21:48 UTC

After OMP confirmed no active VM job and held its work, the explicitly authorized normal `limactl stop fcnest` completed at21:44:22UTC. Starting the same existing instance completed at21:44:44UTC. No force-stop, disk deletion, resize or image change was requested. See [restart receipt](vm-restart-recovery.json).

Guest command access is restored and its ext4 root is writable. All10 retained historical artifact/log pins and all23 frozen source files match. The scoped qualification-unit list and retained fixture UID process list are empty. This recovers the earlier unverified cleanup/access checks; it does not establish filesystem-wide integrity. The read-only [post-restart inventory](postrestart-integrity.json) rejected the interrupted new bundle: its manifest is empty (SHA256 e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855). No native vendor code ran from it.

OMP now owns a serialized recovery/assembly window: retain failure metadata, reclaim only the two invalid generated new outputs, verify unchanged full dependencies/source and both capacity gates, then rebuild a complete artifact and run the Linux package/type/shell checks. Native execution awaits independent inventory/source/archive review. Historical failed bundles, original snapshots, logs and complete archives remain preserved. Commit/release and Nix remain blocked.

'''
if '## Authorized VM restart and recovery, 21:48 UTC' not in text:
 text=text.replace('## Host cache recovery after user authorization',note+'## Host cache recovery after user authorization',1)
text=text.replace('Status: component verification passed; fresh native qualification blocked by storage I/O failure, 2026-10-18.','Status: component verification passed; VM access recovered and fresh native requalification in progress, 2026-10-18.',1)
save(report,text)
print('Recorded successful normal restart, restored guest access/cleanup, rejected damaged output, and continued native gates.')
