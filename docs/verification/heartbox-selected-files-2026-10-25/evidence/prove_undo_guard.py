import difflib, hashlib, json, pathlib, subprocess, sys
root=pathlib.Path('/Users/cno/hearth-wt/heartbox-standalone')
path=root/'crates/hearth-cli/src/heartbox/export_journal.rs'
evidence=pathlib.Path('/private/tmp/heartbox-phase2-design')
original=path.read_bytes()
text=original.decode()
guard='''    if current.as_ref() != Some(&record.after) {
        return Err(format!(
            "undo-export refused: {} differs from the exported postimage; later edits were preserved",
            record.request.output.display()
        ));
    }
'''
assert text.count(guard)==1
mutated=text.replace(guard,'')
(evidence/'cli-undo-guard.patch').write_text(''.join(difflib.unified_diff(text.splitlines(True),mutated.splitlines(True),fromfile=str(path),tofile=str(path))))
args=['test','-p','hearth-cli','--test','heartbox_phase2','--offline','--locked','-j1','replace_saves_beforeimage_and_undo_refuses_later_content_or_mode_edits','--','--exact']
runner=str(evidence/'run_cli_check.py')
try:
    path.write_text(mutated)
    red=subprocess.run([sys.executable,runner,str(evidence/'cli-undo-guard-red.log'),*args],check=False)
finally:
    path.write_bytes(original)
assert path.read_bytes()==original
if red.returncode!=101:
    raise SystemExit(f'expected red test exit101, got {red.returncode}; source restored')
green=subprocess.run([sys.executable,runner,str(evidence/'cli-undo-guard-green.log'),*args],check=False)
receipt={'source':str(path),'restored_sha256':hashlib.sha256(original).hexdigest(),'restored_exact':path.read_bytes()==original,'red_exit':red.returncode,'green_exit':green.returncode,'test':args[-3]}
(evidence/'cli-undo-guard-proof.json').write_text(json.dumps(receipt,indent=2)+'\n')
print(json.dumps(receipt))
sys.exit(green.returncode)
