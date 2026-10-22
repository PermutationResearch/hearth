//! The rule database (historical redaction, slice 2): gitleaks' default
//! ruleset, vendored at a pinned release with a manifest, and Hearth's own
//! rules in the same format (`redaction-rules/`). Both are read at
//! `migrate` into one immutable rule set, named by a revision derived from
//! the files and this generator, so the same files always give the same
//! rules. Profiles (`profiles`) name which rules a run applies.
//!
//! Matching follows gitleaks: a rule's keywords choose the texts it looks at,
//! its regex finds a match, the secret is its `secretGroup` (or its first
//! non-empty group, or the whole match), a secret at or below the rule's
//! entropy is not one, and an allowlist (the global one or the rule's own)
//! can clear it. Stored text has no file path, so rules or allowlist checks
//! about paths cannot apply: such rules are recorded as unsupported, and such
//! checks never clear a finding.

use std::collections::{BTreeMap, HashMap};

use regex::{Regex, RegexBuilder};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};

use crate::{Error, Result};

const GITLEAKS: &str = include_str!("../../redaction-rules/vendor/gitleaks/gitleaks.toml");
const GITLEAKS_MANIFEST: &str = include_str!("../../redaction-rules/vendor/gitleaks/MANIFEST.toml");
const HEARTH: &str = include_str!("../../redaction-rules/hearth.toml");
const DEFAULT_PROFILE: &str = include_str!("../../redaction-rules/default-profile.toml");

/// Bumped whenever how rules are read or compiled changes, so the same files
/// then give a new revision.
pub const GENERATOR: u32 = 1;
/// Compiled size a rule's regex may take.
const REGEX_SIZE_LIMIT: usize = 32 << 20;

/// Where a rule comes from.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Source {
    Gitleaks,
    Hearth,
}

impl Source {
    pub fn as_str(self) -> &'static str {
        match self {
            Source::Gitleaks => "gitleaks",
            Source::Hearth => "hearth",
        }
    }
}

/// What an allowlist's regexes are matched against.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Target {
    Secret,
    Match,
    Line,
}

/// One allowlist: it clears a finding when any of its checks passes (`and`
/// false) or all of them do (`and` true).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Allowlist {
    pub and: bool,
    pub regexes: Vec<String>,
    pub target: Target,
    pub stopwords: Vec<String>,
    /// It also checks file paths or commits, which stored text has not: that
    /// check never passes.
    pub file_scoped: bool,
}

/// One rule as stored (`redaction_rules.spec`).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Rule {
    pub id: String,
    pub source: Source,
    pub description: String,
    pub regex: Option<String>,
    pub secret_group: usize,
    pub entropy: Option<f64>,
    pub keywords: Vec<String>,
    pub allowlists: Vec<Allowlist>,
    pub path: Option<String>,
    /// Why it cannot apply to stored text; `None` when it can.
    pub unsupported: Option<String>,
}

/// A rule set: every rule of both files, and the global allowlist.
#[derive(Clone, Debug)]
pub struct RuleSet {
    pub revision: String,
    pub sources: Value,
    pub global: Vec<Allowlist>,
    pub rules: Vec<Rule>,
}

