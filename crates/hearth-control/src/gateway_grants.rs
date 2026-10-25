//! Managed-session gateway grants. No Unix UID or request-header identity is accepted.
use crate::audit::{self, Event, Outcome};
use crate::db::GenericClient;
use crate::gateway_accounting::{AccountingScope, GatewayAccounting};
use crate::principal::Principal;
use crate::secret::sha256_hex;
use crate::threads::{SessionLease, SessionScope};
use crate::{Error, Result};
use deadpool_postgres::Pool;
use jsonwebtoken::{Algorithm, DecodingKey, EncodingKey, Header, Validation, decode, encode};
use serde::{Deserialize, Serialize};
use serde_json::json;
use std::path::Path;
use uuid::Uuid;

pub const GATEWAY_AUDIENCE: &str = "gateway";
pub const GATEWAY_ISSUER: &str = "hearth-native-gateway/v1";

/// Bearer credentials intentionally have no Debug or Serialize implementation.
pub struct IssuedGrant {
    token: String,
    jti: Uuid,
    expires_at_unix: i64,
}
impl IssuedGrant {
    pub fn token(&self) -> &str {
        &self.token
    }
    pub fn jti(&self) -> Uuid {
        self.jti
    }
    pub fn expires_at_unix(&self) -> i64 {
        self.expires_at_unix
    }
}

