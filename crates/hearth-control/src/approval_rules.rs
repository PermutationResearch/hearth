//! Team approval rules (docs/plans/approval-rules.md, phase 1): `deny`,
//! `ask` and `allow` rules a team's admins keep on top of a thread's mode. A
//! rule names a tool and, for `bash` only, an argv prefix: exact words, no
//! globs. [`tools::decide`](crate::tools::decide) applies them to each call;
//! this module holds what a rule is, how a command is matched, and how rules
//! are stored (migration 48).
//!
//! Commands are matched two ways, because allow and deny fail in opposite
//! directions:
//! - **Allow is strict** ([`plain_commands`]). Only plain words joined by
//!   `&&`, `||`, `;` and `|` parse, and every command of the chain must begin
//!   with an allow rule's words. A command that does not parse is never
//!   allowed by a rule.
//! - **Deny and ask are lenient** ([`command_positions`]). They look for the
//!   rule's words at every position a command could start at, through quotes,
//!   substitutions, `sh -c` scripts, wrappers and paths. Reading too much can
//!   only hold or refuse more.
//!
//! A deny rule is a guard against mistakes, not a security boundary: an agent
//! can still run what a rule names through a script it wrote, a variable,
//! another interpreter, an alias or a function. The boundaries stay where
//! T-D4 puts them: no credentials on machines, outside tools for anything
//! that leaves through Hearth, the host's egress filter, and the journal.

use serde::Deserialize;
use serde_json::{Value, json};
use tokio_postgres::error::SqlState;
use uuid::Uuid;

use crate::db::GenericClient;
use crate::{Error, Result};

/// Active rules one team may keep (migration 48's trigger holds it too).
pub const CAP: usize = 200;
/// Characters a rule's reason may hold.
pub const REASON_MAX: usize = 300;
/// Words a rule's command may hold.
pub const WORDS_MAX: usize = 16;
/// Characters one word of a rule's command may hold.
pub const WORD_MAX: usize = 100;
/// Longer commands are never allowed by a rule; Claude Code stops at the
/// same length. Deny and ask still read them.
const ALLOW_MAX_CHARS: usize = 10_000;
/// Substitutions and `sh -c` scripts nested deeper are not read.
const DEPTH: usize = 8;

/// What a rule does to a call it matches.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Decision {
    /// Refuse it in every mode; nobody can approve it.
    Deny,
    /// Hold it for a person in every mode, `auto` included.
    Ask,
    /// Run it without waiting (it only changes anything in `ask`).
    Allow,
}

impl Decision {
    pub fn name(self) -> &'static str {
        match self {
            Decision::Deny => "deny",
            Decision::Ask => "ask",
            Decision::Allow => "allow",
        }
    }

    pub fn parse(name: &str) -> Option<Decision> {
        match name {
            "deny" => Some(Decision::Deny),
            "ask" => Some(Decision::Ask),
            "allow" => Some(Decision::Allow),
            _ => None,
        }
    }
}

/// One active rule of a team.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Rule {
    pub id: i64,
    pub decision: Decision,
    pub tool: String,
    /// The argv prefix of a `bash` rule; `None` covers every call of the tool.
    pub command: Option<Vec<String>>,
    pub reason: String,
}

impl Rule {
    /// The rule as an event or a listing names it.
    pub fn to_json(&self) -> Value {
        json!({
            "id": self.id, "decision": self.decision.name(), "tool": self.tool,
            "command": self.command, "reason": self.reason,
        })
    }

    /// "ask before `git push`", "deny every `debug` call".
    pub fn summary(&self) -> String {
        let verb = match self.decision {
            Decision::Deny => "deny",
            Decision::Ask => "ask before",
            Decision::Allow => "allow",
        };
        match &self.command {
            Some(words) => format!("{verb} `{}`", words.join(" ")),
            None => format!("{verb} every `{}` call", self.tool),
        }
    }

    /// Does this deny or ask rule hold the call? A whole-tool rule holds every
    /// call of its tool; a command rule holds a `bash` call whose text could
    /// run a command that begins with the rule's words.
    fn holds(&self, tool: &str, arguments: &Value) -> bool {
        if self.tool != tool {
            return false;
        }
        match &self.command {
            None => true,
            Some(words) => arguments["command"].as_str().is_some_and(|text| {
                command_positions(text)
                    .iter()
                    .any(|argv| begins_with(argv, words))
            }),
        }
    }
}

