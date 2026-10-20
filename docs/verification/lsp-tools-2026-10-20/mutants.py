# Each mutant: name, file, old, new, cargo test args, text the run must show.
MUTANTS = [
    ("no-rollback", "crates/hearth-control/src/tools/lsp.rs",
     "    for (file, old, change) in done.into_iter().rev() {",
     "    for (file, old, change) in done.into_iter().rev().take(0) {",
     ["--test", "lsp_tools", "a_rename_that_fails_partway_restores_every_file"],
     "a failed rename must leave every file as it was"),
    ("no-precheck", "crates/hearth-control/src/tools/lsp.rs",
     "        if sha256_hex(&old) != file.sha256 {",
     "        if false && sha256_hex(&old) != file.sha256 {",
     ["--test", "lsp_tools", "a_rename_over_a_file_changed_meanwhile_changes_nothing"],
     "test a_rename_over_a_file_changed_meanwhile_changes_nothing ... FAILED"),
    ("positions-as-bytes", "crates/hearth-control/src/tools/lsp_helper.py",
     '    return len(text.encode("utf-16-le")) // 2',
     '    return len(text.encode("utf-8"))',
     ["--test", "lsp_tools", "find_reports_definitions_and_references_in_characters"],
     "test find_reports_definitions_and_references_in_characters ... FAILED"),
]
