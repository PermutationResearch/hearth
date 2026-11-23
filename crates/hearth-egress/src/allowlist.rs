//! Host-name matching for the proxy.
//!
//! An entry is either one exact name (`crates.io`) or `*.` followed by a name,
//! which matches that name and every subdomain (`*.github.com` matches
//! `github.com` and `gist.github.com`, never `evilgithub.com`). Matching is
//! case-insensitive with one trailing dot ignored, and only a name made of
//! letters, digits, `-` and `_` matches at all, so an internationalised name
//! (which needs IDNA) or one with stray punctuation is refused rather than
//! matched approximately. [`Allowlist::admit`] returns the spelling it matched,
//! so what is resolved is exactly what was checked.

use std::fmt;
use std::path::Path;
use std::sync::Arc;

use serde::Deserialize;
use tokio::sync::watch;

/// The file of names approved through the control plane, in the state
/// directory. hearth-host writes it; this process only reads it.
pub const APPROVED_FILE: &str = "approved-names.json";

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

/// The longest host name DNS can carry, without its trailing dot.
const NAME_MAX: usize = 253;
/// The longest label DNS can carry.
const LABEL_MAX: usize = 63;

/// The one spelling of a host name: lower case, without its trailing dot.
/// `None` when `host` is not a name this proxy is willing to match. `_` stays
/// because real hosts use it, though RFC 952 does not.
fn canonical(host: &str) -> Option<String> {
    let name = host.strip_suffix('.').unwrap_or(host);
    let valid = !name.is_empty()
        && name.len() <= NAME_MAX
        && name.split('.').all(|label| {
            !label.is_empty()
                && label.len() <= LABEL_MAX
                && label
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_'))
        });
    valid.then(|| name.to_ascii_lowercase())
}