/// The first rule (the oldest) of this decision that holds the call.
pub fn first<'r>(
    rules: &'r [Rule],
    decision: Decision,
    tool: &str,
    arguments: &Value,
) -> Option<&'r Rule> {
    rules
        .iter()
        .find(|r| r.decision == decision && r.holds(tool, arguments))
}

/// Do the team's allow rules let this call run without waiting? A whole-tool
/// rule allows every call of its tool. A `bash` call needs a command that
/// parses as plain words ([`plain_commands`]), each command of whose chain
/// begins with some allow rule's words.
pub fn allows(rules: &[Rule], tool: &str, arguments: &Value) -> bool {
    let mut prefixes = Vec::new();
    for rule in rules
        .iter()
        .filter(|r| r.decision == Decision::Allow && r.tool == tool)
    {
        match &rule.command {
            None => return true,
            Some(words) => prefixes.push(words),
        }
    }
    if prefixes.is_empty() {
        return false;
    }
    let Some(text) = arguments["command"].as_str() else {
        return false;
    };
    if text.chars().count() > ALLOW_MAX_CHARS {
        return false;
    }
    plain_commands(text).is_some_and(|chain| {
        chain
            .iter()
            .all(|argv| prefixes.iter().any(|words| begins_with(argv, words)))
    })
}

/// `argv` begins with exactly these words: `git push` matches
/// `git push origin`, not `git pushx` or `echo git push`.
fn begins_with(argv: &[String], words: &[String]) -> bool {
    argv.len() >= words.len() && argv.iter().zip(words).all(|(a, w)| a == w)
}

// ---- strict: allow -----------------------------------------------------------

