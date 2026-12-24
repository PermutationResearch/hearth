//! Historical redaction, slice 2 (docs/plans/historical-redaction.md): the
//! vendored gitleaks ruleset and Hearth's rules as one immutable rule set,
//! matched the way gitleaks matches; profiles that name their rules one by
//! one and refuse to load when their rules changed.
//!
//! Secrets in these tests are generated at run time, so no scanner sees a
//! credential-shaped literal in the source.
use crate::common;

use common::TestDb;
use hearth_control::Error;
use hearth_control::principal::Principal;
use hearth_control::redaction::profiles;
use hearth_control::redaction::rules::{Matcher, RuleSet, default_profile, entropy, install};
use uuid::Uuid;

const GITLEAKS: &str = include_str!("../redaction-rules/vendor/gitleaks/gitleaks.toml");
const MANIFEST: &str = include_str!("../redaction-rules/vendor/gitleaks/MANIFEST.toml");
const HEARTH: &str = include_str!("../redaction-rules/hearth.toml");

/// `len` characters of `alphabet`, pseudo-random but the same every run.
fn noise(seed: u64, len: usize, alphabet: &str) -> String {
    let chars: Vec<char> = alphabet.chars().collect();
    let mut state = seed
        .wrapping_mul(6364136223846793005)
        .wrapping_add(1442695040888963407);
    (0..len)
        .map(|_| {
            state = state
                .wrapping_mul(6364136223846793005)
                .wrapping_add(1442695040888963407);
            chars[((state >> 33) as usize) % chars.len()]
        })
        .collect()
}

const ALNUM: &str = "ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789";

fn default_matcher(set: &RuleSet) -> Matcher {
    let (_, ids) = default_profile().unwrap();
    let rules: Vec<_> = ids.iter().map(|id| set.rule(id).unwrap().clone()).collect();
    Matcher::new(&rules, &set.global).unwrap()
}

#[test]
fn the_vendored_ruleset_matches_its_manifest() {
    let set = RuleSet::embedded().unwrap();
    assert_eq!(set.sources["gitleaks"]["release"], "v8.30.1");
    let mut edited = GITLEAKS.to_owned();
    edited.push('\n');
    let err = RuleSet::from_files(&edited, MANIFEST, HEARTH).unwrap_err();
    assert!(err.to_string().contains("manifest"), "{err}");
}

#[test]
fn the_same_files_give_the_same_revision_and_rules() {
    let a = RuleSet::from_files(GITLEAKS, MANIFEST, HEARTH).unwrap();
    let b = RuleSet::from_files(GITLEAKS, MANIFEST, HEARTH).unwrap();
    assert_eq!(a.revision, b.revision);
    assert_eq!(a.rules, b.rules);
    assert_eq!(a.rules.len(), 224, "222 from gitleaks and 2 of Hearth's");
    let edited = format!("{HEARTH}\n# a comment\n");
    let c = RuleSet::from_files(GITLEAKS, MANIFEST, &edited).unwrap();
    assert_ne!(
        a.revision, c.revision,
        "any byte of the rules names a new revision"
    );
}

#[test]
fn rules_that_cannot_apply_to_stored_text_are_recorded_with_why() {
    let set = RuleSet::embedded().unwrap();
    let unsupported: Vec<(&str, &str)> = set
        .rules
        .iter()
        .filter_map(|r| r.unsupported.as_deref().map(|why| (r.id.as_str(), why)))
        .collect();
    let ids: Vec<&str> = unsupported.iter().map(|(id, _)| *id).collect();
    assert_eq!(
        ids,
        [
            "freemius-secret-key",
            "hashicorp-tf-password",
            "kubernetes-secret-yaml",
            "nuget-config-password",
            "pkcs12-file",
        ],
        "{unsupported:#?}"
    );
    assert_eq!(
        set.rule("pkcs12-file").unwrap().unsupported.as_deref(),
        Some("it matches file paths only")
    );
    assert!(
        set.rule("kubernetes-secret-yaml")
            .unwrap()
            .unsupported
            .as_deref()
            .unwrap()
            .starts_with("it applies only to files whose path matches")
    );
}

#[test]
fn gitleaks_patterns_keep_their_go_meaning() {
    use hearth_control::redaction::rules::from_go;
    let re = |p: &str| regex::Regex::new(&from_go(p)).unwrap();
    // RE2's classes are ASCII only.
    assert!(re(r"^\w+$").is_match("abc_09"));
    assert!(!re(r"^\w+$").is_match("é"));
    assert!(!re(r"^\d$").is_match("٣"));
    assert!(re(r"^[\w-]+$").is_match("a-b"));
    assert!(!re(r"^\s$").is_match("\u{a0}"));
    // RE2 reads a brace that is no repetition literally.
    assert!(re(r"^\$?{{[^}]+}}$").is_match("${{ secrets.TOKEN }}"));
    assert!(re(r"^[\w${}@.-]+$").is_match("${HOME}"));
    assert!(re(r"^a{2,3}$").is_match("aaa"));
    assert!(!re(r"^a{2,3}$").is_match("a"));
    // A `]` first in a class, and a `[` inside one, are members.
    assert!(re(r"^[^]]+$").is_match("abc"));
    assert!(re(r"^[[]$").is_match("["));
    // Braced escapes stay whole.
    assert!(re(r"^\p{L}$").is_match("é"));
}

