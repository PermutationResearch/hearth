//! Which `bash` commands only read, so `ask` mode runs them without waiting
//! for a person, as the labs do for read-only commands.
//!
//! - **The parser** follows Codex's last word-only check (openai/codex,
//!   `codex-rs/shell-command/src/bash.rs`, Apache-2.0). It accepts plain
//!   words joined by `&&`, `||`, `;` and `|`, and nothing else.
//! - **The programs and their conditions** follow Codex's known-safe list
//!   (`command_safety/is_safe_command.rs` at `3b45c290`, deleted 2026-08-19),
//!   plus `diff`, `du`, `sort` and `file` from Claude Code's documented
//!   read-only set.
//! - **Two differences from those lists.** `git` is never read-only, because
//!   repository configuration can make even `git status` run a program; Codex
//!   dropped it for that reason. And `uniq` reads only with at most one file,
//!   because `uniq IN OUT` writes `OUT`.
//!
//! Anything this cannot prove is treated as a change, so it waits.

/// Longer commands are not inspected; Claude Code stops at the same length.
const MAX_CHARS: usize = 10_000;

/// Programs that only read, whatever their arguments.
const ANY_ARGUMENTS: &[&str] = &[
    "cat", "cd", "cut", "diff", "du", "echo", "expr", "false", "grep", "head", "id", "ls", "nl",
    "numfmt", "paste", "pwd", "rev", "seq", "stat", "tac", "tail", "tr", "true", "uname", "wc",
    "which", "whoami",
];

/// Does `command`, as `sh` would run it, only read?
pub fn command(command: &str) -> bool {
    if command.chars().count() > MAX_CHARS {
        return false;
    }
    match commands(command) {
        Some(commands) => commands.iter().all(|argv| program(argv)),
        None => false,
    }
}

/// The commands of a plain chain, each as its words; `None` for anything
/// else: redirections, substitutions, expansions, globs, assignments,
/// grouping, control flow, backgrounding, or an empty command.
pub(crate) fn commands(text: &str) -> Option<Vec<Vec<String>>> {
    let mut commands = vec![Vec::new()];
    let mut word: Option<String> = None;
    let mut chars = text.chars().peekable();
    let end_word = |word: &mut Option<String>, commands: &mut Vec<Vec<String>>| {
        if let Some(w) = word.take() {
            commands.last_mut().expect("one command").push(w);
        }
    };
    while let Some(c) = chars.next() {
        match c {
            ' ' | '\t' => end_word(&mut word, &mut commands),
            '\'' => {
                let w = word.get_or_insert_with(String::new);
                loop {
                    match chars.next()? {
                        '\'' => break,
                        c => w.push(c),
                    }
                }
            }
            '"' => {
                let w = word.get_or_insert_with(String::new);
                loop {
                    match chars.next()? {
                        '"' => break,
                        '$' | '`' | '\\' => return None,
                        c => w.push(c),
                    }
                }
            }
            '&' | '|' | ';' => {
                end_word(&mut word, &mut commands);
                match (c, chars.peek()) {
                    ('&', Some('&')) | ('|', Some('|')) => {
                        chars.next();
                    }
                    // A lone `&` runs the command in the background.
                    ('&', _) => return None,
                    _ => {}
                }
                if commands.last().expect("one command").is_empty() {
                    return None;
                }
                commands.push(Vec::new());
            }
            c if plain(c) => word.get_or_insert_with(String::new).push(c),
            _ => return None,
        }
    }
    end_word(&mut word, &mut commands);
    if commands.iter().any(Vec::is_empty) {
        return None;
    }
    // A word in command position with `=` is an assignment, and one starting
    // with `=` is zsh's equals expansion.
    if commands
        .iter()
        .any(|argv| argv[0].contains('=') || argv[0].is_empty())
        || commands.iter().flatten().any(|w| w.starts_with('='))
    {
        return None;
    }
    Some(commands)
}