#[derive(Deserialize)]
struct RawFile {
    allowlist: Option<RawAllowlist>,
    #[serde(default)]
    allowlists: Vec<RawAllowlist>,
    #[serde(default)]
    rules: Vec<RawRule>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct RawRule {
    id: String,
    #[serde(default)]
    description: String,
    regex: Option<String>,
    #[serde(default)]
    secret_group: usize,
    entropy: Option<f64>,
    #[serde(default)]
    keywords: Vec<String>,
    path: Option<String>,
    allowlist: Option<RawAllowlist>,
    #[serde(default)]
    allowlists: Vec<RawAllowlist>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct RawAllowlist {
    condition: Option<String>,
    #[serde(default)]
    regexes: Vec<String>,
    regex_target: Option<String>,
    #[serde(default)]
    stopwords: Vec<String>,
    #[serde(default)]
    paths: Vec<String>,
    #[serde(default)]
    commits: Vec<String>,
}

#[derive(Deserialize)]
struct Manifest {
    release: String,
    commit: String,
    files: BTreeMap<String, ManifestFile>,
}

#[derive(Deserialize)]
struct ManifestFile {
    bytes: usize,
    sha256: String,
}

#[derive(Deserialize)]
struct DefaultProfile {
    name: String,
    rules: Vec<String>,
}

fn sha256_hex(bytes: &[u8]) -> String {
    format!("{:x}", Sha256::digest(bytes))
}

fn allowlist(raw: RawAllowlist) -> Result<Allowlist> {
    let target = match raw.regex_target.as_deref() {
        None | Some("secret") => Target::Secret,
        Some("match") => Target::Match,
        Some("line") => Target::Line,
        Some(other) => return Err(Error::Invalid(format!("allowlist regexTarget {other:?}"))),
    };
    let and = match raw.condition.as_deref() {
        None | Some("OR") => false,
        Some("AND") => true,
        Some(other) => return Err(Error::Invalid(format!("allowlist condition {other:?}"))),
    };
    Ok(Allowlist {
        and,
        regexes: raw.regexes,
        target,
        stopwords: raw.stopwords,
        file_scoped: !raw.paths.is_empty() || !raw.commits.is_empty(),
    })
}

/// The length of the counted repetition (`{n}`, `{n,}`, `{n,m}`) that starts
/// `rest`, if one does.
fn repetition(rest: &[char]) -> Option<usize> {
    let mut i = 1;
    let digits = |i: &mut usize| {
        let start = *i;
        while rest.get(*i).is_some_and(char::is_ascii_digit) {
            *i += 1;
        }
        *i > start
    };
    if !digits(&mut i) {
        return None;
    }
    if rest.get(i) == Some(&',') {
        i += 1;
        digits(&mut i);
    }
    (rest.get(i) == Some(&'}')).then_some(i + 1)
}

/// A gitleaks pattern (Go's RE2 syntax) rewritten for Rust's `regex` with the
/// same meaning:
/// - RE2's `\w`, `\d`, `\s` and `\b` are ASCII only; Rust's are Unicode;
/// - a `{` or `}` that is not a counted repetition is a literal in RE2 and an
///   error in Rust;
/// - inside a class, RE2 reads `[`, `&&` and `~~` literally, while Rust nests
///   classes and has set operations.
pub fn from_go(pattern: &str) -> String {
    let chars: Vec<char> = pattern.chars().collect();
    let mut out = String::with_capacity(pattern.len() + 16);
    let mut class = false;
    let mut i = 0;
    while i < chars.len() {
        let c = chars[i];
        if c == '\\' && i + 1 < chars.len() {
            let escaped = chars[i + 1];
            let (outside, inside) = match escaped {
                'w' => ("[0-9A-Za-z_]", "0-9A-Za-z_"),
                'W' => ("[^0-9A-Za-z_]", "[:^word:]"),
                'd' => ("[0-9]", "0-9"),
                'D' => ("[^0-9]", "[:^digit:]"),
                's' => (r"[\t\n\f\r ]", r"\t\n\f\r "),
                'S' => (r"[^\t\n\f\r ]", r"[^\t\n\f\r ]"),
                'b' if !class => (r"(?-u:\b)", ""),
                'B' if !class => (r"(?-u:\B)", ""),
                // A braced argument (`\p{L}`, `\x{41}`) is copied whole.
                'p' | 'P' | 'x' if chars.get(i + 2) == Some(&'{') => {
                    let end = (i + 3..chars.len())
                        .find(|&j| chars[j] == '}')
                        .map_or(chars.len(), |j| j + 1);
                    out.extend(&chars[i..end]);
                    i = end;
                    continue;
                }
                _ => {
                    out.push(c);
                    out.push(escaped);
                    i += 2;
                    continue;
                }
            };
            out.push_str(if class { inside } else { outside });
            i += 2;
            continue;
        }
        if class {
            match c {
                // A POSIX class, `[:alpha:]`, is the same in both.
                '[' if chars.get(i + 1) == Some(&':') => {
                    let close = (i + 2..chars.len().saturating_sub(1))
                        .find(|&j| chars[j] == ':' && chars[j + 1] == ']');
                    let end = close.map_or(i + 1, |j| j + 2);
                    out.extend(&chars[i..end]);
                    i = end;
                    continue;
                }
                '[' | '&' | '~' => {
                    out.push('\\');
                    out.push(c);
                }
                ']' => {
                    class = false;
                    out.push(c);
                }
                _ => out.push(c),
            }
            i += 1;
            continue;
        }
        match c {
            '[' => {
                class = true;
                out.push('[');
                i += 1;
                if chars.get(i) == Some(&'^') {
                    out.push('^');
                    i += 1;
                }
                // A `]` right after the opening bracket is a member.
                if chars.get(i) == Some(&']') {
                    out.push_str(r"\]");
                    i += 1;
                }
                continue;
            }
            '{' => match repetition(&chars[i..]) {
                Some(len) => {
                    out.extend(&chars[i..i + len]);
                    i += len;
                    continue;
                }
                None => out.push_str(r"\{"),
            },
            '}' => out.push_str(r"\}"),
            _ => out.push(c),
        }
        i += 1;
    }
    out
}

fn compile(pattern: &str) -> std::result::Result<Regex, String> {
    RegexBuilder::new(&from_go(pattern))
        .size_limit(REGEX_SIZE_LIMIT)
        .build()
        .map_err(|e| {
            e.to_string()
                .lines()
                .last()
                .unwrap_or_default()
                .trim()
                .to_owned()
        })
}

/// Why `rule` cannot apply to stored text, if it cannot.
fn unsupported(rule: &Rule) -> Option<String> {
    let Some(pattern) = &rule.regex else {
        return Some("it matches file paths only".into());
    };
    if let Some(path) = &rule.path {
        return Some(format!(
            "it applies only to files whose path matches {path}"
        ));
    }
    let regex = match compile(pattern) {
        Ok(regex) => regex,
        Err(e) => return Some(format!("its regex does not compile here: {e}")),
    };
    if rule.secret_group >= regex.captures_len() {
        return Some(format!("its regex has no group {}", rule.secret_group));
    }
    for list in &rule.allowlists {
        for pattern in &list.regexes {
            if let Err(e) = compile(pattern) {
                return Some(format!("an allowlist regex does not compile here: {e}"));
            }
        }
    }
    None
}

fn rules(raw: Vec<RawRule>, source: Source) -> Result<Vec<Rule>> {
    let mut out = Vec::new();
    for raw in raw {
        let mut allowlists = Vec::new();
        for list in raw.allowlist.into_iter().chain(raw.allowlists) {
            allowlists.push(allowlist(list)?);
        }
        let mut rule = Rule {
            id: raw.id,
            source,
            description: raw.description,
            regex: raw.regex,
            secret_group: raw.secret_group,
            entropy: raw.entropy.filter(|e| *e > 0.0),
            keywords: raw.keywords.iter().map(|k| k.to_lowercase()).collect(),
            allowlists,
            path: raw.path,
            unsupported: None,
        };
        rule.unsupported = unsupported(&rule);
        out.push(rule);
    }
    Ok(out)
}

impl RuleSet {
    /// The rule set built into this binary.
    pub fn embedded() -> Result<RuleSet> {
        RuleSet::from_files(GITLEAKS, GITLEAKS_MANIFEST, HEARTH)
    }

    /// Read a rule set from gitleaks' file (checked against its manifest)
    /// and Hearth's.
    pub fn from_files(gitleaks: &str, manifest: &str, hearth: &str) -> Result<RuleSet> {
        let manifest: Manifest = toml::from_str(manifest)
            .map_err(|e| Error::Invalid(format!("gitleaks manifest: {e}")))?;
        let entry = manifest
            .files
            .get("gitleaks.toml")
            .ok_or_else(|| Error::Invalid("gitleaks manifest names no gitleaks.toml".into()))?;
        let digest = sha256_hex(gitleaks.as_bytes());
        if entry.sha256 != digest || entry.bytes != gitleaks.len() {
            return Err(Error::Invalid(format!(
                "the vendored gitleaks.toml ({} bytes, sha256 {digest}) is not the one its manifest names ({} bytes, sha256 {})",
                gitleaks.len(),
                entry.bytes,
                entry.sha256
            )));
        }
        let RawFile {
            allowlist: upstream_global,
            allowlists: upstream_globals,
            rules: upstream,
        } = toml::from_str(gitleaks).map_err(|e| Error::Invalid(format!("gitleaks.toml: {e}")))?;
        let own: RawFile =
            toml::from_str(hearth).map_err(|e| Error::Invalid(format!("hearth.toml: {e}")))?;
        let mut global = Vec::new();
        for list in upstream_global
            .into_iter()
            .chain(upstream_globals)
            .chain(own.allowlist)
            .chain(own.allowlists)
        {
            global.push(allowlist(list)?);
        }
        // A global allowlist regex this engine cannot compile is left out:
        // that only redacts more, never less.
        for list in &mut global {
            list.regexes.retain(|pattern| compile(pattern).is_ok());
        }
        let mut all = rules(upstream, Source::Gitleaks)?;
        all.extend(rules(own.rules, Source::Hearth)?);
        all.sort_by(|a, b| a.id.cmp(&b.id));
        if let Some(pair) = all.windows(2).find(|pair| pair[0].id == pair[1].id) {
            return Err(Error::Invalid(format!(
                "rule {:?} is defined twice",
                pair[0].id
            )));
        }
        let hearth_digest = sha256_hex(hearth.as_bytes());
        let revision = sha256_hex(
            format!("hearth-redaction-rules\n{GENERATOR}\n{digest}\n{hearth_digest}\n").as_bytes(),
        );
        Ok(RuleSet {
            revision,
            sources: json!({
                "gitleaks": {
                    "release": manifest.release, "commit": manifest.commit, "sha256": digest,
                },
                "hearth": {"sha256": hearth_digest},
                "generator": GENERATOR,
            }),
            global,
            rules: all,
        })
    }

    pub fn rule(&self, id: &str) -> Option<&Rule> {
        self.rules
            .binary_search_by(|r| r.id.as_str().cmp(id))
            .ok()
            .map(|i| &self.rules[i])
    }
}

/// The default profile: its name and the rules it names one by one
/// (`redaction-rules/default-profile.toml`).
pub fn default_profile() -> Result<(String, Vec<String>)> {
    let profile: DefaultProfile = toml::from_str(DEFAULT_PROFILE)
        .map_err(|e| Error::Invalid(format!("default-profile.toml: {e}")))?;
    Ok((profile.name, profile.rules))
}

/// Store `set` (rules and global allowlist) if its revision is not stored
/// yet. Returns whether it was. Runs at `migrate`, as the table owner: the
/// serving role cannot write rule sets.
// The migration path: not cached (see `crate::db::GenericClient`).
#[allow(clippy::disallowed_methods)]
pub async fn install(client: &mut tokio_postgres::Client, set: &RuleSet) -> Result<bool> {
    let tx = client.transaction().await?;
    let global =
        serde_json::to_value(&set.global).map_err(|e| Error::Internal(format!("rule set: {e}")))?;
    let inserted = tx
        .execute(
            "INSERT INTO redaction_rule_sets (revision, generator, sources, global_allowlist)
             VALUES ($1, $2, $3, $4) ON CONFLICT (revision) DO NOTHING",
            &[&set.revision, &(GENERATOR as i32), &set.sources, &global],
        )
        .await?
        == 1;
    if inserted {
        for rule in &set.rules {
            let spec = serde_json::to_value(rule)
                .map_err(|e| Error::Internal(format!("rule {}: {e}", rule.id)))?;
            tx.execute(
                "INSERT INTO redaction_rules (revision, rule_id, source, spec, unsupported)
                 VALUES ($1, $2, $3, $4, $5)",
                &[
                    &set.revision,
                    &rule.id,
                    &rule.source.as_str(),
                    &spec,
                    &rule.unsupported,
                ],
            )
            .await?;
        }
    }
    tx.commit().await?;
    Ok(inserted)
}

/// One secret found: the rule and the secret's byte range in the text.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Finding {
    pub rule: String,
    pub start: usize,
    pub end: usize,
}

struct CompiledAllowlist {
    and: bool,
    regexes: Vec<Regex>,
    target: Target,
    stopwords: Vec<String>,
    file_scoped: bool,
}

struct CompiledRule {
    id: String,
    regex: Regex,
    secret_group: usize,
    entropy: Option<f64>,
    keywords: Vec<String>,
    allowlists: Vec<CompiledAllowlist>,
}

/// Rules ready to match text.
pub struct Matcher {
    rules: Vec<CompiledRule>,
    global: Vec<CompiledAllowlist>,
}

fn compile_allowlists(lists: &[Allowlist]) -> Result<Vec<CompiledAllowlist>> {
    lists
        .iter()
        .map(|list| {
            Ok(CompiledAllowlist {
                and: list.and,
                regexes: list
                    .regexes
                    .iter()
                    .map(|p| compile(p).map_err(Error::Invalid))
                    .collect::<Result<_>>()?,
                target: list.target,
                stopwords: list.stopwords.iter().map(|w| w.to_lowercase()).collect(),
                file_scoped: list.file_scoped,
            })
        })
        .collect()
}

/// Shannon entropy of a string's characters, in bits per character.
pub fn entropy(text: &str) -> f64 {
    let mut counts: HashMap<char, usize> = HashMap::new();
    let mut total = 0usize;
    for c in text.chars() {
        *counts.entry(c).or_default() += 1;
        total += 1;
    }
    if total == 0 {
        return 0.0;
    }
    counts
        .values()
        .map(|&n| {
            let p = n as f64 / total as f64;
            -p * p.log2()
        })
        .sum()
}

impl CompiledAllowlist {
    /// Whether this allowlist clears `secret` (found in `whole`, in `line`).
    fn clears(&self, secret: &str, whole: &str, line: &str) -> bool {
        let mut checks = Vec::new();
        if !self.regexes.is_empty() {
            let target = match self.target {
                Target::Secret => secret,
                Target::Match => whole,
                Target::Line => line,
            };
            checks.push(self.regexes.iter().any(|r| r.is_match(target)));
        }
        if !self.stopwords.is_empty() {
            let secret = secret.to_lowercase();
            checks.push(self.stopwords.iter().any(|w| secret.contains(w.as_str())));
        }
        if self.file_scoped {
            checks.push(false);
        }
        if self.and {
            !checks.is_empty() && checks.iter().all(|c| *c)
        } else {
            checks.iter().any(|c| *c)
        }
    }
}

impl Matcher {
    /// Compile `rules` (each must apply to stored text) with the global
    /// allowlist.
    pub fn new(rules: &[Rule], global: &[Allowlist]) -> Result<Matcher> {
        let mut compiled = Vec::new();
        for rule in rules {
            if let Some(why) = &rule.unsupported {
                return Err(Error::Invalid(format!(
                    "rule {} cannot apply to stored text: {why}",
                    rule.id
                )));
            }
            let pattern = rule.regex.as_deref().unwrap_or_default();
            compiled.push(CompiledRule {
                id: rule.id.clone(),
                regex: compile(pattern).map_err(Error::Invalid)?,
                secret_group: rule.secret_group,
                entropy: rule.entropy,
                keywords: rule.keywords.clone(),
                allowlists: compile_allowlists(&rule.allowlists)?,
            });
        }
        Ok(Matcher {
            rules: compiled,
            global: compile_allowlists(global)?,
        })
    }