#[test]
fn the_default_profile_names_only_rules_that_apply() {
    let set = RuleSet::embedded().unwrap();
    let (name, ids) = default_profile().unwrap();
    assert_eq!(name, "default");
    for id in &ids {
        let rule = set.rule(id).unwrap_or_else(|| panic!("no rule {id}"));
        assert_eq!(rule.unsupported, None, "{id}");
    }
    assert!(!ids.iter().any(|id| id == "generic-api-key"));
}

#[test]
fn known_secrets_become_markers_and_the_rest_of_the_text_stays() {
    let set = RuleSet::embedded().unwrap();
    let matcher = default_matcher(&set);
    let github = format!("ghp_{}", noise(1, 36, ALNUM));
    let aws = format!("AKIA{}", noise(2, 16, "ABCDEFGHIJKLMNOPQRSTUVWXYZ234567"));
    let cookie = noise(3, 43, &format!("{ALNUM}_-"));
    let bearer = noise(4, 40, ALNUM);
    let text = format!(
        "push with {github} please\nkey={aws}\nCookie: hearth_session={cookie}\nAuthorization: Bearer {bearer}\n"
    );
    let (redacted, counts) = matcher.redact(&text);
    assert_eq!(
        redacted,
        "push with [REDACTED:github-pat] please\nkey=[REDACTED:aws-access-token]\n\
         Cookie: hearth_session=[REDACTED:hearth-session-cookie]\n\
         Authorization: Bearer [REDACTED:hearth-bearer-token]\n"
    );
    assert_eq!(counts.values().sum::<u64>(), 4, "{counts:?}");
    assert_eq!(
        matcher.redact(&text).0,
        redacted,
        "the same text, the same result"
    );
}

#[test]
fn a_private_key_block_is_one_finding() {
    let set = RuleSet::embedded().unwrap();
    let matcher = default_matcher(&set);
    let body: Vec<String> = (0..5).map(|i| noise(10 + i, 70, ALNUM)).collect();
    let block = format!(
        "-----BEGIN OPENSSH {k}-----\n{}\n-----END OPENSSH {k}-----",
        body.join("\n"),
        k = "PRIVATE KEY"
    );
    let (redacted, counts) = matcher.redact(&format!("here:\n{block}\ndone"));
    assert_eq!(redacted, "here:\n[REDACTED:private-key]\ndone");
    assert_eq!(counts.get("private-key"), Some(&1));
}

#[test]
fn an_allowlisted_example_and_low_entropy_text_stay() {
    let set = RuleSet::embedded().unwrap();
    let matcher = default_matcher(&set);
    // AWS's documentation key: gitleaks allowlists `.+EXAMPLE$`.
    let example = "AKIAIOSFODNN7EXAMPLE";
    assert!(matcher.find(&format!("key={example}")).is_empty());
    // At or below a rule's entropy floor it is not a secret.
    let flat = format!("ghp_{}", "a".repeat(36));
    assert!(entropy(&flat) <= 3.0);
    assert!(
        matcher.find(&format!("token {flat}")).is_empty(),
        "github-pat needs entropy above its floor"
    );
}

#[test]
fn a_rule_that_cannot_apply_is_never_compiled() {
    let set = RuleSet::embedded().unwrap();
    let rule = set.rule("pkcs12-file").unwrap().clone();
    let err = Matcher::new(&[rule], &set.global).err().unwrap();
    assert!(err.to_string().contains("cannot apply"), "{err}");
}

/// A database with every migration and the built-in rule set installed.
async fn installed() -> (TestDb, deadpool_postgres::ClientWrapper) {
    let db = TestDb::new().await;
    let mut client = db.connect().await;
    assert!(
        install(&mut client, &RuleSet::embedded().unwrap())
            .await
            .unwrap()
    );
    (db, client)
}

#[tokio::test]
async fn migrate_installs_the_rule_set_once_and_never_changes_it() {
    let (db, mut client) = installed().await;
    let set = RuleSet::embedded().unwrap();
    assert!(!install(&mut client, &set).await.unwrap(), "installed once");
    let row = client
        .query_one(
            "SELECT count(*), count(*) FILTER (WHERE unsupported IS NOT NULL)
               FROM redaction_rules WHERE revision = $1",
            &[&set.revision],
        )
        .await
        .unwrap();
    assert_eq!(row.get::<_, i64>(0), 224);
    assert_eq!(row.get::<_, i64>(1), 5);
    let err = client
        .execute("UPDATE redaction_rules SET spec = '{}'", &[])
        .await
        .unwrap_err();
    assert!(err.as_db_error().unwrap().message().contains("append-only"));
    drop(client);
    db.drop_db().await;
}

