//! People's Unix identities on machines (slice 3, K-D1 B).
//!
//! Every person gets one login name and one uid, the same on every machine,
//! assigned the first time they are needed and never changed or reused. A
//! machine gets accounts for exactly the people allowed `machine.ssh` on it
//! (the rule in [`crate::authz`]); `hearth-host` writes them into the disk at
//! every start. A certificate's principal names one person on one machine.

use uuid::Uuid;

use crate::Result;
use crate::db::GenericClient;

/// Kept equal to `hearth_host::host::accounts::RESERVED` (a test checks).
pub const RESERVED: &[&str] = &[
    "root",
    "daemon",
    "bin",
    "sys",
    "sync",
    "games",
    "man",
    "lp",
    "mail",
    "news",
    "uucp",
    "proxy",
    "www-data",
    "backup",
    "list",
    "irc",
    "gnats",
    "nobody",
    "nogroup",
    "sshd",
    "messagebus",
    "syslog",
    "ubuntu",
    "admin",
    "sudo",
    "wheel",
    "users",
    "staff",
    "adm",
    "shadow",
    "utmp",
    "tty",
    "disk",
    "kmem",
    "dialout",
    "operator",
    "polkituser",
    "nscd",
    "dhcpcd",
    "hearth",
];

/// One person on one machine, as `hearth-host` writes it.
#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize)]
pub struct Account {
    pub name: String,
    pub uid: i32,
}

/// The certificate principal that logs in as `login` on the machine whose
/// host name is `host_machine_name`. `hearth-host` writes exactly this.
pub fn principal(host_machine_name: &str, login: &str) -> String {
    format!("{host_machine_name}.{login}")
}

/// A person's home on every machine.
pub fn home(login: &str) -> String {
    format!("/home/{login}")
}

/// Resolve a stored work directory for the person a thread acts as: `~` is
/// their home, `~/x` a path in it, anything else is already absolute.
pub fn resolve_workdir(workdir: Option<&str>, login: &str) -> String {
    match workdir {
        None | Some("") | Some("~") => home(login),
        Some(rest) if rest.starts_with("~/") => format!("{}/{}", home(login), &rest[2..]),
        Some(path) => path.to_string(),
    }
}

pub fn is_reserved(name: &str) -> bool {
    RESERVED.contains(&name) || name.starts_with("nixbld") || name.starts_with("systemd-")
}

/// The login a person would like: their email's local part, lowercased, with
/// anything a login cannot hold dropped. Falls back to `u` plus id digits.
pub fn base_login(email: Option<&str>, id: Uuid) -> String {
    let local = email.and_then(|e| e.split('@').next()).unwrap_or("");
    let mut name: String = local
        .chars()
        .map(|c| c.to_ascii_lowercase())
        .filter(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || *c == '_' || *c == '-')
        .collect();
    while name.starts_with(|c: char| c.is_ascii_digit() || c == '-') {
        name.remove(0);
    }
    name.truncate(28);
    if name.is_empty() || is_reserved(&name) {
        name = format!("u{}", &id.simple().to_string()[..8]);
    }
    name
}

/// The person's login and uid, assigned on first use. A name already taken by
/// someone else gets a number (`alice2`, `alice3`, …). Call it outside a
/// transaction: a name lost to a concurrent request is a unique violation,
/// which would abort the transaction instead of moving on to the next name.
pub async fn identity(client: &impl GenericClient, user: Uuid) -> Result<(String, i32)> {
    let (name, uid, _email, _) = identity_and_email(client, user, None).await?;
    Ok((name, uid))
}

/// [`identity`], email, and the installed account on `machine`, in one read.
pub async fn identity_and_email(
    client: &impl GenericClient,
    user: Uuid,
    machine: Option<Uuid>,
) -> Result<(String, i32, Option<String>, bool)> {
    let row = client
        .query_one(
            "SELECT unix_name, unix_uid, email,
                    EXISTS (SELECT 1 FROM machine_accounts a WHERE a.user_id=$1 AND a.machine_id=$2
                             AND a.last_written_at IS NOT NULL AND a.locked_at IS NULL
                             AND NOT EXISTS (SELECT 1 FROM machine_accounts q
                                              WHERE q.machine_id=$2 AND q.reprovision_required))
               FROM users WHERE id=$1",
            &[&user, &machine],
        )
        .await?;
    let email: Option<String> = row.get(2);
    let (name, uid) = match (
        row.get::<_, Option<String>>(0),
        row.get::<_, Option<i32>>(1),
    ) {
        (Some(name), Some(uid)) => (name, uid),
        _ => assign_login(client, user, email.as_deref()).await?,
    };
    Ok((name, uid, email, row.get(3)))
}

