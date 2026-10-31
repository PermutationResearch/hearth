//! Port previews (docs/plans/machine-aware-tools.md, slice 3): what
//! `expose_port` opens, where it is served, and the records every request is
//! checked against.
//!
//! A preview is served only at `<token>.<domain>` ([`Site`]), never on the
//! console's own host: a dev server's pages run scripts, so they get an origin
//! of their own, and the console's cookie (host-only, sent to every port of
//! its host) never reaches them. A person enters a preview with a one-time
//! code the console mints for their console session ([`mint_entry`]); the
//! preview host turns it into a `__Host-` cookie for that preview alone
//! ([`open_session`]). Each request then needs the preview live (not expired,
//! not revoked), the console session live, and the person still allowed to
//! view the machine ([`find_session`] and the caller's authorization).

use serde::Serialize;
use uuid::Uuid;

use crate::db::GenericClient;
use crate::secret::{random_bytes, random_token, sha256_hex};
use crate::{Error, Result};

/// Longest and default life of a preview, in minutes.
pub const MAX_MINUTES: u32 = 480;
pub const DEFAULT_MINUTES: u32 = 60;
/// Live previews one machine may have at once.
pub const MAX_LIVE_PER_MACHINE: i64 = 20;
/// How long an entry code works.
const ENTRY_SECS: f64 = 60.0;
/// The cookie a preview host sets once a person enters.
pub const COOKIE: &str = "__Host-hearth-preview";
/// Paths the preview host answers itself; nothing under it reaches the guest.
pub const ENTER_PATH: &str = "/__hearth/enter";

/// Where previews are served: `<scheme>://<token>.<domain>/`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Site {
    scheme: &'static str,
    /// Lowercase, with the port when the operator gave one.
    domain: String,
    /// The console's own host (lowercase, with port): never a preview host.
    console_host: String,
}

impl Site {
    /// The preview site for `[preview] domain`, served with `public_url`'s
    /// scheme.
    ///
    /// # Errors
    ///
    /// `domain` is not a host name (with an optional port), the console's
    /// host lies inside it, or it is plain HTTP somewhere a browser would
    /// refuse the preview's `Secure` cookie (only `localhost` names are
    /// exempt).
    pub fn new(domain: &str, public_url: &str) -> Result<Site> {
        let url =
            url::Url::parse(public_url).map_err(|e| Error::Invalid(format!("public_url: {e}")))?;
        let scheme = match url.scheme() {
            "https" => "https",
            "http" => "http",
            other => {
                return Err(Error::Invalid(format!(
                    "public_url scheme {other} cannot serve previews"
                )));
            }
        };
        let domain = domain.trim().trim_end_matches('.').to_ascii_lowercase();
        let (name, port) = match domain.rsplit_once(':') {
            Some((name, port)) => (name, Some(port)),
            None => (domain.as_str(), None),
        };
        let labels_ok = !name.is_empty()
            && name.split('.').all(|label| {
                !label.is_empty()
                    && label.len() <= 63
                    && !label.starts_with('-')
                    && !label.ends_with('-')
                    && label
                        .bytes()
                        .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
            });
        let port_ok = port.is_none_or(|p| p.parse::<u16>().is_ok_and(|p| p > 0));
        if !labels_ok || !port_ok || name.len() > 200 {
            return Err(Error::Invalid(format!(
                "[preview] domain {domain:?} is not a host name with an optional port"
            )));
        }
        if scheme == "http" && name != "localhost" && !name.ends_with(".localhost") {
            return Err(Error::Invalid(
                "previews set a Secure cookie: serve them over https, or under localhost for development".into(),
            ));
        }
        let console_host = match (url.host_str(), url.port()) {
            (Some(host), Some(port)) => format!("{}:{port}", host.to_ascii_lowercase()),
            (Some(host), None) => host.to_ascii_lowercase(),
            (None, _) => return Err(Error::Invalid("public_url has no host".into())),
        };
        let site = Site {
            scheme,
            domain,
            console_host,
        };
        if site.token_in(&site.console_host).is_some() {
            return Err(Error::Invalid(
                "public_url's host is inside [preview] domain".into(),
            ));
        }
        Ok(site)
    }

