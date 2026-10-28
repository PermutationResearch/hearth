//! One claimed sync, end to end: fetch (control plane) → deliver a bundle
//! (quarantined) → merge with fleet integration → the grant's checks →
//! publish only at the recorded head. Nothing here asks a model anything.
use std::time::Duration;

use uuid::Uuid;

use super::SyncState::{self, *};
use super::fetch::Fetcher;
use super::store::{Claim, Evidence, UpstreamStore};
use crate::fleet::integration::{
    CommandResult, IntegrationExecutor, IntegrationTarget, Integrator, Proposal,
    PublicationOutcome, PublicationState, Verification, VerificationOutcome,
};
use crate::{Error, Result};

/// Re-prepare at most this many times when the branch moves before publication.
const PUBLISH_ROUNDS: usize = 3;
const UPLOAD_TIMEOUT: Duration = Duration::from_secs(300);

/// The person-bound home-machine IO a sync needs: fleet integration's fixed
/// scripts, and one that carries bundle bytes on stdin.
#[async_trait::async_trait]
pub trait Home: IntegrationExecutor + Clone {
    async fn execute_with_input(
        &self,
        script: &str,
        input: Vec<u8>,
        timeout: Duration,
    ) -> Result<CommandResult>;
}

#[async_trait::async_trait]
impl Home for crate::threads::HomeIntegrationExecutor {
    async fn execute_with_input(
        &self,
        script: &str,
        input: Vec<u8>,
        timeout: Duration,
    ) -> Result<CommandResult> {
        crate::threads::HomeIntegrationExecutor::execute_with_input(self, script, input, timeout)
            .await
    }
}

/// Writes stdin to `$FILE` only if its size and digest match; never replaces
/// a file. The integration environment (no hooks/config) is prepended.
const UPLOAD: &str = r#"
mkdir -p -- "$DIR"
[ ! -L "$DIR" ] || exit 42
if [ -e "$FILE" ]; then
  have=$(sha256sum -- "$FILE"); have=${have%% *}
  [ "$have" = "$SHA" ] || exit 43
  cat > /dev/null
  printf 'received\n'
  exit 0
fi
incoming=$(mktemp "$DIR/.incoming.XXXXXX")
trap 'rm -f -- "$incoming"' EXIT
cat > "$incoming"
[ "$(wc -c < "$incoming")" -eq "$BYTES" ] || exit 44
have=$(sha256sum -- "$incoming"); have=${have%% *}
[ "$have" = "$SHA" ] || exit 45
ln -- "$incoming" "$FILE"
printf 'received\n'
"#;
const ENVIRONMENT: &str = "set -euo pipefail\numask 077\nexport LC_ALL=C";

