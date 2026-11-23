//! Published apps (docs/plans/permanent-hosting.md): the records, and the names
//! they are served at. Serving is in `preview_proxy.rs`, which also serves previews.
//!
//! A preview is secret by construction. A route is public by intention: a name a
//! person can put in a message, with no console session and no expiry unless one
//! was asked for. So the name is checked, the row is read on every request, and the
//! machine's deletion takes the route with it.

use std::collections::HashMap;
use std::num::NonZeroU32;
use std::sync::{Arc, Mutex};
use std::time::Instant;

use serde::Serialize;
use uuid::Uuid;

use crate::db::GenericClient;
use crate::previews::is_token;
use crate::secret::{random_token, sha256_hex};
use crate::{Error, Result};

/// A capability's query parameter on a `link` route.
pub const LINK_PARAM: &str = "k";
/// The cookie a capability becomes, so the app's own links keep working.
pub const LINK_COOKIE: &str = "__Host-hearth-link";
pub const MAX_ROUTES_PER_MACHINE: i64 = 20;
pub const MAX_ROUTES_PER_TEAM: i64 = 200;
/// Names a published app may not take: they would read as Hearth's own.
const RESERVED: &[&str] = &[
    "www", "api", "admin", "console", "hearth", "preview", "login",
];

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Visibility {
    /// Anyone with the name.
    Public,
    /// Anyone with a capability link.
    Link,
}

impl Visibility {
    pub fn as_str(self) -> &'static str {
        match self {
            Visibility::Public => "public",
            Visibility::Link => "link",
        }
    }

    pub fn parse(text: &str) -> Option<Self> {
        match text {
            "public" => Some(Visibility::Public),
            "link" => Some(Visibility::Link),
            _ => None,
        }
    }
}

/// How many new upstream connections one app may open per minute, unless
/// `[hosting] new_connections_per_minute` says otherwise.
pub const DEFAULT_NEW_CONNECTIONS_PER_MINUTE: NonZeroU32 = NonZeroU32::new(30).unwrap();
/// The whole instance's budget, in apps' worth. Routes are only capped per team,
/// and what this protects, the audit chain, is shared by all of them.
const INSTANCE_APPS: f64 = 4.0;

/// New upstream connections published apps may open. Anyone on the internet can ask
/// for one, and each costs a host RPC, an `ssh` and permanent rows: a certificate and
/// its audit row, plus the tunnel's. Pooled connections cost nothing and are not
/// counted. A bucket holds a minute's worth, so a burst is served and then the rate
/// applies.
#[derive(Debug)]
pub struct ConnectionBudget {
    per_minute: f64,
    buckets: Mutex<Buckets>,
}

#[derive(Debug)]
struct Buckets {
    instance: Bucket,
    routes: HashMap<Uuid, Bucket>,
}

#[derive(Clone, Copy, Debug)]
struct Bucket {
    tokens: f64,
    at: Instant,
}

impl Bucket {
    /// This bucket at `now`, refilled at `capacity` per minute.
    fn at(self, now: Instant, capacity: f64) -> Self {
        let minutes = now.saturating_duration_since(self.at).as_secs_f64() / 60.0;
        Self {
            tokens: (self.tokens + minutes * capacity).min(capacity),
            at: now,
        }
    }
}

impl ConnectionBudget {
    #[must_use]
    pub fn new(per_minute: NonZeroU32, now: Instant) -> Self {
        let per_minute = f64::from(per_minute.get());
        Self {
            per_minute,
            buckets: Mutex::new(Buckets {
                instance: Bucket {
                    tokens: per_minute * INSTANCE_APPS,
                    at: now,
                },
                routes: HashMap::new(),
            }),
        }
    }

    /// Whether `route` may open one more connection at `now`, charging for it if so.
    pub fn take(&self, route: Uuid, now: Instant) -> bool {
        let capacity = self.per_minute;
        let mut buckets = self.buckets.lock().expect("lock poisoned");
        let instance = buckets.instance.at(now, capacity * INSTANCE_APPS);
        let bucket = buckets.routes.get(&route).map_or(
            Bucket {
                tokens: capacity,
                at: now,
            },
            |kept| kept.at(now, capacity),
        );
        // A full bucket is what a route with no entry gets, so keeping one is waste.
        buckets
            .routes
            .retain(|_, kept| kept.at(now, capacity).tokens < capacity);
        let allowed = instance.tokens >= 1.0 && bucket.tokens >= 1.0;
        let charge = if allowed { 1.0 } else { 0.0 };
        buckets.instance = Bucket {
            tokens: instance.tokens - charge,
            ..instance
        };
        buckets.routes.insert(
            route,
            Bucket {
                tokens: bucket.tokens - charge,
                ..bucket
            },
        );
        allowed
    }
}

