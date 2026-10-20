# Each mutant: name, file, old, new, cargo test args, text the run must show.
MUTANTS = [
    ("check-skipped", "crates/hearth-control/src/threads/calls.rs",
     "        if wrote.is_empty() {\n            return Ok(None);\n        }",
     "        if true || wrote.is_empty() {\n            return Ok(None);\n        }",
     ["--test", "edit_records", "a_check_never_runs_on_a_drifted_tree"],
     "the check must not run on a drifted tree"),
    ("drift-seen-as-match", "crates/hearth-control/src/threads/calls.rs",
     "            if &actual == expected {",
     "            if true || &actual == expected {",
     ["--test", "edit_records", "a_check_never_runs_on_a_drifted_tree"],
     "the check must not run on a drifted tree"),
    ("tree-not-journaled", "crates/hearth-control/src/threads/calls.rs",
     '                "verify.tree",',
     '                "verify.tree.unrecorded",',
     ["--test", "edit_records", "a_check_runs_on_the_tree_the_turn_wrote_and_says_so"],
     "the tree is journaled"),
]