/// Run one claimed sync to a settled state and return it. A failure to
/// record a step (the lease was lost) is returned as an error: the sync is
/// then settled by lease expiry, never by this holder.
pub async fn run<H: Home>(
    store: &UpstreamStore,
    fetcher: &Fetcher,
    home: H,
    claim: &Claim,
) -> Result<SyncState> {
    let grant = &claim.grant;
    let mut evidence = Evidence {
        basis: grant.basis.clone(),
        ..Evidence::default()
    };
    // 1. Fetch: evidence only, retryable.
    let commit = match fetcher
        .fetch(grant.id, &grant.upstream_url, &grant.upstream_ref)
        .await
    {
        Ok(commit) => commit,
        Err(error) => {
            return settle(
                store,
                claim,
                Fetching,
                Failed,
                &format!("fetch: {error}"),
                &evidence,
            )
            .await;
        }
    };
    evidence.upstream_commit = Some(commit.clone());
    if grant.basis.as_deref() == Some(commit.as_str()) {
        return settle(
            store,
            claim,
            Fetching,
            UpToDate,
            "the branch already has this upstream commit",
            &evidence,
        )
        .await;
    }
    let integrator = match Integrator::new(
        home.clone(),
        IntegrationTarget {
            repository: grant.repository.clone(),
            target_ref: grant.target_ref.clone(),
            artifact_root: grant.artifact_root.clone(),
            author_name: "Hearth upstream sync".into(),
            author_email: format!("{}@hearth.invalid", grant.user.simple()),
        },
    ) {
        Ok(integrator) => integrator,
        Err(error) => {
            return settle(
                store,
                claim,
                Fetching,
                Failed,
                &error.to_string(),
                &evidence,
            )
            .await;
        }
    };
    match integrator.contains(&commit).await {
        Ok(true) => {
            return settle(
                store,
                claim,
                Fetching,
                UpToDate,
                "the branch already contains this upstream commit",
                &evidence,
            )
            .await;
        }
        Ok(false) => {}
        Err(error) => {
            return settle(
                store,
                claim,
                Fetching,
                Failed,
                &home_error("reading the branch", &error),
                &evidence,
            )
            .await;
        }
    }
    store.advance(claim, Fetching, Merging, &evidence).await?;

    // 2. Deliver: a digest-checked bundle into the artifact root.
    let bundle = match fetcher
        .bundle(grant.id, &commit, grant.basis.as_deref())
        .await
    {
        Ok(bundle) => bundle,
        Err(error) => {
            return settle(
                store,
                claim,
                Merging,
                Failed,
                &format!("bundle: {error}"),
                &evidence,
            )
            .await;
        }
    };
    evidence.bundle_sha256 = Some(bundle.sha256.clone());
    let incoming = format!("{}/incoming", grant.artifact_root.trim_end_matches('/'));
    let file = format!("{incoming}/{}-e{}.bundle", claim.sync.simple(), claim.epoch);
    let upload = format!(
        "{ENVIRONMENT}\nDIR={}\nFILE={}\nBYTES={}\nSHA={}\n{UPLOAD}",
        quote(&incoming),
        quote(&file),
        bundle.bytes.len(),
        quote(&bundle.sha256)
    );
    match home
        .execute_with_input(&upload, bundle.bytes, UPLOAD_TIMEOUT)
        .await
    {
        Ok(out) if out.status == Some(0) && out.stdout == b"received\n" => {}
        Ok(out) => {
            let detail = format!("bundle delivery was refused (status {:?})", out.status);
            return settle(store, claim, Merging, Failed, &detail, &evidence).await;
        }
        Err(error) => {
            return settle(
                store,
                claim,
                Merging,
                Failed,
                &home_error("bundle delivery", &error),
                &evidence,
            )
            .await;
        }
    }
    let proposal = Proposal {
        task: None,
        attempt: claim.sync,
        epoch: claim.epoch,
        base: grant.basis.clone().unwrap_or_else(|| commit.clone()),
        head: commit.clone(),
        allowed_paths: vec!["*".into()],
    };
    let receipt = match integrator
        .receive_bundle(&proposal, &file, &bundle.sha256)
        .await
    {
        Ok(receipt) => receipt,
        Err(error) => {
            return settle(
                store,
                claim,
                Merging,
                Failed,
                &home_error("bundle receipt", &error),
                &evidence,
            )
            .await;
        }
    };
    let message = format!("Merge upstream {} at {}", grant.upstream_ref, &commit[..12]);
    let verification = Verification {
        script: check_script(&grant.checks),
        timeout_secs: grant.check_timeout_secs,
    };

    // 3–5. Merge, check, publish at the recorded head; a moved head re-prepares.
    let mut state = Merging;
    for _ in 0..PUBLISH_ROUNDS {
        let candidate = match integrator
            .prepare_with_message(&proposal, &receipt, claim.epoch, &message)
            .await
        {
            Ok(candidate) => candidate,
            Err(error) => {
                let detail =
                    format!("the merge could not be prepared; nothing was published: {error}");
                return settle(store, claim, state, Conflict, &detail, &evidence).await;
            }
        };
        evidence.parent = Some(candidate.parent().to_owned());
        evidence.candidate = Some(candidate.commit().to_owned());
        store.advance(claim, state, Verifying, &evidence).await?;
        state = Verifying;
        let checked = match integrator.verify_outcome(candidate, &verification).await {
            Ok(VerificationOutcome::Verified(verified)) => verified,
            Ok(VerificationOutcome::Rejected(rejected)) => {
                evidence.verification_sha256 = Some(rejected.verification_sha256().to_owned());
                let detail = format!(
                    "the grant's checks failed; log kept at {}",
                    rejected.log_path()
                );
                return settle(store, claim, state, CheckFailed, &detail, &evidence).await;
            }
            Err(error) => {
                return settle(
                    store,
                    claim,
                    state,
                    Failed,
                    &home_error("verification", &error),
                    &evidence,
                )
                .await;
            }
        };
        evidence.verification_sha256 = Some(checked.verification_sha256().to_owned());
        if !store.grant_active(grant.id).await? {
            return settle(
                store,
                claim,
                state,
                Failed,
                "the grant was revoked before publication; nothing was published",
                &evidence,
            )
            .await;
        }
        store.advance(claim, state, Publishing, &evidence).await?;
        state = Publishing;
        // Observe before publishing, as fleet does. Publication itself refuses a
        // moved branch before its intent (exit 60); here a moved branch is
        // merged again from its new head instead.
        match integrator.reconcile(checked.candidate()).await {
            Ok(before) if before.state == PublicationState::TargetMoved => {
                store.advance(claim, state, Merging, &evidence).await?;
                state = Merging;
                continue;
            }
            Ok(before) if before.state == PublicationState::AlreadyPublished => {
                evidence.published_target = Some(before.observed_target.clone());
                let (to, detail) = if before.observed_target == checked.candidate().commit() {
                    (
                        Published,
                        "merged, checked and published (observed before sending)",
                    )
                } else {
                    (
                        Uncertain,
                        "the branch already contains this candidate at another head; reconcile before another sync",
                    )
                };
                return settle(store, claim, state, to, detail, &evidence).await;
            }
            Ok(_) => {}
            Err(error) => {
                let detail = format!(
                    "observing the branch before publication failed; nothing was published: {error}"
                );
                return settle(store, claim, state, Failed, &detail, &evidence).await;
            }
        }
        let sent = integrator.publish_outcome(&checked, claim.epoch).await;
        let publication = match sent {
            Ok(PublicationOutcome::Published(publication)) => publication,
            Ok(PublicationOutcome::Refused { exit_code }) => {
                let detail = format!(
                    "publication was refused before its intent (exit {exit_code}); nothing was published"
                );
                return settle(store, claim, state, Failed, &detail, &evidence).await;
            }
            // A lost reply: observe, never publish again.
            Err(_) => match integrator.reconcile(checked.candidate()).await {
                Ok(observed) => observed,
                Err(error) => {
                    let detail = format!("publication outcome unknown and not replayed: {error}");
                    return settle(store, claim, state, Uncertain, &detail, &evidence).await;
                }
            },
        };
        evidence.published_target = Some(publication.observed_target.clone());
        match publication.state {
            PublicationState::Published => {
                return settle(
                    store,
                    claim,
                    state,
                    Published,
                    "merged, checked and published",
                    &evidence,
                )
                .await;
            }
            PublicationState::AlreadyPublished
                if publication.observed_target == checked.candidate().commit() =>
            {
                return settle(
                    store,
                    claim,
                    state,
                    Published,
                    "merged, checked and published (observed)",
                    &evidence,
                )
                .await;
            }
            PublicationState::TargetMoved => {
                // The branch moved after verification: prepare again from it.
                evidence.published_target = None;
                store.advance(claim, state, Merging, &evidence).await?;
                state = Merging;
                continue;
            }
            PublicationState::AlreadyPublished | PublicationState::NotPublished => {
                let detail = "publication was not observed at the expected head; reconcile before another sync";
                return settle(store, claim, state, Uncertain, detail, &evidence).await;
            }
        }
    }
    let detail = "the branch moved during each of three verified merges; nothing was published";
    settle(store, claim, state, Failed, detail, &evidence).await
}

async fn settle(
    store: &UpstreamStore,
    claim: &Claim,
    from: SyncState,
    to: SyncState,
    detail: &str,
    evidence: &Evidence,
) -> Result<SyncState> {
    store.settle(claim, from, to, detail, evidence).await?;
    Ok(to)
}

/// Each check runs in its own subshell; the first failure fails them all.
fn check_script(checks: &[String]) -> String {
    let mut script = String::from("set -e\n");
    for check in checks {
        script.push_str("(\n");
        script.push_str(check);
        script.push_str("\n)\n");
    }
    script
}

fn home_error(stage: &str, error: &Error) -> String {
    match error {
        Error::Denied(why) => {
            format!("{stage}: the grant's person can no longer act on the machine: {why}")
        }
        other => format!("{stage}: {other}"),
    }
}

fn quote(value: &str) -> String {
    format!("'{}'", value.replace('\'', "'\\''"))
}

/// A stable owner id for this control-plane process's leases.
pub fn process_owner() -> Uuid {
    Uuid::new_v4()
}