/// Where apps are served: `<scheme>://<name>.<domain>/`.
#[derive(Clone, Debug)]
pub struct HostingSite {
    scheme: String,
    domain: String,
    console_host: String,
    budget: Arc<ConnectionBudget>,
}

impl HostingSite {
    /// This site with its own limit on new upstream connections.
    #[must_use]
    pub fn with_new_connections_per_minute(mut self, per_minute: NonZeroU32) -> Self {
        self.budget = Arc::new(ConnectionBudget::new(per_minute, Instant::now()));
        self
    }

    /// Whether `route` may open one more upstream connection now.
    #[must_use]
    pub fn may_connect(&self, route: Uuid) -> bool {
        self.budget.take(route, Instant::now())
    }

    /// The site for `[hosting] domain`. The console's host must not lie inside it,
    /// because a published app could then share a parent domain's cookies.
    ///
    /// # Errors
    ///
    /// `domain` is not a host name, or the console's host is inside it.
    pub fn new(domain: &str, public_url: &str) -> Result<Self> {
        let url =
            url::Url::parse(public_url).map_err(|e| Error::Invalid(format!("public_url: {e}")))?;
        let domain = domain.trim().trim_end_matches('.').to_ascii_lowercase();
        let name = domain.split(':').next().unwrap_or_default();
        let labels_ok = !name.is_empty()
            && name.contains('.')
            && name.split('.').all(|label| {
                !label.is_empty()
                    && label.len() <= 63
                    && !label.starts_with('-')
                    && !label.ends_with('-')
                    && label
                        .bytes()
                        .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
            });
        if !labels_ok {
            return Err(Error::Invalid(format!(
                "[hosting] domain {domain:?} is not a host name"
            )));
        }
        let console_host = match (url.host_str(), url.port()) {
            (Some(host), Some(port)) => format!("{}:{port}", host.to_ascii_lowercase()),
            (Some(host), None) => host.to_ascii_lowercase(),
            (None, _) => return Err(Error::Invalid("public_url has no host".into())),
        };
        // JavaScript on a published app can set a cookie for its parent domain, which
        // no proxy can scrub. So the apps' domain must not share one with the console.
        // Comparing the last two labels also refuses `a.co.uk` beside `b.co.uk`, which
        // errs on the safe side.
        let console_name = url.host_str().unwrap_or_default().to_ascii_lowercase();
        let parent = |host: &str| {
            let labels: Vec<&str> = host.rsplit('.').take(2).collect();
            labels.join(".")
        };
        if !name.ends_with("localhost") && parent(&console_name) == parent(name) {
            return Err(Error::Invalid(format!(
                "[hosting] domain {domain:?} shares a parent domain with the console, so a published app could set cookies the console reads. Use a separate domain, as github.io is to github.com"
            )));
        }
        if console_name == name || console_name.ends_with(&format!(".{name}")) {
            return Err(Error::Invalid(
                "public_url's host is inside [hosting] domain".into(),
            ));
        }
        let scheme = if url.scheme() == "http" {
            "http"
        } else {
            "https"
        };
        Ok(Self {
            scheme: scheme.to_string(),
            domain,
            console_host,
            budget: Arc::new(ConnectionBudget::new(
                DEFAULT_NEW_CONNECTIONS_PER_MINUTE,
                Instant::now(),
            )),
        })
    }

    pub fn url(&self, name: &str) -> String {
        format!("{}://{name}.{}/", self.scheme, self.domain)
    }

    pub fn host(&self, name: &str) -> String {
        format!("{name}.{}", self.domain)
    }

    pub fn scheme(&self) -> &str {
        &self.scheme
    }

    /// The route name a request's `Host` names: exactly one label before the
    /// domain, never the console and never a preview's token.
    pub fn name_of(&self, host: &str) -> Option<String> {
        let host = host.trim_end_matches('.').to_ascii_lowercase();
        if host == self.console_host {
            return None;
        }
        let name = host.strip_suffix(&self.domain)?.strip_suffix('.')?;
        check_name(name).ok().map(|()| name.to_owned())
    }
}

