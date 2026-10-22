# Each mutant: name, file, old, new, test args, text the run must show.
TOOLS = "crates/hearth-control/src/tools.rs"
CHECK = "crates/hearth-control/src/read_only.rs"
ASK = "ask_mode_runs_a_command_that_only_reads_and_holds_one_that_writes"
SHELL = "shell_that_could_write_run_or_expand_waits"


def failed(test):
    return f"test {test} ... FAILED"


def unit(test):
    return ["--test", "read_only_commands", test]


MUTANTS = [
    ("ask-ignores-read-only", TOOLS,
     '        && !(spec.name == "bash"\n',
     '        && !(false && spec.name == "bash"\n',
     ["--test", "thread_tools", ASK], failed(ASK)),
    ("every-bash-read-only", TOOLS,
     '            && arguments["command"]\n'
     '                .as_str()\n'
     '                .is_some_and(crate::read_only::command))',
     '            && arguments["command"].as_str().is_some())',
     ["--test", "thread_tools", ASK], failed(ASK)),
    ("redirection-allowed", CHECK,
     "':' | ',' | '=' | '+' | '@' | '%')",
     "':' | ',' | '=' | '+' | '@' | '%' | '>' | '<')",
     unit(SHELL), failed(SHELL)),
    ("background-allowed", CHECK,
     "                    ('&', _) => return None,",
     "                    ('&', _) => {}",
     unit(SHELL), failed(SHELL)),
    ("variables-in-double-quotes", CHECK,
     "                        '$' | '`' | '\\\\' => return None,",
     "                        '`' | '\\\\' => return None,",
     unit(SHELL), failed(SHELL)),
    ("long-commands-inspected", CHECK,
     "    if command.chars().count() > MAX_CHARS {",
     "    if command.chars().count() > usize::MAX {",
     unit(SHELL), failed(SHELL)),
    ("git-read-only", CHECK,
     '"cat", "cd", "cut",',
     '"cat", "cd", "cut", "git",',
     unit("programs_not_known_to_only_read_wait"), failed("programs_not_known_to_only_read_wait")),
    ("find-exec-allowed", CHECK,
     '"-exec", "-execdir",',
     '"-execdir",',
     unit("find_waits_when_it_runs_or_writes"), failed("find_waits_when_it_runs_or_writes")),
    ("rg-pre-allowed", CHECK,
     '!prefixed(&["--pre", "--hostname-bin"])',
     '!prefixed(&["--hostname-bin"])',
     unit("rg_waits_when_it_runs_a_program"), failed("rg_waits_when_it_runs_a_program")),
    ("sed-any-script", CHECK,
     "                && args.get(1).is_some_and(|script| print_range(script))",
     "                && args.get(1).is_some()",
     unit("sed_reads_only_as_a_line_print"), failed("sed_reads_only_as_a_line_print")),
    ("uniq-output-allowed", CHECK,
     ".count() <= 1,",
     ".count() <= 2,",
     unit("uniq_waits_when_it_would_write_its_output_file"),
     failed("uniq_waits_when_it_would_write_its_output_file")),
]