/// The commands of a plain chain, each as its words; `None` for anything
/// else: redirections, substitutions, expansions, globs, assignments,
/// grouping, control flow, backgrounding, or an empty command. This follows
/// Codex's word-only check (openai/codex,
/// `codex-rs/shell-command/src/bash.rs`, Apache-2.0), as the retired
/// read-only list did; it proves only the shape of the text, which is all an
/// allow rule needs from it.
pub fn plain_commands(text: &str) -> Option<Vec<Vec<String>>> {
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
pub fn plain(c: char) -> bool {
    c.is_alphanumeric() || matches!(c, '-' | '_' | '.' | '/' | ':' | ',' | '=' | '+' | '@' | '%')
}

// ---- lenient: deny and ask ---------------------------------------------------

/// Programs that run the command after their own options and arguments: the
/// plan's six, and the three more Claude Code looks through.
const WRAPPERS: &[&str] = &[
    "timeout", "nice", "nohup", "time", "command", "env", "stdbuf", "xargs", "noglob",
];

/// Shells whose `-c` script is read as commands too.
const SHELLS: &[&str] = &["sh", "bash", "zsh", "dash", "ksh", "mksh", "ash"];

/// Words that come before a command in shell grammar.
const RESERVED: &[&str] = &[
    "!", "{", "}", "if", "then", "else", "elif", "do", "while", "until",
];

/// Every command the text could run, each as its words from a position a
/// command could start at:
/// - after `;`, `&&`, `||`, `|`, `&` and line breaks;
/// - inside `( … )`, `$( … )` and backticks;
/// - inside the script of `sh -c '…'` and its kin ([`SHELLS`]);
/// - after the wrappers in [`WRAPPERS`] with their options, and after
///   `NAME=value` assignments.
///
/// Quotes are removed, so `g"i"t push` is `git push`, and the first word is
/// its last path part, so `/usr/bin/git push` is `git push`. Never used to
/// allow anything.
pub fn command_positions(text: &str) -> Vec<Vec<String>> {
    let mut out = Vec::new();
    for argv in simple_commands(text, 0) {
        positions(&argv, 0, &mut out);
    }
    out
}

/// The positions a command could start at in one simple command.
fn positions(argv: &[String], depth: usize, out: &mut Vec<Vec<String>>) {
    let mut i = 0;
    loop {
        while i < argv.len() && (assignment(&argv[i]) || RESERVED.contains(&argv[i].as_str())) {
            i += 1;
        }
        if i >= argv.len() {
            return;
        }
        let mut words = argv[i..].to_vec();
        words[0] = last_part(&words[0]).to_owned();
        let name = words[0].clone();
        if SHELLS.contains(&name.as_str()) && depth < DEPTH {
            for script in shell_scripts(&words[1..]) {
                for inner in simple_commands(script, depth + 1) {
                    positions(&inner, depth + 1, out);
                }
            }
        }
        out.push(words);
        if !WRAPPERS.contains(&name.as_str()) {
            return;
        }
        // The wrapper's options, their values, and a duration or a priority.
        i += 1;
        while i < argv.len()
            && (argv[i].starts_with('-') || assignment(&argv[i]) || number_like(&argv[i]))
        {
            if takes_value(&name, &argv[i]) {
                i += 1;
            }
            i += 1;
        }
    }
}

/// The scripts a shell is given: with a `-c` among its options, every
/// argument that is not an option. Reading the script's own arguments too
/// can only find more.
fn shell_scripts(args: &[String]) -> Vec<&str> {
    let has_c = args
        .iter()
        .any(|a| a.starts_with('-') && !a.starts_with("--") && a.contains('c'));
    if !has_c {
        return Vec::new();
    }
    args.iter()
        .filter(|a| !a.starts_with('-') && !a.starts_with('+'))
        .map(String::as_str)
        .collect()
}

/// A wrapper option whose value is the next word.
fn takes_value(wrapper: &str, option: &str) -> bool {
    let options: &[&str] = match wrapper {
        "timeout" => &["-s", "-k", "--signal", "--kill-after"],
        "nice" => &["-n", "--adjustment"],
        "env" => &["-u", "--unset", "-C", "--chdir"],
        "stdbuf" => &["-i", "-o", "-e", "--input", "--output", "--error"],
        "xargs" => &[
            "-I",
            "-L",
            "-n",
            "-P",
            "-d",
            "-E",
            "-s",
            "-a",
            "--max-args",
            "--max-lines",
            "--max-procs",
            "--delimiter",
            "--arg-file",
            "--max-chars",
        ],
        "time" => &["-f", "-o", "--format", "--output"],
        _ => &[],
    };
    options.contains(&option)
}

/// `NAME=value`.
fn assignment(word: &str) -> bool {
    match word.split_once('=') {
        Some((name, _)) => {
            name.chars()
                .next()
                .is_some_and(|c| c.is_ascii_alphabetic() || c == '_')
                && name.chars().all(|c| c.is_ascii_alphanumeric() || c == '_')
        }
        None => false,
    }
}

/// A duration or a number: `5`, `1.5`, `10s`.
fn number_like(word: &str) -> bool {
    let digits = word.trim_end_matches(['s', 'm', 'h', 'd']);
    !digits.is_empty()
        && digits.chars().all(|c| c.is_ascii_digit() || c == '.')
        && digits.chars().any(|c| c.is_ascii_digit())
}

fn last_part(word: &str) -> &str {
    word.rsplit('/').next().unwrap_or(word)
}

/// The text's simple commands as their words, with those of every
/// substitution in it, quotes removed. A redirection's target stays a word,
/// and a comment is skipped.
fn simple_commands(text: &str, depth: usize) -> Vec<Vec<String>> {
    let chars: Vec<char> = text.chars().collect();
    let mut s = Lexed::default();
    let mut i = 0;
    while i < chars.len() {
        match chars[i] {
            ' ' | '\t' | '<' | '>' => s.end_word(),
            '\n' | ';' | '&' | '|' | '(' | ')' => s.end_command(),
            '#' if s.word.is_none() => {
                while i < chars.len() && chars[i] != '\n' {
                    i += 1;
                }
                continue;
            }
            '\\' => {
                if let Some(&next) = chars.get(i + 1) {
                    if next != '\n' {
                        s.push(next);
                    }
                    i += 1;
                }
            }
            '\'' => {
                s.touch();
                i += 1;
                while i < chars.len() && chars[i] != '\'' {
                    s.push(chars[i]);
                    i += 1;
                }
            }
            '"' => {
                s.touch();
                i += 1;
                while i < chars.len() && chars[i] != '"' {
                    match chars[i] {
                        '\\' if i + 1 < chars.len() => {
                            s.push(chars[i + 1]);
                            i += 2;
                        }
                        '$' if chars.get(i + 1) == Some(&'(') => {
                            i = s.substitution(&chars, i + 2, ')', depth);
                        }
                        '`' => i = s.substitution(&chars, i + 1, '`', depth),
                        c => {
                            s.push(c);
                            i += 1;
                        }
                    }
                }
            }
            '$' if chars.get(i + 1) == Some(&'(') => {
                i = s.substitution(&chars, i + 2, ')', depth);
                continue;
            }
            '`' => {
                i = s.substitution(&chars, i + 1, '`', depth);
                continue;
            }
            c => s.push(c),
        }
        i += 1;
    }
    s.end_command();
    s.commands
}

#[derive(Default)]
struct Lexed {
    commands: Vec<Vec<String>>,
    argv: Vec<String>,
    word: Option<String>,
}

impl Lexed {
    fn push(&mut self, c: char) {
        self.word.get_or_insert_with(String::new).push(c);
    }

    /// A quoted word exists even when it is empty (`""`).
    fn touch(&mut self) {
        self.word.get_or_insert_with(String::new);
    }

    fn end_word(&mut self) {
        if let Some(word) = self.word.take() {
            self.argv.push(word);
        }
    }

    fn end_command(&mut self) {
        self.end_word();
        if !self.argv.is_empty() {
            self.commands.push(std::mem::take(&mut self.argv));
        }
    }

    /// Read the substitution whose body starts at `start` and ends at its
    /// `close` (`)` counting nested parentheses, or the next backtick) as
    /// commands of its own. Its output is unknown, so the word it is part of
    /// keeps only its other characters. Returns the index after the close.
    fn substitution(&mut self, chars: &[char], start: usize, close: char, depth: usize) -> usize {
        let end = if close == ')' {
            closing_paren(chars, start)
        } else {
            closing_backtick(chars, start)
        };
        if depth < DEPTH {
            let body: String = chars[start.min(end)..end].iter().collect();
            self.commands.extend(simple_commands(&body, depth + 1));
        }
        end + 1
    }
}

/// The index of the `)` that closes a parenthesis opened before `start`, or
/// the end of the text. Quoted parentheses do not count.
fn closing_paren(chars: &[char], start: usize) -> usize {
    let mut depth = 0usize;
    let mut i = start;
    while i < chars.len() {
        match chars[i] {
            '\\' => i += 1,
            '\'' | '"' => {
                let quote = chars[i];
                i += 1;
                while i < chars.len() && chars[i] != quote {
                    if quote == '"' && chars[i] == '\\' {
                        i += 1;
                    }
                    i += 1;
                }
            }
            '(' => depth += 1,
            ')' if depth == 0 => return i,
            ')' => depth -= 1,
            _ => {}
        }
        i += 1;
    }
    chars.len()
}

/// The index of the next unescaped backtick from `start`, or the end.
fn closing_backtick(chars: &[char], start: usize) -> usize {
    let mut i = start;
    while i < chars.len() {
        match chars[i] {
            '\\' => i += 1,
            '`' => return i,
            _ => {}
        }
        i += 1;
    }
    chars.len()
}

// ---- adding them -------------------------------------------------------------

/// A rule as an admin asks for it (`POST …/approval-rules`).
#[derive(Clone, Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct NewRule {
    pub decision: String,
    pub tool: String,
    #[serde(default)]
    pub command: Option<Vec<String>>,
    pub reason: String,
}