#[derive(Clone)]
pub struct GatewayGrants {
    pool: Pool,
    accounting: GatewayAccounting,
    signing: EncodingKey,
    verifying: DecodingKey,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Claims {
    iss: String,
    aud: String,
    sub: Uuid,
    team: Uuid,
    machine: Uuid,
    thread: Uuid,
    session: Uuid,
    run: Uuid,
    epoch: i64,
    model_route: String,
    iat: i64,
    nbf: i64,
    exp: i64,
    jti: Uuid,
}

impl Claims {
    fn matches(&self, scope: &SessionScope) -> bool {
        self.sub == scope.person
            && self.team == scope.team
            && self.machine == scope.machine
            && self.thread == scope.thread
            && self.session == scope.session
            && self.run == scope.run
            && self.epoch == scope.epoch
            && self.model_route == scope.model_route
    }
    fn digest(&self) -> Result<String> {
        Ok(sha256_hex(&serde_json::to_string(self)?))
    }
}

impl GatewayGrants {
    /// Explicit protected PEM paths only; no ambient discovery or key generation.
    pub fn from_pem_files(
        pool: Pool,
        accounting: GatewayAccounting,
        private: &Path,
        public: &Path,
    ) -> Result<Self> {
        let signing = EncodingKey::from_ed_pem(&protected_key(private, true)?)
            .map_err(|_| Error::Invalid("invalid Ed25519 signing PEM".into()))?;
        let verifying = DecodingKey::from_ed_pem(&protected_key(public, false)?)
            .map_err(|_| Error::Invalid("invalid Ed25519 verification PEM".into()))?;
        // Parsing two PEMs is insufficient: prove the configured public key
        // verifies this signing key, without recording either key or the probe.
        let probe = encode(
            &Header::new(Algorithm::EdDSA),
            &json!({"probe": 1}),
            &signing,
        )
        .map_err(|_| Error::Invalid("invalid gateway signing key".into()))?;
        let mut validation = Validation::new(Algorithm::EdDSA);
        validation.required_spec_claims.clear();
        validation.validate_exp = false;
        validation.validate_aud = false;
        decode::<serde_json::Value>(&probe, &verifying, &validation)
            .map_err(|_| Error::Invalid("gateway PEM key pair does not match".into()))?;
        Ok(Self {
            pool,
            accounting,
            signing,
            verifying,
        })
    }
    pub async fn mint(&self, lease: &SessionLease) -> Result<IssuedGrant> {
        let mut client = self.pool.get().await?;
        let tx = client.transaction().await?;
        let authorized = self
            .accounting
            .authorize_scope_in(&tx, lease, lease.scope().machine)
            .await?;
        let scope = authorized.scope();
        let now: i64 = tx
            .query_one(
                "SELECT floor(extract(epoch FROM clock_timestamp()))::bigint",
                &[],
            )
            .await?
            .get(0);
        let expiry = authorized.expires_at_unix().min(now + 300);
        if expiry <= now {
            return Err(Error::Denied(
                "provider lease has no remaining grant lifetime".into(),
            ));
        }
        let claims = Claims {
            iss: GATEWAY_ISSUER.into(),
            aud: GATEWAY_AUDIENCE.into(),
            sub: scope.person,
            team: scope.team,
            machine: scope.machine,
            thread: scope.thread,
            session: scope.session,
            run: scope.run,
            epoch: scope.epoch,
            model_route: scope.model_route.clone(),
            iat: now,
            nbf: now,
            exp: expiry,
            jti: Uuid::new_v4(),
        };
        let token = encode(&Header::new(Algorithm::EdDSA), &claims, &self.signing)
            .map_err(|_| Error::Internal("gateway grant signing failed".into()))?;
        tx.execute(
            "INSERT INTO native_gateway_grants(jti,session_id,claims_digest,issued_at,expires_at)
             VALUES($1,$2,$3,to_timestamp($4::bigint),to_timestamp($5::bigint))",
            &[
                &claims.jti,
                &claims.session,
                &claims.digest()?,
                &now,
                &expiry,
            ],
        )
        .await?;
        audit::record(
            &tx,
            Event {
                actor: &Principal::System,
                action: "gateway.grant.mint",
                outcome: Outcome::Ok,
                team: Some(scope.team),
                machine: Some(scope.machine),
                host: None,
                detail: json!({"jti":claims.jti,"person":scope.person,"thread":scope.thread,
                "session":scope.session,"run":scope.run,"epoch":scope.epoch,
                "model_route":scope.model_route,"expires_at_unix":expiry}),
            },
        )
        .await?;
        tx.commit().await?;
        Ok(IssuedGrant {
            token,
            jti: claims.jti,
            expires_at_unix: expiry,
        })
    }
    /// `ingress_machine` must come from Hearth's authenticated transport, never
    /// a JSON field, UID claim, HTTP header or SSH login asserted by the caller.
    pub async fn verify(&self, token: &str, ingress_machine: Uuid) -> Result<AccountingScope> {
        let rejected = || Error::Denied("gateway grant is invalid or no longer authorized".into());
        if token.is_empty() || token.len() > 16 * 1024 {
            return Err(rejected());
        }
        let mut validation = Validation::new(Algorithm::EdDSA);
        validation.algorithms = vec![Algorithm::EdDSA];
        validation.set_audience(&[GATEWAY_AUDIENCE]);
        validation.set_issuer(&[GATEWAY_ISSUER]);
        validation.set_required_spec_claims(&["exp", "nbf", "iss", "aud", "sub"]);
        validation.leeway = 0;
        validation.validate_nbf = true;
        let claims = decode::<Claims>(token, &self.verifying, &validation)
            .map_err(|_| rejected())?
            .claims;
        if claims.iss != GATEWAY_ISSUER
            || claims.aud != GATEWAY_AUDIENCE
            || claims.machine != ingress_machine
            || claims.iat < 0
            || claims.nbf != claims.iat
            || claims.exp <= claims.iat
            || claims
                .exp
                .checked_sub(claims.iat)
                .is_none_or(|span| span > 300)
        {
            return Err(rejected());
        }
        let mut client = self.pool.get().await?;
        let tx = client.transaction().await?;
        // Same thread -> session -> authorization lock order as reserve/mint.
        let authorized = self
            .accounting
            .authorize_verified_session_in(&tx, claims.session, ingress_machine)
            .await?;
        if !claims.matches(authorized.scope()) || claims.exp > authorized.expires_at_unix() {
            return Err(rejected());
        }
        // Share-lock the mint before checking revocation. The revoker takes an
        // exclusive lock on this same row, preventing a revocation-check race.
        // Both go through native_gateway_grant_lock: the serving role cannot
        // lock an append-only row itself (migration 49).
        let row = tx
            .query_opt(
                "SELECT session_id,claims_digest,
                    floor(extract(epoch FROM issued_at))::bigint AS issued,
                    floor(extract(epoch FROM expires_at))::bigint AS expiry
             FROM native_gateway_grant_lock($1, false)",
                &[&claims.jti],
            )
            .await?
            .ok_or_else(rejected)?;
        if row.get::<_, Uuid>("session_id") != claims.session
            || row.get::<_, String>("claims_digest") != claims.digest()?
            || row.get::<_, i64>("issued") != claims.iat
            || row.get::<_, i64>("expiry") != claims.exp
            || tx
                .query_opt(
                    "SELECT 1 FROM native_gateway_grant_revocations WHERE jti=$1",
                    &[&claims.jti],
                )
                .await?
                .is_some()
        {
            return Err(rejected());
        }
        // A SELECT projection can sample time before waiting for its SHARE lock.
        // Immutable claims and revocation are now checked under that lock; sample
        // the database clock in a separate statement before returning authority.
        let now: i64 = tx
            .query_one(
                "SELECT floor(extract(epoch FROM clock_timestamp()))::bigint",
                &[],
            )
            .await?
            .get(0);
        if claims.exp <= now || claims.iat > now {
            return Err(rejected());
        }
        let bound = authorized.bind_grant(claims.jti, claims.digest()?, claims.exp)?;
        tx.commit().await?;
        Ok(bound)
    }
    /// Internal system-only revocation API; no external administrative route.
    pub async fn revoke(&self, jti: Uuid, reason: &str) -> Result<()> {
        if reason.is_empty() || reason.len() > 2000 || reason.chars().any(char::is_control) {
            return Err(Error::Invalid(
                "gateway revocation needs a bounded printable reason".into(),
            ));
        }
        let mut client = self.pool.get().await?;
        let tx = client.transaction().await?;
        let row = tx
            .query_opt(
                "SELECT session_id FROM native_gateway_grant_lock($1, true)",
                &[&jti],
            )
            .await?
            .ok_or_else(|| Error::NotFound("gateway grant is not recorded".into()))?;
        let inserted = tx.execute(
            "INSERT INTO native_gateway_grant_revocations(jti,reason) VALUES($1,$2) ON CONFLICT(jti) DO NOTHING", &[&jti,&reason]
        ).await?;
        if inserted != 0 {
            let session: Uuid = row.get(0);
            let scope = tx
                .query_one(
                    "SELECT team_id,machine_id FROM provider_runtime_sessions WHERE id=$1",
                    &[&session],
                )
                .await?;
            audit::record(
                &tx,
                Event {
                    actor: &Principal::System,
                    action: "gateway.grant.revoke",
                    outcome: Outcome::Ok,
                    team: Some(scope.get(0)),
                    machine: Some(scope.get(1)),
                    host: None,
                    detail: json!({"jti":jti,"session":session,"reason":reason}),
                },
            )
            .await?;
        }
        tx.commit().await?;
        Ok(())
    }
}

#[cfg(target_os = "linux")]
pub(crate) fn protected_key(path: &Path, private: bool) -> Result<Vec<u8>> {
    use std::io::Read;
    use std::os::unix::fs::{MetadataExt, OpenOptionsExt};
    let invalid =
        || Error::Invalid("gateway PEM must be an explicit protected regular file".into());
    if !path.is_absolute()
        || path
            .components()
            .any(|part| matches!(part, std::path::Component::ParentDir))
    {
        return Err(invalid());
    }
    // /proc supplies kernel-owned effective process identity, never an ambient UID variable.
    let uid = std::fs::metadata("/proc/self")
        .map_err(|_| invalid())?
        .uid();
    let inspected = std::fs::symlink_metadata(path).map_err(|_| invalid())?;
    let parent =
        std::fs::symlink_metadata(path.parent().ok_or_else(invalid)?).map_err(|_| invalid())?;
    if !parent.is_dir() || (parent.uid() != 0 && parent.uid() != uid) || parent.mode() & 0o022 != 0
    {
        return Err(invalid());
    }
    // Linux UAPI flags O_NOFOLLOW|O_NONBLOCK: refuse symlink substitution and
    // avoid a blocking FIFO-open race. Metadata is rechecked on the actual FD.
    let mut file = std::fs::OpenOptions::new()
        .read(true)
        .custom_flags(0x20000 | 0x800)
        .open(path)
        .map_err(|_| invalid())?;
    let opened = file.metadata().map_err(|_| invalid())?;
    if !opened.is_file()
        || !inspected.is_file()
        || inspected.dev() != opened.dev()
        || inspected.ino() != opened.ino()
        || (opened.uid() != 0 && opened.uid() != uid)
        || (private && opened.mode() & 0o777 != 0o600)
        || (!private && opened.mode() & 0o022 != 0)
    {
        return Err(invalid());
    }
    let mut bytes = Vec::new();
    (&mut file)
        .take(16 * 1024 + 1)
        .read_to_end(&mut bytes)
        .map_err(|_| invalid())?;
    if bytes.is_empty() || bytes.len() > 16 * 1024 {
        return Err(invalid());
    }
    Ok(bytes)
}

#[cfg(not(target_os = "linux"))]
pub(crate) fn protected_key(_: &Path, _: bool) -> Result<Vec<u8>> {
    Err(Error::Invalid(
        "protected gateway key loading requires a qualified Linux process identity".into(),
    ))
}