    /// Every secret in `text`, by rule, overlapping ones included.
    pub fn find(&self, text: &str) -> Vec<Finding> {
        let lower = text.to_lowercase();
        let mut found = Vec::new();
        for rule in &self.rules {
            if !rule.keywords.is_empty()
                && !rule.keywords.iter().any(|k| lower.contains(k.as_str()))
            {
                continue;
            }
            for caps in rule.regex.captures_iter(text) {
                let whole = caps.get(0).expect("group 0 is the whole match");
                let secret = if rule.secret_group > 0 {
                    caps.get(rule.secret_group)
                } else {
                    (1..caps.len())
                        .filter_map(|i| caps.get(i))
                        .find(|m| !m.as_str().is_empty())
                        .or(Some(whole))
                };
                let Some(secret) = secret.filter(|m| !m.as_str().is_empty()) else {
                    continue;
                };
                if rule
                    .entropy
                    .is_some_and(|floor| entropy(secret.as_str()) <= floor)
                {
                    continue;
                }
                let line_start = text[..whole.start()].rfind('\n').map_or(0, |i| i + 1);
                let line_end = text[whole.end()..]
                    .find('\n')
                    .map_or(text.len(), |i| whole.end() + i);
                let line = &text[line_start..line_end];
                if self
                    .global
                    .iter()
                    .chain(&rule.allowlists)
                    .any(|list| list.clears(secret.as_str(), whole.as_str(), line))
                {
                    continue;
                }
                found.push(Finding {
                    rule: rule.id.clone(),
                    start: secret.start(),
                    end: secret.end(),
                });
            }
        }
        found
    }

    /// `text` with every secret replaced by `[REDACTED:<rule>]`, and how many
    /// were replaced per rule. Overlapping findings: the one that starts
    /// first wins, then the longer, then the rule id first in order; the same
    /// text always gives the same result.
    pub fn redact(&self, text: &str) -> (String, BTreeMap<String, u64>) {
        let mut found = self.find(text);
        found.sort_by(|a, b| {
            a.start
                .cmp(&b.start)
                .then(b.end.cmp(&a.end))
                .then(a.rule.cmp(&b.rule))
        });
        let mut out = String::with_capacity(text.len());
        let mut counts = BTreeMap::new();
        let mut at = 0;
        for finding in found {
            if finding.start < at {
                continue;
            }
            out.push_str(&text[at..finding.start]);
            out.push_str(&format!("[REDACTED:{}]", finding.rule));
            *counts.entry(finding.rule).or_insert(0) += 1;
            at = finding.end;
        }
        out.push_str(&text[at..]);
        (out, counts)
    }
}