/// Whether `name` can be published.
///
/// # Errors
///
/// It is malformed, reserved, or shaped like a preview's token.
pub fn check_name(name: &str) -> std::result::Result<(), String> {
    let bytes = name.as_bytes();
    let shaped = !bytes.is_empty()
        && bytes.len() <= 40
        && bytes[0].is_ascii_lowercase()
        && bytes[bytes.len() - 1] != b'-'
        && bytes
            .iter()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || *b == b'-');
    if !shaped {
        return Err(format!(
            "{name:?} is not a usable name: use 1-40 of a-z, 0-9 and '-', starting with a letter"
        ));
    }
    if is_token(name) {
        return Err(format!(
            "{name:?} looks like a preview's token: choose another"
        ));
    }
    if RESERVED.contains(&name) {
        return Err(format!("{name:?} is reserved: choose another"));
    }
    Ok(())
}

#[derive(Clone, Debug, Serialize, PartialEq, Eq)]
pub struct Route {
    pub id: Uuid,
    pub name: String,
    pub team_id: Uuid,
    pub machine_id: Uuid,
    pub thread_id: Option<Uuid>,
    pub call_id: Option<String>,
    pub port: u16,
    pub owner_id: Uuid,
    pub visibility: Visibility,
    pub created_at_unix: i64,
    pub expires_at_unix: Option<i64>,
    pub revoked_at_unix: Option<i64>,
    /// Neither expired nor revoked when read.
    pub live: bool,
}

const COLUMNS: &str = "r.id, r.name, r.team_id, r.machine_id, r.thread_id, r.call_id, r.port,
     r.owner_id, r.visibility, extract(epoch FROM r.created_at)::bigint,
     extract(epoch FROM r.expires_at)::bigint, extract(epoch FROM r.revoked_at)::bigint,
     (r.revoked_at IS NULL AND (r.expires_at IS NULL OR r.expires_at > clock_timestamp()))";

fn from_row(row: &tokio_postgres::Row) -> Route {
    let port: i32 = row.get(6);
    let visibility: String = row.get(8);
    Route {
        id: row.get(0),
        name: row.get(1),
        team_id: row.get(2),
        machine_id: row.get(3),
        thread_id: row.get(4),
        call_id: row.get(5),
        port: u16::try_from(port).unwrap_or(0),
        owner_id: row.get(7),
        visibility: Visibility::parse(&visibility).unwrap_or(Visibility::Link),
        created_at_unix: row.get(9),
        expires_at_unix: row.get(10),
        revoked_at_unix: row.get(11),
        live: row.get(12),
    }
}

pub struct NewRoute<'a> {
    pub name: &'a str,
    pub team_id: Uuid,
    pub machine_id: Uuid,
    pub thread_id: Option<Uuid>,
    pub call_id: Option<&'a str>,
    pub port: u16,
    pub owner_id: Uuid,
    pub visibility: Visibility,
    pub expires_in_hours: Option<u32>,
}

/// Records a route. Call inside the transaction that journals it.
///
/// # Errors
///
/// `Conflict` when the name is taken or a limit is reached; the caller shows it.
pub async fn create(client: &impl GenericClient, new: &NewRoute<'_>) -> Result<Route> {
    check_name(new.name).map_err(Error::Conflict)?;
    // Counted and inserted under one lock per team, so two publishes cannot both
    // take the last place.
    client
        .execute(
            "SELECT pg_advisory_xact_lock(hashtextextended($1::text, 7))",
            &[&new.team_id.to_string()],
        )
        .await?;
    let counts = client
        .query_one(
            "SELECT count(*) FILTER (WHERE machine_id = $2), count(*)
               FROM hosting_routes WHERE team_id = $1 AND revoked_at IS NULL
                AND (expires_at IS NULL OR expires_at > clock_timestamp())",
            &[&new.team_id, &new.machine_id],
        )
        .await?;
    let (on_machine, on_team): (i64, i64) = (counts.get(0), counts.get(1));
    if on_machine >= MAX_ROUTES_PER_MACHINE {
        return Err(Error::Conflict(format!(
            "this machine already has {MAX_ROUTES_PER_MACHINE} published apps"
        )));
    }
    if on_team >= MAX_ROUTES_PER_TEAM {
        return Err(Error::Conflict(format!(
            "this team already has {MAX_ROUTES_PER_TEAM} published apps"
        )));
    }
    let hours = new.expires_in_hours.map(f64::from);
    let port = i32::from(new.port);
    let row = client
        .query_opt(
            &format!(
                "INSERT INTO hosting_routes AS r (id, name, team_id, machine_id, thread_id, call_id,
                     port, owner_id, visibility, expires_at)
                 VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9,
                     clock_timestamp() + make_interval(hours => $10::double precision::int))
                 ON CONFLICT (name) DO NOTHING
                 RETURNING {COLUMNS}"
            ),
            &[
                &Uuid::new_v4(),
                &new.name,
                &new.team_id,
                &new.machine_id,
                &new.thread_id,
                &new.call_id,
                &port,
                &new.owner_id,
                &new.visibility.as_str(),
                &hours,
            ],
        )
        .await?
        .ok_or_else(|| Error::Conflict(format!("the name {:?} is taken", new.name)))?;
    Ok(from_row(&row))
}

