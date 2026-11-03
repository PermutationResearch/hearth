//! Host-name matching for the proxy.
//!
//! An entry is either one exact name (`crates.io`) or `*.` followed by a name,
//! which matches that name and every subdomain (`*.github.com` matches
//! `github.com` and `gist.github.com`, never `evilgithub.com`). Matching is
//! ASCII-only and case-insensitive with one trailing dot ignored, so an
//! internationalised name (which needs IDNA) is refused rather than matched
//! approximately.

use std::fmt;

/// Why an entry in `allow` cannot be used.
#[derive(Debug, PartialEq, Eq)]
pub enum Error {
    /// The entry is empty or whitespace.
    Empty,
    /// The entry is not a plain ASCII host name or `*.name`.
    Unsupported { entry: String, why: &'static str },
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Error::Empty => write!(f, "allowlist entry is empty"),
            Error::Unsupported { entry, why } => {
                write!(f, "allowlist entry {entry:?} {why}")
            }
        }
    }
}

impl std::error::Error for Error {}

/// One compiled allowlist. Empty refuses every name.
#[derive(Debug, Clone, Default)]
pub struct Allowlist {
    rules: Vec<Rule>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum Rule {
    /// One host name, or one IP literal spelled the way the operator wrote it.
    Exact(String),
    /// `*.name`: the name itself and every subdomain of it.
    Suffix(String),
}

/// Normalises a host name for comparison, or returns `None` when it is not a
/// plain ASCII name this proxy is willing to match.
fn normalise(host: &str) -> Option<String> {
    let trimmed = host.trim().trim_end_matches('.');
    if trimmed.is_empty() || !trimmed.is_ascii() {
        return None;
    }
    let lowered = trimmed.to_ascii_lowercase();
    if lowered
        .bytes()
        .any(|b| b.is_ascii_whitespace() || matches!(b, b'/' | b'@' | b'\\' | b'\0'))
    {
        return None;
    }
    Some(lowered)
}

impl Allowlist {
    /// Compiles the operator's entries.
    ///
    /// # Errors
    /// Returns [`Error`] for an empty entry, a wildcard anywhere but a leading
    /// `*.`, a name with a scheme, port, path or non-ASCII character, or a
    /// wildcard that would match everything (`*` alone).
    pub fn parse(entries: &[impl AsRef<str>]) -> Result<Self, Error> {
        let mut rules = Vec::with_capacity(entries.len());
        for entry in entries {
            rules.push(Rule::parse(entry.as_ref())?);
        }
        Ok(Self { rules })
    }

    /// Whether this list permits `host`, including the trailing-dot form a
    /// resolver or a browser may send.
    #[must_use]
    pub fn permits(&self, host: &str) -> bool {
        let Some(name) = normalise(host) else {
            return false;
        };
        self.rules.iter().any(|rule| rule.matches(&name))
    }

    /// The number of rules, for the startup line.
    #[must_use]
    pub fn len(&self) -> usize {
        self.rules.len()
    }

    /// Whether no entry was configured.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.rules.is_empty()
    }
}

impl Rule {
    fn parse(entry: &str) -> Result<Self, Error> {
        let trimmed = entry.trim();
        if trimmed.is_empty() {
            return Err(Error::Empty);
        }
        let (wildcard, name) = match trimmed.strip_prefix("*.") {
            Some(rest) => (true, rest),
            None => (false, trimmed),
        };
        if name.contains('*') {
            return Err(Error::Unsupported {
                entry: trimmed.to_owned(),
                why: "has a wildcard anywhere but the leading `*.`",
            });
        }
        if name.contains(':') {
            return Err(Error::Unsupported {
                entry: trimmed.to_owned(),
                why: "names a port; the allowlist matches host names and the proxy \
                      decides the port",
            });
        }
        if name.contains("://") {
            return Err(Error::Unsupported {
                entry: trimmed.to_owned(),
                why: "has a scheme; write the bare host name",
            });
        }
        let Some(name) = normalise(name) else {
            return Err(Error::Unsupported {
                entry: trimmed.to_owned(),
                why: "is not a plain ASCII host name",
            });
        };
        if name == "." || name.is_empty() {
            return Err(Error::Empty);
        }
        Ok(if wildcard {
            Rule::Suffix(name)
        } else {
            Rule::Exact(name)
        })
    }

    fn matches(&self, host: &str) -> bool {
        match self {
            Rule::Exact(name) => name == host,
            Rule::Suffix(name) => {
                host == name
                    || (host.len() > name.len()
                        && host.ends_with(name.as_str())
                        && host.as_bytes()[host.len() - name.len() - 1] == b'.')
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn allow(entries: &[&str]) -> Allowlist {
        Allowlist::parse(entries).expect("allowlist")
    }

    #[test]
    fn exact_names_match_only_themselves() {
        let list = allow(&["crates.io"]);
        assert!(list.permits("crates.io"));
        assert!(list.permits("CRATES.IO"));
        assert!(list.permits("crates.io."));
        assert!(!list.permits("static.crates.io"));
        assert!(!list.permits("crates.io.evil.example"));
        assert!(!list.permits("notcrates.io"));
    }

    #[test]
    fn a_wildcard_matches_the_name_and_its_subdomains_only() {
        let list = allow(&["*.github.com"]);
        assert!(list.permits("github.com"));
        assert!(list.permits("gist.github.com"));
        assert!(list.permits("a.b.github.com"));
        assert!(!list.permits("evilgithub.com"));
        assert!(!list.permits("github.com.evil.example"));
    }

    #[test]
    fn an_empty_list_permits_nothing() {
        let list = Allowlist::default();
        assert!(list.is_empty());
        assert!(!list.permits("crates.io"));
    }

    #[test]
    fn trailing_dot_and_case_are_normalised_for_both_forms() {
        let list = allow(&["GitHub.COM", "Static.Crates.io."]);
        assert!(list.permits("github.com."));
        assert!(list.permits("static.crates.io"));
    }

    #[test]
    fn a_bare_wildcard_is_refused() {
        let err = Allowlist::parse(&["*"]).expect_err("bare wildcard");
        assert!(matches!(err, Error::Unsupported { .. }));
        let err = Allowlist::parse(&["*."]).expect_err("empty suffix");
        assert!(matches!(err, Error::Empty | Error::Unsupported { .. }));
    }

    #[test]
    fn schemes_ports_paths_and_non_ascii_are_refused() {
        for entry in [
            "https://crates.io",
            "crates.io:443",
            "crates.io/path",
            "n\u{00f6}de.example",
            "a b.example",
        ] {
            assert!(
                Allowlist::parse(&[entry]).is_err(),
                "{entry:?} should be refused"
            );
        }
    }

    #[test]
    fn an_ip_literal_can_be_listed_verbatim() {
        let list = allow(&["192.0.2.10"]);
        assert!(list.permits("192.0.2.10"));
        assert!(!list.permits("192.0.2.11"));
    }
}