/// A character `sh` takes literally outside quotes. Everything else
/// (`$`, `` ` ``, `<`, `>`, `(`, `)`, `{`, `}`, `*`, `?`, `[`, `]`, `\`,
/// `~`, `^`, `#`, `!`, newlines) may expand, redirect or group.
fn plain(c: char) -> bool {
    c.is_alphanumeric() || matches!(c, '-' | '_' | '.' | '/' | ':' | ',' | '=' | '+' | '@' | '%')
}

/// Does this one command only read?
pub(crate) fn program(argv: &[String]) -> bool {
    let name = argv[0].as_str();
    let args = &argv[1..];
    let any = |bad: &[&str]| args.iter().any(|a| bad.contains(&a.as_str()));
    // A refused option, however it is spelled. getopt_long accepts any
    // unambiguous prefix of a long option (`sort --out=F` is `--output=F`,
    // `--compress=sh` is `--compress-program=sh`), so a long option is
    // refused when the argument, up to `=`, is a prefix of it, as well as
    // when it starts with it. Short options keep their plain prefix match
    // (`-o`, `-oout`).
    let prefixed = |prefixes: &[&str]| {
        args.iter().any(|a| {
            let option = a.split('=').next().unwrap_or(a);
            prefixes.iter().any(|p| {
                a.starts_with(p)
                    || (p.starts_with("--")
                        && option.starts_with("--")
                        && option.len() > 2
                        && p.starts_with(option))
            })
        })
    };
    // A refused short flag, alone or grouped with others: getopt reads
    // `-Do out` as `-D -o out`. A flag letter inside another flag's attached
    // value (`rg -g*.gz`) is refused too, which only makes the call wait.
    let grouped = |flag: char| {
        args.iter()
            .any(|a| a.starts_with('-') && !a.starts_with("--") && a[1..].contains(flag))
    };
    match name {
        n if ANY_ARGUMENTS.contains(&n) => true,
        // `-exec` and its kin run programs; `-delete` and `-fprint` write.
        "find" => !any(&[
            "-exec", "-execdir", "-ok", "-okdir", "-delete", "-fls", "-fprint", "-fprint0",
            "-fprintf",
        ]),
        // `--pre` and `--hostname-bin` run programs; `-z` runs decompressors.
        "rg" => !grouped('z') && !any(&["--search-zip"]) && !prefixed(&["--pre", "--hostname-bin"]),
        // `-o`, alone or among short flags, and `--output` write.
        "base64" => !grouped('o') && !prefixed(&["--output"]),
        // Only `sed -n <line>p` or `sed -n <from>,<to>p`, with at most one file.
        "sed" => {
            args.len() <= 3
                && args.first().is_some_and(|a| a == "-n")
                && args.get(1).is_some_and(|script| print_range(script))
        }
        // `-o`, alone or among short flags, writes; `--compress-program`
        // runs a program.
        "sort" => !prefixed(&["--output", "--compress-program"]) && !grouped('o'),
        // `-C` writes a compiled magic file; `-m` and `-f` read files they name.
        "file" => !args.iter().any(|a| {
            let option = a.split('=').next().unwrap_or(a);
            let unsafe_long = ["--compile", "--magic-file", "--files-from"]
                .iter()
                .any(|bad| option != "--" && (bad.starts_with(option) || option.starts_with(bad)));
            unsafe_long
                || (a.starts_with('-')
                    && !a.starts_with("--")
                    && a[1..].chars().any(|flag| matches!(flag, 'C' | 'm' | 'f')))
        }),
        // `uniq IN OUT` writes OUT.
        "uniq" => args.iter().filter(|a| !a.starts_with('-')).count() <= 1,
        _ => false,
    }
}

/// `N` or `N,M` followed by `p`.
fn print_range(script: &str) -> bool {
    let Some(range) = script.strip_suffix('p') else {
        return false;
    };
    let number = |s: &str| !s.is_empty() && s.chars().all(|c| c.is_ascii_digit());
    match range.split_once(',') {
        Some((from, to)) => number(from) && number(to),
        None => number(range),
    }
}