pub async fn by_name(client: &impl GenericClient, name: &str) -> Result<Option<Route>> {
    let row = client
        .query_opt(
            &format!("SELECT {COLUMNS} FROM hosting_routes r WHERE r.name = $1"),
            &[&name],
        )
        .await?;
    Ok(row.as_ref().map(from_row))
}

pub async fn get(client: &impl GenericClient, id: Uuid) -> Result<Option<Route>> {
    let row = client
        .query_opt(
            &format!("SELECT {COLUMNS} FROM hosting_routes r WHERE r.id = $1"),
            &[&id],
        )
        .await?;
    Ok(row.as_ref().map(from_row))
}

pub async fn by_call(
    client: &impl GenericClient,
    thread: Uuid,
    call: &str,
) -> Result<Option<Route>> {
    let row = client
        .query_opt(
            &format!(
                "SELECT {COLUMNS} FROM hosting_routes r WHERE r.thread_id = $1 AND r.call_id = $2"
            ),
            &[&thread, &call],
        )
        .await?;
    Ok(row.as_ref().map(from_row))
}

/// Routes still in force on a machine, newest first.
pub async fn live_on(client: &impl GenericClient, machine: Uuid) -> Result<Vec<Route>> {
    let rows = client
        .query(
            &format!(
                "SELECT {COLUMNS} FROM hosting_routes r
                  WHERE r.machine_id = $1 AND r.revoked_at IS NULL
                    AND (r.expires_at IS NULL OR r.expires_at > clock_timestamp())
                  ORDER BY r.created_at DESC"
            ),
            &[&machine],
        )
        .await?;
    Ok(rows.iter().map(from_row).collect())
}

/// Ends a route, if it was still in force. Its links end with it.
pub async fn revoke(client: &impl GenericClient, id: Uuid, by: Uuid) -> Result<Option<Route>> {
    let row = client
        .query_opt(
            &format!(
                "UPDATE hosting_routes r SET revoked_at = clock_timestamp(), revoked_by = $2
                  WHERE r.id = $1 AND r.revoked_at IS NULL
                  RETURNING {COLUMNS}"
            ),
            &[&id, &by],
        )
        .await?;
    Ok(row.as_ref().map(from_row))
}

/// Mints a capability for a `link` route. The secret is returned once and only
/// its hash is stored.
pub async fn mint_link(
    client: &impl GenericClient,
    route: Uuid,
    person: Option<Uuid>,
    lifetime_minutes: i32,
) -> Result<String> {
    let secret = random_token(32)?;
    client
        .execute(
            "DELETE FROM hosting_links WHERE route_id = $1 AND expires_at < clock_timestamp()",
            &[&route],
        )
        .await?;
    client
        .execute(
            "INSERT INTO hosting_links (id, route_id, hash, person_id, expires_at)
             VALUES ($1, $2, $3, $4, clock_timestamp() + make_interval(mins => $5))",
            &[
                &Uuid::new_v4(),
                &route,
                &sha256_hex(&secret),
                &person,
                &lifetime_minutes,
            ],
        )
        .await?;
    Ok(secret)
}