    /// The URL people open for the preview `token`.
    pub fn url(&self, token: &str) -> String {
        format!("{}://{token}.{}/", self.scheme, self.domain)
    }

    /// The URL of `path` on the preview `token`'s host.
    pub fn url_of(&self, token: &str, path: &str) -> String {
        format!("{}://{token}.{}{path}", self.scheme, self.domain)
    }

    /// The preview a request's `Host` names, if it is a preview host: exactly
    /// one token label in front of the domain, case-insensitively.
    pub fn token_of(&self, host: &str) -> Option<String> {
        let host = host.trim_end_matches('.').to_ascii_lowercase();
        if host == self.console_host {
            return None;
        }
        self.token_in(&host)
    }

    /// The token label of a lowercase `host` under the domain, if it has
    /// exactly one.
    fn token_in(&self, host: &str) -> Option<String> {
        let token = host.strip_suffix(&self.domain)?.strip_suffix('.')?;
        is_token(token).then(|| token.to_owned())
    }

    pub fn scheme(&self) -> &str {
        self.scheme
    }
}

/// A preview token: 26 lowercase base32 letters.
pub fn is_token(token: &str) -> bool {
    token.len() == 26
        && token
            .bytes()
            .all(|b| matches!(b, b'a'..=b'z' | b'2'..=b'7'))
}

/// A new preview token from 128 bits of randomness.
fn new_token() -> Result<String> {
    const ALPHABET: &[u8; 32] = b"abcdefghijklmnopqrstuvwxyz234567";
    let bytes = random_bytes(16)?;
    let mut bits: u32 = 0;
    let mut held = 0;
    let mut token = String::with_capacity(26);
    for byte in bytes {
        bits = (bits << 8) | u32::from(byte);
        held += 8;
        while held >= 5 {
            held -= 5;
            token.push(ALPHABET[((bits >> held) & 31) as usize] as char);
        }
    }
    if held > 0 {
        token.push(ALPHABET[((bits << (5 - held)) & 31) as usize] as char);
    }
    Ok(token)
}

/// One preview, as recorded.
#[derive(Clone, Debug, Serialize, PartialEq, Eq)]
pub struct Preview {
    pub id: Uuid,
    pub token: String,
    pub team_id: Uuid,
    pub machine_id: Uuid,
    pub thread_id: Uuid,
    pub call_id: String,
    pub port: u16,
    pub started_by: Uuid,
    pub created_at_unix: i64,
    pub expires_at_unix: i64,
    pub revoked_at_unix: Option<i64>,
    /// Neither expired nor revoked when read.
    pub live: bool,
}

const COLUMNS: &str = "p.id, p.token, p.team_id, p.machine_id, p.thread_id, p.call_id, p.port,
     p.started_by, extract(epoch FROM p.created_at)::bigint,
     extract(epoch FROM p.expires_at)::bigint, extract(epoch FROM p.revoked_at)::bigint,
     (p.revoked_at IS NULL AND p.expires_at > clock_timestamp())";

fn from_row(row: &tokio_postgres::Row) -> Preview {
    let port: i32 = row.get(6);
    Preview {
        id: row.get(0),
        token: row.get(1),
        team_id: row.get(2),
        machine_id: row.get(3),
        thread_id: row.get(4),
        call_id: row.get(5),
        port: u16::try_from(port).expect("machine_previews.port is checked to 1..=65535"),
        started_by: row.get(7),
        created_at_unix: row.get(8),
        expires_at_unix: row.get(9),
        revoked_at_unix: row.get(10),
        live: row.get(11),
    }
}

/// What `expose_port` records.
#[derive(Clone, Debug)]
pub struct NewPreview<'a> {
    pub team_id: Uuid,
    pub machine_id: Uuid,
    pub thread_id: Uuid,
    pub call_id: &'a str,
    pub port: u16,
    pub started_by: Uuid,
    pub minutes: u32,
}