impl Allowlist {
    /// Compiles the operator's entries.
    ///
    /// # Errors
    /// Returns [`Error`] for an empty entry, a wildcard anywhere but a leading
    /// `*.`, a name with a scheme, port, path or non-ASCII character, a
    /// wildcard that would match everything (`*` alone), or one over a numeric
    /// name, which would match IP literals.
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
        self.admit(host).is_some()
    }

    /// The canonical spelling of `host` when this list permits it. Resolve this
    /// and not what the client sent, so the name checked is the name looked up.
    #[must_use]
    pub fn admit(&self, host: &str) -> Option<String> {
        let name = canonical(host)?;
        self.rules
            .iter()
            .any(|rule| rule.matches(&name))
            .then_some(name)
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
        let Some(name) = canonical(name) else {
            return Err(Error::Unsupported {
                entry: trimmed.to_owned(),
                why: "is not a plain ASCII host name",
            });
        };
        let numeric = name
            .rsplit('.')
            .next()
            .is_some_and(|label| label.bytes().all(|b| b.is_ascii_digit()));
        if wildcard && numeric {
            return Err(Error::Unsupported {
                entry: trimmed.to_owned(),
                why: "is a wildcard over a numeric name, which would match IP literals",
            });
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

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Approved {
    names: Vec<String>,
}

/// Reads the approved names in `dir`. No file means none. These only ever add
/// to the operator's config, so each must be one exact host name: a wildcard or
/// an IP literal in this file is refused, and so is the whole file.
///
/// # Errors
/// A file that cannot be read or holds anything but exact host names.
pub fn read_approved(dir: &Path) -> Result<Vec<String>, String> {
    let path = dir.join(APPROVED_FILE);
    let text = match std::fs::read_to_string(&path) {
        Ok(text) => text,
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(err) => return Err(format!("{}: {err}", path.display())),
    };
    let approved: Approved =
        serde_json::from_str(&text).map_err(|err| format!("{}: {err}", path.display()))?;
    for name in &approved.names {
        let exact = matches!(Rule::parse(name), Ok(Rule::Exact(_)));
        if !exact || name.parse::<std::net::IpAddr>().is_ok() {
            return Err(format!(
                "{}: {name:?} is not one exact host name",
                path.display()
            ));
        }
    }
    Ok(approved.names)
}

/// The list in force: the operator's entries and the approved names.
///
/// # Errors
/// As [`Allowlist::parse`].
pub fn effective(base: &[String], approved: &[String]) -> Result<Allowlist, Error> {
    let entries: Vec<&String> = base.iter().chain(approved).collect();
    Allowlist::parse(&entries)
}

/// The allowlist every listener reads, which a reload replaces while they run.
#[derive(Debug, Clone)]
pub struct SharedAllowlist(watch::Sender<Arc<Allowlist>>);

impl From<Allowlist> for SharedAllowlist {
    fn from(list: Allowlist) -> Self {
        Self(watch::Sender::new(Arc::new(list)))
    }
}

impl SharedAllowlist {
    /// The list in force now.
    #[must_use]
    pub fn current(&self) -> Arc<Allowlist> {
        self.0.borrow().clone()
    }

    /// Puts `list` in force. New requests see it at once, and a tunnel whose
    /// name it no longer permits ends ([`SharedAllowlist::revoked`]).
    pub fn set(&self, list: Allowlist) {
        self.0.send_replace(Arc::new(list));
    }

    /// Reads the approved names in `dir` again and puts them in force on top of
    /// `base`. A file that cannot be used changes nothing: the last good list
    /// stays, so a damaged file neither widens the list nor cuts anyone off.
    ///
    /// # Errors
    /// Why the file was not used.
    pub fn reload(&self, base: &[String], dir: &Path) -> Result<(), String> {
        let approved = read_approved(dir)?;
        let list = effective(base, &approved).map_err(|err| err.to_string())?;
        self.set(list);
        Ok(())
    }

    /// Resolves once `host` is not permitted, at once if it is not now.
    pub async fn revoked(&self, host: &str) {
        let mut changes = self.0.subscribe();
        loop {
            if !changes.borrow_and_update().permits(host) {
                return;
            }
            if changes.changed().await.is_err() {
                // Nothing can change the list any more.
                std::future::pending::<()>().await;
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
    fn a_name_with_anything_but_host_labels_is_refused() {
        let list = allow(&["*.github.com", "crates.io"]);
        let long = format!("{}.github.com", "a".repeat(64));
        for host in [
            "evil.example#.github.com",
            "evil.example%00.github.com",
            "evil.example?.github.com",
            "evil.example:80.github.com",
            "*.github.com",
            ".github.com",
            "x..github.com",
            "github.com..",
            " crates.io",
            "crates.io\t",
            long.as_str(),
        ] {
            assert!(!list.permits(host), "{host:?} should be refused");
        }
    }

    #[test]
    fn real_hosts_with_odd_labels_still_match() {
        let list = allow(&["*.github.com"]);
        for host in ["a_b.github.com", "r3---sn-x.github.com", "1.2.github.com"] {
            assert!(list.permits(host), "{host:?} should match");
        }
    }

    #[test]
    fn admit_returns_the_spelling_it_matched() {
        let list = allow(&["*.github.com"]);
        assert_eq!(
            list.admit("Gist.GitHub.COM.").as_deref(),
            Some("gist.github.com")
        );
        assert_eq!(list.admit("evil.example"), None);
    }

    #[test]
    fn a_wildcard_over_a_numeric_name_is_refused() {
        for entry in ["*.1", "*.0.2.10"] {
            assert!(Allowlist::parse(&[entry]).is_err(), "{entry:?}");
        }
    }

    /// What `*.ab.c` covers, stated label by label rather than by byte offset.
    fn covered(host: &str) -> bool {
        let bare = host.strip_suffix('.').unwrap_or(host).to_ascii_lowercase();
        let labels: Vec<&str> = bare.split('.').collect();
        labels.iter().all(|label| {
            !label.is_empty()
                && label
                    .bytes()
                    .all(|b| matches!(b, b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_'))
        }) && labels.ends_with(&["ab", "c"])
    }

    proptest::proptest! {
        #[test]
        fn a_wildcard_permits_exactly_what_it_covers(
            prefix in "[aA0#%_ \\t*:.-]{0,12}",
            tail in proptest::sample::select(vec!["ab.c", "AB.C", "ab.c.", "ab.c..", "abxc"]),
        ) {
            let host = format!("{prefix}{tail}");
            proptest::prop_assert_eq!(allow(&["*.ab.c"]).permits(&host), covered(&host), "{:?}", host);
        }
    }

    /// A host as its labels, when it is a name this proxy matches at all:
    /// lower case, one trailing dot dropped, plain labels only.
    fn labels(host: &str) -> Option<Vec<String>> {
        let bare = host.strip_suffix('.').unwrap_or(host);
        let labels: Vec<String> = bare.split('.').map(str::to_ascii_lowercase).collect();
        let plain = bare.len() <= 253
            && labels.iter().all(|label| {
                !label.is_empty()
                    && label.len() <= 63
                    && label
                        .bytes()
                        .all(|b| matches!(b, b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_'))
            });
        plain.then_some(labels)
    }

    /// What one entry covers, label by label: an exact entry its own name, a
    /// wildcard its name and everything under it.
    fn entry_covers(entry: &str, host: &[String]) -> bool {
        match entry.strip_prefix("*.") {
            Some(suffix) => host.ends_with(&labels(suffix).expect("a plain entry")),
            None => host == labels(entry).expect("a plain entry"),
        }
    }

    const ENTRIES: [&str; 6] = [
        "crates.io",
        "*.github.com",
        "static.crates.io",
        "*.io",
        "a_b.example",
        "*.ab.c",
    ];

    fn host_labels() -> impl proptest::strategy::Strategy<Value = Vec<String>> {
        use proptest::strategy::Strategy as _;
        let known = proptest::sample::select(vec![
            "io", "crates", "github", "com", "static", "example", "a_b", "ab", "c", "IO", "GitHub",
        ])
        .prop_map(str::to_owned);
        proptest::collection::vec(proptest::prop_oneof![known, "[a-z0-9_-]{1,6}"], 1..5)
    }

    fn entries() -> impl proptest::strategy::Strategy<Value = Vec<&'static str>> {
        proptest::collection::vec(proptest::sample::select(ENTRIES.to_vec()), 0..5)
    }

    proptest::proptest! {
        /// A list of any entries admits a host exactly when one entry covers
        /// it, by a model that compares labels and never byte offsets; and
        /// what it admits is the one spelling that is then resolved.
        #[test]
        fn a_list_admits_exactly_what_one_of_its_entries_covers(
            entries in entries(),
            host in host_labels(),
            dots in "\\.{0,2}",
        ) {
            let host = format!("{}{dots}", host.join("."));
            let list = allow(&entries);
            let covered = labels(&host).filter(|host| entries.iter().any(|entry| entry_covers(entry, host)));
            let admitted = list.admit(&host);
            proptest::prop_assert_eq!(&admitted, &covered.map(|host| host.join(".")), "{:?} against {:?}", host, entries);
            proptest::prop_assert_eq!(list.permits(&host), admitted.is_some());
            if let Some(name) = admitted {
                // The admitted spelling is admitted as itself: checking it
                // again cannot name another host.
                proptest::prop_assert_eq!(list.admit(&name), Some(name));
            }
        }

        /// Entries only add: a list with one entry more refuses nothing the
        /// shorter list admitted, and an empty list admits nothing.
        #[test]
        fn an_entry_more_never_refuses_what_was_admitted(
            entries in entries(),
            extra in proptest::sample::select(ENTRIES.to_vec()),
            host in host_labels(),
        ) {
            let host = host.join(".");
            proptest::prop_assert!(!allow(&[]).permits(&host));
            let mut longer = entries.clone();
            longer.push(extra);
            if allow(&entries).permits(&host) {
                proptest::prop_assert!(allow(&longer).permits(&host), "{:?} lost with {:?}", host, extra);
            }
        }
    }

    #[test]
    fn an_ip_literal_can_be_listed_verbatim() {
        let list = allow(&["192.0.2.10"]);
        assert!(list.permits("192.0.2.10"));
        assert!(!list.permits("192.0.2.11"));
    }

    fn scratch(name: &str) -> std::path::PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "hearth-egress-approved-{name}-{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).expect("dir");
        dir
    }

    #[test]
    fn approved_names_add_to_the_operators_list() {
        let dir = scratch("adds");
        assert!(read_approved(&dir).expect("no file").is_empty());
        std::fs::write(dir.join(APPROVED_FILE), r#"{"names":["api.example.com"]}"#).expect("write");
        let approved = read_approved(&dir).expect("approved");
        let list = effective(&["*.github.com".to_owned()], &approved).expect("list");
        std::fs::remove_dir_all(&dir).ok();
        assert!(list.permits("api.example.com"));
        assert!(
            list.permits("gist.github.com"),
            "the operator's entries stay"
        );
        assert!(!list.permits("other.example.com"));
    }

    #[test]
    fn an_approved_file_with_anything_but_exact_names_is_refused_whole() {
        for bad in [
            r#"{"names":["*.example.com"]}"#,
            r#"{"names":["good.example.com","93.184.216.34"]}"#,
            r#"{"names":["::1"]}"#,
            r#"{"names":["good.example.com","https://x.example"]}"#,
            r#"{"names":[""]}"#,
            r#"{"names":["a.example"],"more":1}"#,
            r#"["a.example"]"#,
            "not json",
        ] {
            let dir = scratch("refused");
            std::fs::write(dir.join(APPROVED_FILE), bad).expect("write");
            let read = read_approved(&dir);
            std::fs::remove_dir_all(&dir).ok();
            assert!(read.is_err(), "{bad}");
        }
    }

    #[test]
    fn a_reload_applies_a_good_file_and_keeps_the_last_list_on_a_bad_one() {
        let dir = scratch("reload");
        let base = vec!["base.example".to_owned()];
        let shared = SharedAllowlist::from(allow(&["base.example"]));
        std::fs::write(dir.join(APPROVED_FILE), r#"{"names":["new.example"]}"#).expect("write");
        shared.reload(&base, &dir).expect("good file");
        assert!(shared.current().permits("new.example"));
        assert!(shared.current().permits("base.example"));

        std::fs::write(dir.join(APPROVED_FILE), r#"{"names":["*.example"]}"#).expect("write");
        assert!(shared.reload(&base, &dir).is_err());
        assert!(
            shared.current().permits("new.example"),
            "the last good list stays"
        );
        assert!(
            !shared.current().permits("other.example"),
            "the bad file did not widen it"
        );

        std::fs::remove_file(dir.join(APPROVED_FILE)).expect("remove");
        shared.reload(&base, &dir).expect("no file is no names");
        assert!(
            !shared.current().permits("new.example"),
            "removing the names takes effect"
        );
        assert!(shared.current().permits("base.example"));
        std::fs::remove_dir_all(&dir).ok();
    }

    #[tokio::test]
    async fn revoked_waits_for_this_name_to_leave_the_list() {
        let shared = SharedAllowlist::from(allow(&["a.example", "b.example"]));
        let waiting = {
            let shared = shared.clone();
            tokio::spawn(async move { shared.revoked("a.example").await })
        };
        tokio::task::yield_now().await;
        shared.set(allow(&["a.example"]));
        tokio::time::sleep(std::time::Duration::from_millis(20)).await;
        assert!(!waiting.is_finished(), "another name left, not this one");
        shared.set(allow(&["b.example"]));
        tokio::time::timeout(std::time::Duration::from_secs(2), waiting)
            .await
            .expect("this name left")
            .expect("task");
        shared.revoked("a.example").await;
    }
}