/// A rule as it will be stored, once checked against the tools this control
/// plane offers (`tools`). Its id is 0 until it is added.
pub fn check(new: &NewRule, tools: &[&str]) -> Result<Rule> {
    let decision = Decision::parse(&new.decision)
        .ok_or_else(|| Error::Invalid("a rule's decision is deny, ask or allow".into()))?;
    if !tools.contains(&new.tool.as_str()) {
        return Err(Error::Invalid(format!(
            "there is no tool called {:?}",
            new.tool
        )));
    }
    let command = match &new.command {
        None => None,
        Some(_) if new.tool != "bash" => {
            return Err(Error::Invalid(format!(
                "only bash rules name a command; a {} rule covers every call of the tool",
                new.tool
            )));
        }
        Some(words) => {
            if words.is_empty() || words.len() > WORDS_MAX {
                return Err(Error::Invalid(format!(
                    "a rule's command has 1 to {WORDS_MAX} words"
                )));
            }
            for word in words {
                let n = word.chars().count();
                if n == 0 || n > WORD_MAX || word.chars().any(char::is_control) {
                    return Err(Error::Invalid(format!(
                        "each word of a rule's command has 1 to {WORD_MAX} characters and no control characters"
                    )));
                }
            }
            Some(words.clone())
        }
    };
    let reason = new.reason.trim();
    if reason.is_empty() || reason.chars().count() > REASON_MAX {
        return Err(Error::Invalid(format!(
            "a rule's reason has 1 to {REASON_MAX} characters"
        )));
    }
    if reason.chars().any(char::is_control) {
        return Err(Error::Invalid(
            "a rule's reason is one line, with no control characters".into(),
        ));
    }
    Ok(Rule {
        id: 0,
        decision,
        tool: new.tool.clone(),
        command,
        reason: reason.to_owned(),
    })
}

// ---- storage -----------------------------------------------------------------

