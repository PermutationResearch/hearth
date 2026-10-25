//! One-use ownership challenges and personal wallet links, without spending keys.

use deadpool_postgres::Pool;
use serde::{Deserialize, Serialize};
use serde_json::json;
use uuid::Uuid;

use super::ProofVerifier;
use crate::audit::{self, Event, Outcome};
use crate::db::GenericClient;
use crate::principal::Principal;
use crate::{Error, Result};

/// Account whose ownership the signed-in person wants to prove.
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ChallengeRequest {
    pub address: String,
    pub chain_id: i64,
}

/// Expected personal ownership message; no signature is persisted.
#[derive(Debug, Serialize)]
pub struct WalletChallenge {
    pub id: Uuid,
    pub message: String,
    pub expires_at: i64,
}

/// Proof for a previously issued challenge, never an arbitrary client message.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct LinkRequest {
    pub challenge_id: Uuid,
    pub signature: String,
}

/// A verified ownership link, not a signing credential or payment allowance.
#[derive(Debug, Serialize)]
pub struct WalletLink {
    pub id: Uuid,
    pub address: String,
    pub chain_id: i64,
}

fn person(who: &Principal) -> Result<Uuid> {
    who.user_id()
        .ok_or_else(|| Error::Denied("wallet links need a signed-in person".into()))
}

/// Issue a five-minute nonce bound to origin, person, account and chain.
pub async fn challenge(
    pool: &Pool,
    who: &Principal,
    origin: &str,
    request: ChallengeRequest,
) -> Result<WalletChallenge> {
    let person = person(who)?;
    let address = request.address.to_ascii_lowercase();
    if address.len() != 42
        || !address.starts_with("0x")
        || !address[2..].bytes().all(|b| b.is_ascii_hexdigit())
        || !(1..=9_007_199_254_740_991).contains(&request.chain_id)
    {
        return Err(Error::Invalid(
            "an EVM account address and chain ID are required".into(),
        ));
    }
    let parsed = url::Url::parse(origin)
        .map_err(|_| Error::Invalid("invalid wallet proof origin".into()))?;
    if parsed.origin().ascii_serialization() != origin {
        return Err(Error::Invalid(
            "wallet proof requires an exact web origin".into(),
        ));
    }
    let client = pool.get().await?;
    let now: i64 = client
        .query_one(
            "SELECT floor(extract(epoch FROM clock_timestamp()))::bigint",
            &[],
        )
        .await?
        .get(0);
    let id = Uuid::new_v4();
    let expires_at = now + 300;
    let nonce = crate::secret::random_token(32)?;
    let message = format!(
        "Hearth wallet ownership\nOrigin: {origin}\nPerson: {person}\nWallet: {address}\nChain: eip155:{}\nNonce: {nonce}\nExpires: {expires_at}\n\nThis links your wallet to Hearth. It does not authorize spending.",
        request.chain_id
    );
    client.execute("INSERT INTO wallet_link_challenges(id,person_id,address,chain_id,message,expires_at) VALUES($1,$2,$3,$4,$5,$6)", &[&id,&person,&address,&request.chain_id,&message,&expires_at]).await?;
    Ok(WalletChallenge {
        id,
        message,
        expires_at,
    })
}

/// Verify the stored message, then consume it atomically before recording ownership.
pub async fn link(
    pool: &Pool,
    who: &Principal,
    verifier: &ProofVerifier,
    request: LinkRequest,
) -> Result<WalletLink> {
    let person = person(who)?;
    let row = {
        let client = pool.get().await?;
        client.query_opt("SELECT address,chain_id,message FROM wallet_link_challenges WHERE id=$1 AND person_id=$2 AND used_at IS NULL AND expires_at>extract(epoch FROM clock_timestamp())", &[&request.challenge_id,&person]).await?
            .ok_or_else(|| Error::Denied("wallet challenge is unavailable or expired".into()))?
    };
    // No pool connection is held while the subprocess verifies the public proof.
    let address: String = row.get(0);
    let chain_id: i64 = row.get(1);
    let message: String = row.get(2);
    if !verifier
        .verify(&address, &message, &request.signature)
        .await?
    {
        return Err(Error::Denied("wallet ownership proof was rejected".into()));
    }
    let mut client = pool.get().await?;
    let tx = client.transaction().await?;
    if tx.execute("UPDATE wallet_link_challenges SET used_at=clock_timestamp() WHERE id=$1 AND person_id=$2 AND used_at IS NULL AND expires_at>extract(epoch FROM clock_timestamp())", &[&request.challenge_id,&person]).await? != 1 {
        return Err(Error::Denied("wallet challenge was consumed or expired".into()));
    }
    let proposed = Uuid::new_v4();
    let id = tx.query_one("INSERT INTO wallet_links(id,person_id,address,chain_id) VALUES($1,$2,$3,$4) ON CONFLICT(person_id,address,chain_id) DO UPDATE SET unlinked_at=NULL RETURNING id", &[&proposed,&person,&address,&chain_id]).await?.get(0);
    audit::record(
        &tx,
        Event {
            actor: who,
            action: "wallet.link",
            outcome: Outcome::Ok,
            team: None,
            machine: None,
            host: None,
            detail: json!({"wallet":id,"chain_id":chain_id}),
        },
    )
    .await?;
    tx.commit().await?;
    Ok(WalletLink {
        id,
        address,
        chain_id,
    })
}

/// List only the caller's currently linked accounts.
pub async fn list(pool: &Pool, who: &Principal) -> Result<Vec<WalletLink>> {
    let person = person(who)?;
    let client = pool.get().await?;
    Ok(client.query("SELECT id,address,chain_id FROM wallet_links WHERE person_id=$1 AND unlinked_at IS NULL ORDER BY created_at,id", &[&person]).await?.into_iter().map(|row| WalletLink { id:row.get(0),address:row.get(1),chain_id:row.get(2) }).collect())
}

/// Unlink a personal account; separate spending authorizations are not changed here.
pub async fn unlink(pool: &Pool, who: &Principal, id: Uuid) -> Result<()> {
    let person = person(who)?;
    let mut client = pool.get().await?;
    let tx = client.transaction().await?;
    if tx.execute("UPDATE wallet_links SET unlinked_at=clock_timestamp() WHERE id=$1 AND person_id=$2 AND unlinked_at IS NULL", &[&id,&person]).await? != 1 {
        return Err(Error::NotFound("no active wallet link".into()));
    }
    audit::record(
        &tx,
        Event {
            actor: who,
            action: "wallet.unlink",
            outcome: Outcome::Ok,
            team: None,
            machine: None,
            host: None,
            detail: json!({"wallet":id}),
        },
    )
    .await?;
    tx.commit().await?;
    Ok(())
}