/// Give a person with no login yet their login and uid ([`identity`]).
async fn assign_login(
    client: &impl GenericClient,
    user: Uuid,
    email: Option<&str>,
) -> Result<(String, i32)> {
    let base = base_login(email, user);
    for n in 1..=1000u32 {
        let candidate = if n == 1 {
            base.clone()
        } else {
            format!("{base}{n}")
        };
        if is_reserved(&candidate) {
            continue;
        }
        let assigned = match client
            .query_opt(
                "UPDATE users SET unix_name = $2, unix_uid = nextval('user_unix_uid')
                  WHERE id = $1 AND unix_name IS NULL
                    AND NOT EXISTS (SELECT 1 FROM users WHERE unix_name = $2)
                  RETURNING unix_name, unix_uid",
                &[&user, &candidate],
            )
            .await
        {
            Ok(row) => row,
            Err(err)
                if err.code().is_some_and(|code| {
                    code == &tokio_postgres::error::SqlState::UNIQUE_VIOLATION
                }) =>
            {
                None
            }
            Err(err) => return Err(err.into()),
        };
        if let Some(row) = assigned {
            return Ok((row.get(0), row.get(1)));
        }
        // Either the name is taken, or another request assigned this person
        // meanwhile: check before trying the next name.
        let row = client
            .query_one(
                "SELECT unix_name, unix_uid FROM users WHERE id = $1",
                &[&user],
            )
            .await?;
        if let (Some(name), Some(uid)) = (
            row.get::<_, Option<String>>(0),
            row.get::<_, Option<i32>>(1),
        ) {
            return Ok((name, uid));
        }
    }
    Err(crate::Error::Conflict(format!(
        "no free login name for {base}"
    )))
}

/// The people allowed `machine.ssh` on a machine: team members with an
/// explicit editor or owner grant on it. Mirrors [`crate::authz`].
pub const PROVISION_SQL: &str = "SELECT tm.user_id FROM team_members tm
      WHERE tm.team_id = $1
        AND EXISTS (SELECT 1 FROM machine_grants g
                         WHERE g.machine_id = $2 AND g.user_id = tm.user_id
                           AND g.role IN ('editor', 'owner'))";

/// Execution requires the whole machine to have completed the privilege cutover.
pub const ALLOWED_SQL: &str = "SELECT tm.user_id FROM team_members tm
      WHERE tm.team_id = $1
        AND EXISTS (SELECT 1 FROM machine_grants g
                         WHERE g.machine_id = $2 AND g.user_id = tm.user_id
                           AND g.role IN ('editor', 'owner'))
        AND NOT EXISTS (SELECT 1 FROM machine_accounts a
                         WHERE a.machine_id = $2 AND a.reprovision_required)";

pub fn require_unprivileged(quarantined: bool) -> Result<()> {
    if quarantined {
        return Err(crate::Error::Conflict(
            "machine accounts require explicit owner reprovisioning while stopped".into(),
        ));
    }
    Ok(())
}