/// Record a preview. Call it in the transaction that journals it.
///
/// # Errors
///
/// `Conflict` when the machine already has [`MAX_LIVE_PER_MACHINE`] live
/// previews; database errors otherwise.
pub async fn create(client: &impl GenericClient, new: &NewPreview<'_>) -> Result<Preview> {
    let live: i64 = client
        .query_one(
            "SELECT count(*) FROM machine_previews
              WHERE machine_id = $1 AND revoked_at IS NULL AND expires_at > clock_timestamp()",
            &[&new.machine_id],
        )
        .await?
        .get(0);
    if live >= MAX_LIVE_PER_MACHINE {
        return Err(Error::Conflict(format!(
            "this machine already has {MAX_LIVE_PER_MACHINE} open previews; revoke one first"
        )));
    }
    let minutes = new.minutes.clamp(1, MAX_MINUTES);
    let row = client
        .query_one(
            &format!(
                "INSERT INTO machine_previews AS p
                    (id, token, team_id, machine_id, thread_id, call_id, port, started_by, expires_at)
                 VALUES ($1, $2, $3, $4, $5, $6, $7, $8,
                         clock_timestamp() + make_interval(mins => $9))
                 RETURNING {COLUMNS}"
            ),
            &[
                &Uuid::new_v4(),
                &new_token()?,
                &new.team_id,
                &new.machine_id,
                &new.thread_id,
                &new.call_id,
                &i32::from(new.port),
                &new.started_by,
                &(minutes as i32),
            ],
        )
        .await?;
    Ok(from_row(&row))
}

/// The preview a thread call made, if any.
pub async fn by_call(
    client: &impl GenericClient,
    thread: Uuid,
    call_id: &str,
) -> Result<Option<Preview>> {
    let row = client
        .query_opt(
            &format!(
                "SELECT {COLUMNS} FROM machine_previews p WHERE p.thread_id = $1 AND p.call_id = $2"
            ),
            &[&thread, &call_id],
        )
        .await?;
    Ok(row.as_ref().map(from_row))
}

pub async fn get(client: &impl GenericClient, id: Uuid) -> Result<Option<Preview>> {
    let row = client
        .query_opt(
            &format!("SELECT {COLUMNS} FROM machine_previews p WHERE p.id = $1"),
            &[&id],
        )
        .await?;
    Ok(row.as_ref().map(from_row))
}

pub async fn by_token(client: &impl GenericClient, token: &str) -> Result<Option<Preview>> {
    let row = client
        .query_opt(
            &format!("SELECT {COLUMNS} FROM machine_previews p WHERE p.token = $1"),
            &[&token],
        )
        .await?;
    Ok(row.as_ref().map(from_row))
}

/// A machine's live previews, newest first.
pub async fn live_on(client: &impl GenericClient, machine: Uuid) -> Result<Vec<Preview>> {
    let rows = client
        .query(
            &format!(
                "SELECT {COLUMNS} FROM machine_previews p
                  WHERE p.machine_id = $1 AND p.revoked_at IS NULL
                    AND p.expires_at > clock_timestamp()
                  ORDER BY p.created_at DESC"
            ),
            &[&machine],
        )
        .await?;
    Ok(rows.iter().map(from_row).collect())
}

/// End a live preview. `None` when it had already ended (expired or
/// revoked), so nothing changed.
pub async fn revoke(client: &impl GenericClient, id: Uuid, by: Uuid) -> Result<Option<Preview>> {
    let row = client
        .query_opt(
            &format!(
                "UPDATE machine_previews AS p SET revoked_at = clock_timestamp(), revoked_by = $2
                  WHERE p.id = $1 AND p.revoked_at IS NULL AND p.expires_at > clock_timestamp()
                  RETURNING {COLUMNS}"
            ),
            &[&id, &by],
        )
        .await?;
    Ok(row.as_ref().map(from_row))
}

/// A one-time code for the console session `session` to enter `preview`.
pub async fn mint_entry(
    client: &impl GenericClient,
    preview: Uuid,
    session: Uuid,
) -> Result<String> {
    let code = random_token(32)?;
    client
        .execute(
            "INSERT INTO preview_entries (code_sha256, preview_id, session_id, expires_at)
             VALUES ($1, $2, $3, clock_timestamp() + make_interval(secs => $4))",
            &[&sha256_hex(&code), &preview, &session, &ENTRY_SECS],
        )
        .await?;
    Ok(code)
}