fn rule_of(row: &tokio_postgres::Row) -> Result<Rule> {
    let decision: String = row.get("decision");
    let command: Option<Value> = row.get("command");
    let command = match command {
        None => None,
        Some(words) => Some(
            serde_json::from_value::<Vec<String>>(words)
                .map_err(|e| Error::Internal(format!("a stored rule's command: {e}")))?,
        ),
    };
    Ok(Rule {
        id: row.get("id"),
        decision: Decision::parse(&decision)
            .ok_or_else(|| Error::Internal(format!("a stored rule's decision: {decision}")))?,
        tool: row.get("tool"),
        command,
        reason: row.get("reason"),
    })
}

/// The team's active rules, oldest first. Read at every call, as the
/// thread's mode is, so a rule added or removed applies from the next call.
pub async fn active(client: &impl GenericClient, team: Uuid) -> Result<Vec<Rule>> {
    client
        .query(
            "SELECT id, decision, tool, command, reason FROM approval_rules
              WHERE team_id = $1 AND removed_at IS NULL ORDER BY id",
            &[&team],
        )
        .await?
        .iter()
        .map(rule_of)
        .collect()
}

/// The team's rules as listed: each with who added it and when, and how
/// many of the cap they use.
pub async fn listing(client: &impl GenericClient, team: Uuid) -> Result<Value> {
    let rows = client
        .query(
            "SELECT r.id, r.decision, r.tool, r.command, r.reason,
                    extract(epoch FROM r.created_at)::bigint AS created_at_unix,
                    coalesce(u.display_name, u.email) AS created_by
               FROM approval_rules r LEFT JOIN users u ON u.id = r.created_by
              WHERE r.team_id = $1 AND r.removed_at IS NULL
              ORDER BY r.id",
            &[&team],
        )
        .await?;
    let mut rules = Vec::with_capacity(rows.len());
    for row in &rows {
        let rule = rule_of(row)?;
        let mut view = rule.to_json();
        view["summary"] = json!(rule.summary());
        view["created_at_unix"] = json!(row.get::<_, i64>("created_at_unix"));
        view["created_by"] = json!(row.get::<_, Option<String>>("created_by"));
        rules.push(view);
    }
    Ok(json!({"cap": CAP, "used": rules.len(), "rules": rules}))
}

/// Add a checked rule ([`check`]); the database refuses one past the
/// team's [`CAP`] (migration 48's trigger). Returns its id.
pub async fn add(
    client: &impl GenericClient,
    team: Uuid,
    rule: &Rule,
    by: Option<Uuid>,
) -> Result<i64> {
    let command = rule.command.as_ref().map(|words| json!(words));
    let row = client
        .query_one(
            "INSERT INTO approval_rules (team_id, decision, tool, command, reason, created_by)
             VALUES ($1, $2, $3, $4, $5, $6) RETURNING id",
            &[
                &team,
                &rule.decision.name(),
                &rule.tool,
                &command,
                &rule.reason,
                &by,
            ],
        )
        .await
        .map_err(|e| match e.code() {
            Some(code) if *code == SqlState::CHECK_VIOLATION => Error::Conflict(
                e.as_db_error()
                    .map_or_else(|| e.to_string(), |d| d.message().to_owned()),
            ),
            _ => Error::from(e),
        })?;
    Ok(row.get(0))
}

/// Remove an active rule of this team, or say there is none. Returns the
/// rule as it was.
pub async fn remove(
    client: &impl GenericClient,
    team: Uuid,
    id: i64,
    by: Option<Uuid>,
) -> Result<Rule> {
    let row = client
        .query_opt(
            "UPDATE approval_rules SET removed_at = clock_timestamp(), removed_by = $3
              WHERE id = $1 AND team_id = $2 AND removed_at IS NULL
             RETURNING id, decision, tool, command, reason",
            &[&id, &team, &by],
        )
        .await?
        .ok_or_else(|| Error::NotFound(format!("no approval rule {id}")))?;
    rule_of(&row)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn words(text: &str) -> Vec<String> {
        text.split(' ').map(str::to_owned).collect()
    }

    #[test]
    fn number_like_takes_durations_not_names() {
        for yes in ["5", "1.5", "10s", "2m"] {
            assert!(number_like(yes), "{yes}");
        }
        for no in ["s", "git", "", ".", "5x"] {
            assert!(!number_like(no), "{no}");
        }
    }

    #[test]
    fn an_unclosed_substitution_reads_to_the_end() {
        let found = command_positions("echo $(git push");
        assert!(found.contains(&words("git push")), "{found:?}");
    }
}