/// The accounts a start of this machine writes, assigning identities and
/// recording a row for anyone new. Locks are recorded after the
/// host wrote them ([`written`]). The same few statements however many
/// people the team has; only a person with no login yet costs more.
pub async fn for_start(
    client: &impl GenericClient,
    team: Uuid,
    machine: Uuid,
    reprovision: bool,
) -> Result<Vec<(Uuid, Account)>> {
    let roster = client.query_one(
        &format!("SELECT ARRAY({PROVISION_SQL}),
                          EXISTS (SELECT 1 FROM machine_accounts WHERE machine_id=$2 AND reprovision_required)"),
        &[&team, &machine],
    ).await?;
    if !reprovision {
        require_unprivileged(roster.get(1))?;
    }
    let users: Vec<Uuid> = roster.get(0);
    client
        .execute(
            "INSERT INTO machine_accounts (machine_id, user_id)
             SELECT $1, u FROM unnest($2::uuid[]) AS u
             ON CONFLICT (machine_id, user_id) DO NOTHING",
            &[&machine, &users],
        )
        .await?;
    let rows = client
        .query(
            "SELECT a.user_id, u.unix_name, u.unix_uid, u.email
               FROM machine_accounts a JOIN users u ON u.id = a.user_id
              WHERE a.machine_id = $1 AND a.user_id = ANY($2)",
            &[&machine, &users],
        )
        .await?;
    let mut out = Vec::with_capacity(rows.len());
    for row in rows {
        let user: Uuid = row.get(0);
        let (name, uid) = match (
            row.get::<_, Option<String>>(1),
            row.get::<_, Option<i32>>(2),
        ) {
            (Some(name), Some(uid)) => (name, uid),
            _ => assign_login(client, user, row.get::<_, Option<String>>(3).as_deref()).await?,
        };
        out.push((user, Account { name, uid }));
    }
    out.sort_by(|a, b| a.1.name.cmp(&b.1.name));
    Ok(out)
}

/// A failed or unqualified start may have changed the disk. Only an explicit
/// stopped-machine owner rewrite can make that machine reachable again.
pub async fn quarantine(client: &impl GenericClient, machine: Uuid) -> Result<()> {
    client
        .execute(
            "UPDATE machine_accounts SET reprovision_required=true, last_written_at=NULL,
                locked_at=COALESCE(locked_at, clock_timestamp()) WHERE machine_id=$1",
            &[&machine],
        )
        .await?;
    Ok(())
}

/// After the host wrote `active` accounts: mark them written and unlocked,
/// and everyone else's account on the machine locked.
pub async fn written(client: &impl GenericClient, machine: Uuid, active: &[Uuid]) -> Result<()> {
    client
        .execute(
            "UPDATE machine_accounts
                SET last_written_at = clock_timestamp(),
                    locked_at = CASE WHEN user_id = ANY($2) AND NOT reprovision_required THEN NULL
                                     ELSE COALESCE(locked_at, clock_timestamp()) END
              WHERE machine_id = $1",
            &[&machine, &active],
        )
        .await?;
    Ok(())
}

/// Whether `user` has a live account on the machine as last written: the
/// precondition for a certificate to log in while it runs.
pub async fn has_live_account(
    client: &impl GenericClient,
    machine: Uuid,
    user: Uuid,
) -> Result<bool> {
    Ok(client
        .query_opt(
            "SELECT 1 FROM machine_accounts
              WHERE machine_id = $1 AND user_id = $2
                AND last_written_at IS NOT NULL AND locked_at IS NULL
                AND NOT EXISTS (SELECT 1 FROM machine_accounts q
                                 WHERE q.machine_id=$1 AND q.reprovision_required)",
            &[&machine, &user],
        )
        .await?
        .is_some())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn logins_come_from_the_email_and_avoid_reserved_names() {
        let id = Uuid::parse_str("0123456789abcdef0123456789abcdef").unwrap();
        assert_eq!(
            base_login(Some("Alice.Smith@example.test"), id),
            "alicesmith"
        );
        assert_eq!(base_login(Some("bob_k-9@example.test"), id), "bob_k-9");
        assert_eq!(base_login(Some("9lives@example.test"), id), "lives");
        assert_eq!(base_login(Some("root@example.test"), id), "u01234567");
        assert_eq!(base_login(Some("ubuntu@example.test"), id), "u01234567");
        assert_eq!(base_login(Some("@example.test"), id), "u01234567");
        assert_eq!(base_login(None, id), "u01234567");
        assert_eq!(
            base_login(Some(&format!("{}@x", "a".repeat(60))), id).len(),
            28
        );
    }

    #[test]
    fn workdirs_resolve_to_the_person_acting() {
        assert_eq!(resolve_workdir(None, "alice"), "/home/alice");
        assert_eq!(resolve_workdir(Some("~"), "alice"), "/home/alice");
        assert_eq!(resolve_workdir(Some("~/proj"), "alice"), "/home/alice/proj");
        assert_eq!(resolve_workdir(Some("/srv/app"), "alice"), "/srv/app");
    }
}