/// Use an entry code on the preview host of `token`: once, before it
/// expires, for that preview only, while the preview is live. Returns the
/// console session it was minted for.
pub async fn redeem_entry(
    client: &impl GenericClient,
    token: &str,
    code: &str,
) -> Result<Option<(Uuid, Uuid)>> {
    let row = client
        .query_opt(
            "UPDATE preview_entries e SET used_at = clock_timestamp()
               FROM machine_previews p
              WHERE e.code_sha256 = $1 AND e.used_at IS NULL
                AND e.expires_at > clock_timestamp()
                AND p.id = e.preview_id AND p.token = $2
                AND p.revoked_at IS NULL AND p.expires_at > clock_timestamp()
              RETURNING e.preview_id, e.session_id",
            &[&sha256_hex(code), &token],
        )
        .await?;
    Ok(row.map(|r| (r.get(0), r.get(1))))
}

/// The value of a new preview cookie for `session` on `preview`.
pub async fn open_session(
    client: &impl GenericClient,
    preview: Uuid,
    session: Uuid,
) -> Result<String> {
    let value = random_token(32)?;
    client
        .execute(
            "INSERT INTO preview_sessions (token_sha256, preview_id, session_id) VALUES ($1, $2, $3)",
            &[&sha256_hex(&value), &preview, &session],
        )
        .await?;
    Ok(value)
}

/// What a request on the preview host of `token` carrying the preview
/// cookie `value` stands for: the preview and the console session, when
/// both are live and the cookie belongs to that preview. Whether the person
/// may still view the machine is the caller's check.
pub async fn find_session(
    client: &impl GenericClient,
    token: &str,
    value: &str,
) -> Result<Option<(Preview, Uuid)>> {
    let row = client
        .query_opt(
            &format!(
                "SELECT {COLUMNS}, s.id
                   FROM preview_sessions ps
                   JOIN machine_previews p ON p.id = ps.preview_id
                   JOIN sessions s ON s.id = ps.session_id
                  WHERE ps.token_sha256 = $1 AND p.token = $2
                    AND p.revoked_at IS NULL AND p.expires_at > clock_timestamp()
                    AND s.revoked_at IS NULL AND s.expires_at > clock_timestamp()"
            ),
            &[&sha256_hex(value), &token],
        )
        .await?;
    Ok(row.map(|r| (from_row(&r), r.get(12))))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tokens_are_one_dns_label_of_base32() {
        for _ in 0..50 {
            let token = new_token().unwrap();
            assert!(is_token(&token), "{token}");
        }
        assert!(!is_token("ABCDEFGHIJKLMNOPQRSTUVWXYZ"));
        assert!(!is_token("abc"));
    }

    #[test]
    fn a_site_names_only_one_label_in_front_of_its_domain() {
        let site = Site::new("Preview.Example.org", "https://hearth.example.org").unwrap();
        let token = "abcdefghijklmnopqrstuvwxyz";
        assert_eq!(
            site.url(token),
            format!("https://{token}.preview.example.org/")
        );
        assert_eq!(
            site.token_of(&format!("{}.PREVIEW.example.org", token.to_uppercase())),
            Some(token.to_owned())
        );
        assert_eq!(
            site.token_of(&format!("x.{token}.preview.example.org")),
            None
        );
        assert_eq!(site.token_of("preview.example.org"), None);
        assert_eq!(site.token_of("hearth.example.org"), None);
        assert_eq!(
            site.token_of(&format!("{token}.preview.example.org.evil")),
            None
        );
        assert_eq!(site.token_of(&format!("{token}preview.example.org")), None);
    }

    #[test]
    fn a_site_keeps_its_port_and_refuses_what_a_browser_would() {
        let site = Site::new("preview.localhost:8080", "http://127.0.0.1:8080").unwrap();
        let token = "abcdefghijklmnopqrstuvwxyz";
        assert_eq!(
            site.token_of(&format!("{token}.preview.localhost:8080")),
            Some(token.into())
        );
        assert_eq!(
            site.token_of(&format!("{token}.preview.localhost:9090")),
            None
        );
        assert!(Site::new("preview.example.org", "http://hearth.example.org").is_err());
        assert!(Site::new("bad_label.example.org", "https://h.example.org").is_err());
        assert!(Site::new("example.org:99999", "https://h.example.org").is_err());
        assert!(Site::new("example.org", &format!("https://{token}.example.org")).is_err());
    }
}