/// Whether `secret` is a live capability for this route.
pub async fn link_is_live(client: &impl GenericClient, route: Uuid, secret: &str) -> Result<bool> {
    let row = client
        .query_opt(
            "SELECT 1 FROM hosting_links
              WHERE route_id = $1 AND hash = $2 AND revoked_at IS NULL
                AND expires_at > clock_timestamp()",
            &[&route, &sha256_hex(secret)],
        )
        .await?;
    Ok(row.is_some())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn site() -> HostingSite {
        HostingSite::new("apps.example.net", "https://hearth.example.org").unwrap()
    }

    fn budget(per_minute: u32, now: Instant) -> ConnectionBudget {
        ConnectionBudget::new(NonZeroU32::new(per_minute).unwrap(), now)
    }

    #[test]
    fn a_route_gets_a_minutes_worth_at_once_then_the_rate() {
        let start = Instant::now();
        let budget = budget(2, start);
        let route = Uuid::new_v4();

        assert!(budget.take(route, start));
        assert!(budget.take(route, start));
        assert!(!budget.take(route, start), "the burst is spent");
        let half_a_minute = start + std::time::Duration::from_secs(30);
        assert!(budget.take(route, half_a_minute), "one came back");
        assert!(!budget.take(route, half_a_minute), "and only one");
    }

    #[test]
    fn one_route_spending_its_budget_leaves_another_routes_alone() {
        let start = Instant::now();
        let budget = budget(1, start);

        assert!(budget.take(Uuid::new_v4(), start));
        let spent = Uuid::new_v4();
        assert!(budget.take(spent, start));
        assert!(!budget.take(spent, start));
        assert!(budget.take(Uuid::new_v4(), start));
    }

    #[test]
    fn many_routes_together_cannot_pass_the_instances_budget() {
        let start = Instant::now();
        let budget = budget(1, start);

        let allowed = (0..100)
            .filter(|_| budget.take(Uuid::new_v4(), start))
            .count();

        assert_eq!(allowed as f64, INSTANCE_APPS);
    }

    #[test]
    fn a_refused_route_is_not_charged() {
        let start = Instant::now();
        let budget = budget(1, start);
        let route = Uuid::new_v4();
        assert!(budget.take(route, start));
        assert!(!budget.take(route, start));

        let later = start + std::time::Duration::from_secs(60);

        assert!(budget.take(route, later), "refusals did not eat the refill");
    }

    #[test]
    fn a_route_that_has_recovered_keeps_no_entry() {
        let start = Instant::now();
        let budget = budget(1, start);
        let idle = Uuid::new_v4();
        assert!(budget.take(idle, start));

        assert!(budget.take(Uuid::new_v4(), start + std::time::Duration::from_secs(60)));

        let buckets = budget.buckets.lock().unwrap();
        assert!(!buckets.routes.contains_key(&idle), "{buckets:?}");
    }

    #[test]
    fn a_route_name_is_one_label_before_the_domain() {
        let site = site();
        assert_eq!(
            site.name_of("nextcloud.apps.example.net").as_deref(),
            Some("nextcloud")
        );
        assert_eq!(
            site.name_of("NextCloud.Apps.Example.Net.").as_deref(),
            Some("nextcloud")
        );
        assert_eq!(site.name_of("a.b.apps.example.net"), None);
        assert_eq!(site.name_of("apps.example.net"), None);
        assert_eq!(site.name_of("nextcloudapps.example.net"), None);
        assert_eq!(site.name_of("hearth.example.org"), None);
    }

    #[test]
    fn a_name_that_reads_as_hearths_own_or_a_preview_is_refused() {
        assert!(check_name("nextcloud").is_ok());
        assert!(check_name("admin").is_err());
        assert!(check_name("Bad").is_err());
        assert!(check_name("-x").is_err());
        assert!(check_name("x-").is_err());
        assert!(
            check_name("abcdefghijklmnopqrstuvwxyz").is_err(),
            "26 base32 letters"
        );
    }

    #[test]
    fn the_console_cannot_share_a_parent_with_the_hosting_domain() {
        assert!(HostingSite::new("example.org", "https://hearth.example.org").is_err());
        assert!(HostingSite::new("hearth.example.org", "https://hearth.example.org").is_err());
        assert!(HostingSite::new("apps.example.org", "https://hearth.example.org").is_err());
        assert!(HostingSite::new("example.org", "https://hearth.example.org:8443").is_err());
        assert!(HostingSite::new("apps.localhost", "http://control.localhost").is_ok());
    }

    #[test]
    fn a_published_host_answers_for_no_preview_token() {
        let token = "abcdefghijklmnopqrstuvwxyz";
        assert_eq!(site().name_of(&format!("{token}.apps.example.net")), None);
    }
}
