from pathlib import Path
import hashlib,json,subprocess,shutil,datetime
source=Path('/private/tmp/heartbox-phase2-design')
checkout=Path('/Users/cno/hearth-wt/heartbox-standalone')
destination=checkout/'docs/verification/heartbox-selected-files-2026-10-25'
evidence=destination/'evidence'
evidence.mkdir(parents=True,exist_ok=True)
records=[]
for item in sorted(source.rglob('*')):
 if not item.is_file(): continue
 relative=item.relative_to(source)
 if len(relative.parts)>1 and relative.parts[0] not in ('store-evidence','portable-bin'): continue
 selected=item.suffix in ('.log','.json','.patch','.py') or item.name.startswith(('prove_','preconsolidation-')) or item.name in ('papercuts.md','cli-papercuts.md','contract.md') or relative.parts[0] in ('store-evidence','portable-bin')
 if not selected: continue
 target_relative=relative
 if item.suffix=='.json' and not item.stem.endswith('manifest'):
  target_relative=relative.with_name(item.stem+'-manifest.json')
 target=evidence/target_relative
 target.parent.mkdir(parents=True,exist_ok=True)
 shutil.copyfile(item,target)
 records.append({'original':str(item),'path':str(target.relative_to(destination)),'sha256':hashlib.sha256(item.read_bytes()).hexdigest(),'bytes':item.stat().st_size})
(destination/'evidence-manifest.json').write_text(json.dumps({'captured_at_utc':datetime.datetime.now(datetime.timezone.utc).isoformat(),'files':records},indent=2)+'\n')
files=set()
for command in [['git','diff','HEAD','--name-only','-z'],['git','ls-files','--others','--exclude-standard','-z']]:
 for name in subprocess.check_output(command,cwd=checkout).decode().split('\0'):
  if name and not name.startswith('docs/verification/heartbox-selected-files-2026-10-25/'):
   files.add(name)
manifest={}
for name in sorted(files):
 path=checkout/name
 if path.is_file(): manifest[name]={'sha256':hashlib.sha256(path.read_bytes()).hexdigest(),'bytes':path.stat().st_size}
(destination/'source-manifest.json').write_text(json.dumps({'checkout':str(checkout),'base':subprocess.check_output(['git','rev-parse','HEAD'],cwd=checkout,text=True).strip(),'branch':subprocess.check_output(['git','branch','--show-current'],cwd=checkout,text=True).strip(),'working_tree_changes_included':True,'files':manifest},indent=2)+'\n')
print(json.dumps({'sources':len(manifest),'evidence_files':len(records),'destination':str(destination)}))