#[tokio::test]
async fn an_instance_admin_creates_publishes_and_retires_a_profile() {
    let (db, mut client) = installed().await;
    let admin = Principal::LocalAdmin;
    let draft = profiles::create_default(&mut client, &admin).await.unwrap();
    assert_eq!(draft.status, "draft");
    assert_eq!(draft.rules.len(), default_profile().unwrap().1.len());
    let published = profiles::publish(&mut client, &admin, draft.id)
        .await
        .unwrap();
    assert_eq!(published.status, "published");
    assert!(matches!(
        profiles::publish(&mut client, &admin, draft.id).await,
        Err(Error::Conflict(_))
    ));
    let retired = profiles::retire(&mut client, &admin, draft.id)
        .await
        .unwrap();
    assert_eq!(retired.status, "retired");
    let actions: Vec<String> = client
        .query(
            "SELECT action FROM audit_events WHERE action LIKE 'redaction.profile.%' ORDER BY chain_seq",
            &[],
        )
        .await
        .unwrap()
        .iter()
        .map(|r| r.get(0))
        .collect();
    assert_eq!(
        actions,
        [
            "redaction.profile.created",
            "redaction.profile.published",
            "redaction.profile.retired"
        ]
    );
    drop(client);
    db.drop_db().await;
}

#[tokio::test]
async fn only_an_instance_admin_manages_profiles() {
    let (db, mut client) = installed().await;
    let member = Principal::User {
        id: Uuid::new_v4(),
        instance_admin: false,
        via: hearth_control::principal::Via::Internal,
    };
    assert!(matches!(
        profiles::create_default(&mut client, &member).await,
        Err(Error::Denied(_))
    ));
    let draft = profiles::create_default(&mut client, &Principal::LocalAdmin)
        .await
        .unwrap();
    assert!(matches!(
        profiles::publish(&mut client, &member, draft.id).await,
        Err(Error::Denied(_))
    ));
    drop(client);
    db.drop_db().await;
}

#[tokio::test]
async fn a_profile_names_existing_rules_that_apply_each_once() {
    let (db, mut client) = installed().await;
    let admin = Principal::LocalAdmin;
    for (rules, why) in [
        (vec!["no-such-rule".to_owned()], "no rule"),
        (vec!["pkcs12-file".to_owned()], "cannot apply"),
        (vec!["jwt".to_owned(), "jwt".to_owned()], "each rule once"),
        (vec![], "at least one rule"),
    ] {
        let err = profiles::create(&mut client, &admin, "custom", &rules)
            .await
            .unwrap_err();
        assert!(err.to_string().contains(why), "{rules:?}: {err}");
    }
    // The database refuses it too, whoever writes the row.
    let revision = RuleSet::embedded().unwrap().revision;
    let err = client
        .execute(
            "INSERT INTO redaction_profiles (name, revision, rule_ids, compiled_sha256)
             VALUES ('raw', $1, ARRAY['pkcs12-file'], sha256('x'))",
            &[&revision],
        )
        .await
        .unwrap_err();
    assert!(
        err.as_db_error()
            .unwrap()
            .message()
            .contains("apply to stored text"),
        "{err}"
    );
    drop(client);
    db.drop_db().await;
}

#[tokio::test]
async fn a_profile_never_changes_and_refuses_to_load_when_its_rules_did() {
    let (db, mut client) = installed().await;
    let admin = Principal::LocalAdmin;
    let draft = profiles::create_default(&mut client, &admin).await.unwrap();
    let (loaded, matcher) = profiles::load(&client, draft.id).await.unwrap();
    assert_eq!(loaded, draft);
    let github = format!("ghp_{}", noise(5, 36, ALNUM));
    assert_eq!(matcher.redact(&github).0, "[REDACTED:github-pat]");

    let err = client
        .execute(
            "UPDATE redaction_profiles SET rule_ids = ARRAY['jwt'] WHERE id = $1",
            &[&draft.id],
        )
        .await
        .unwrap_err();
    assert!(
        err.as_db_error()
            .unwrap()
            .message()
            .contains("does not change")
    );
    let err = client
        .execute("DELETE FROM redaction_profiles WHERE id = $1", &[&draft.id])
        .await
        .unwrap_err();
    assert!(err.as_db_error().unwrap().message().contains("are kept"));

    // The owner rewrites a rule the profile enables: loading refuses.
    client
        .batch_execute(
            "ALTER TABLE redaction_rules DISABLE TRIGGER redaction_rules_append_only;
             UPDATE redaction_rules SET spec = jsonb_set(spec, '{regex}', '\"ghp_never\"')
              WHERE rule_id = 'github-pat';
             ALTER TABLE redaction_rules ENABLE TRIGGER redaction_rules_append_only;",
        )
        .await
        .unwrap();
    assert!(matches!(
        profiles::load(&client, draft.id).await,
        Err(Error::Conflict(_))
    ));
    drop(client);
    db.drop_db().await;
}
