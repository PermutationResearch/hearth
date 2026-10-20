# Each mutant: name, file, old, new, cargo test args, text the run must show.
MUTANTS = [
    ("change-not-journaled", "crates/hearth-control/src/threads/calls.rs",
     '            payload["change"] = json!(change);',
     '            let _ = change;',
     ["--test", "edit_records"],
     "the journal must say what the edit did"),
    ("after-hash-is-the-before", "crates/hearth-control/src/tools.rs",
     "printf 'hearth-change %s %s\\\\n' \\\"$b\\\" \\\"$(h < {p})\\\"",
     "printf 'hearth-change %s %s\\\\n' \\\"$b\\\" \\\"$b\\\"",
     ["--test", "file_edits", "writes_and_edits_record_the_file_before_and_after"],
     "test writes_and_edits_record_the_file_before_and_after ... FAILED"),
    ("stale-check-dropped", "crates/hearth-control/src/tools.rs",
     '"if [ \\"$b\\" != {h} ]; then echo',
     '"if false && [ \\"$b\\" != {h} ]; then echo',
     ["--test", "file_edits", "concurrent_edits_never_silently_overwrite_each_other"],
     "test concurrent_edits_never_silently_overwrite_each_other ... FAILED"),
]
