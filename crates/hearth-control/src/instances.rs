//! Control-plane instances sharing one installation's database (migration
//! 29): the identity they must share, and who is serving.

use sha2::{Digest, Sha256};
use tokio_postgres::GenericClient;

use crate::{Error, Result};

/// An instance is counted as serving while it refreshed within this.
pub const LIVE_WINDOW_SECS: f64 = 60.0;

/// Refuse to serve with a user CA other than the installation's. Machines
/// trust only the CA they were created with, so certificates from an
/// instance with its own CA would be refused. The first instance records it.
pub async fn check_identity(client: &impl GenericClient, ca_public_key: &str) -> Result<()> {
    let ours = hex(&Sha256::digest(ca_public_key.trim().as_bytes()));
    client
        .execute(
            "INSERT INTO control_plane_identity (user_ca_sha256) VALUES ($1) ON CONFLICT DO NOTHING",
            &[&ours],
        )
        .await?;
    let recorded: String = client
        .query_one("SELECT user_ca_sha256 FROM control_plane_identity", &[])
        .await?
        .get(0);
    if recorded != ours {
        return Err(Error::Invalid(format!(
            "this instance's SSH user CA (sha256 {ours}) is not the installation's ({recorded}); \
             copy user_ca_ed25519 and user_ca_ed25519.pub from the state directory of a running \
             instance before starting this one"
        )));
    }
    Ok(())
}

/// Record that `id` is serving, and forget instances gone for a day.
pub async fn heartbeat(client: &impl GenericClient, id: &str, hostname: &str) -> Result<()> {
    client
        .execute(
            "INSERT INTO control_plane_instances (id, hostname, version) VALUES ($1, $2, $3)
             ON CONFLICT (id) DO UPDATE SET last_seen_at = clock_timestamp()",
            &[&id, &hostname, &env!("CARGO_PKG_VERSION")],
        )
        .await?;
    client
        .execute(
            "DELETE FROM control_plane_instances WHERE last_seen_at < clock_timestamp() - interval '1 day'",
            &[],
        )
        .await?;
    Ok(())
}

/// Instances that refreshed within [`LIVE_WINDOW_SECS`].
pub async fn live(client: &impl GenericClient) -> Result<i64> {
    Ok(client
        .query_one(
            "SELECT count(*) FROM control_plane_instances
              WHERE last_seen_at > clock_timestamp() - make_interval(secs => $1)",
            &[&LIVE_WINDOW_SECS],
        )
        .await?
        .get(0))
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}
