//! Proposal collection and publication inside an authorized home-machine
//! execution context. This module never spawns a local production process.
//!
//! The coordinator supplies live authorization/epoch checks and persists each
//! stage in PostgreSQL. The executor must enforce person identity, cancellation,
//! output bounds and process joining; a transport timeout is an uncertain effect.
use std::time::Duration;

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use uuid::Uuid;

use crate::{Error, Result};

#[path = "integration_recovery.rs"]
mod recovery;
#[path = "integration_scripts.rs"]
mod scripts;

const GIT_TIMEOUT: Duration = Duration::from_secs(120);
const MAX_OUTPUT: usize = 1_048_576;
const PUBLICATION_STAGE: &str = "publication (target moved, dirty, or uncertain)";
const FLEET_MERGE_MESSAGE: &str = "Integrate Hearth fleet proposal";

#[derive(Debug)]
pub struct CommandResult {
    pub status: Option<i32>,
    pub stdout: Vec<u8>,
    pub stderr: Vec<u8>,
}

#[async_trait::async_trait]
pub trait IntegrationExecutor: Send + Sync {
    /// Execute the fixed integration script as the admitted initiating person.
    /// Implementations must own/join descendants and report ambiguous exits as
    /// errors; they must never convert a lost reply into a successful result.
    async fn execute(&self, script: &str, timeout: Duration) -> Result<CommandResult>;
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct IntegrationTarget {
    pub repository: String,
    pub target_ref: String,
    /// Durable home-machine storage, outside the worker and source checkout.
    pub artifact_root: String,
    pub author_name: String,
    pub author_email: String,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct Proposal {
    /// Fleet task identity; standalone review proposals have no task row.
    pub task: Option<i64>,
    pub attempt: Uuid,
    pub epoch: i64,
    pub base: String,
    pub head: String,
    /// Normalized repository-relative files/directories, or `*` for the repository.
    /// Uses the scheduler resource-reservation scope contract.
    pub allowed_paths: Vec<String>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct ArtifactReceipt {
    pub attempt: Uuid,
    pub epoch: i64,
    pub manifest_sha256: String,
    pub bundle_sha256: String,
    pub bundle_bytes: u64,
    pub bundle_path: String,
    pub receipt_path: String,
}

/// Admitted candidates cannot be manufactured from untrusted JSON.
///
/// ```compile_fail
/// use hearth_control::fleet::integration::Candidate;
/// let _: Candidate = serde_json::from_str("{}").unwrap();
/// ```
#[derive(Clone, Debug, Serialize)]
pub struct Candidate {
    proposal: Proposal,
    parent: String,
    commit: String,
    tree: String,
    workdir: String,
    artifact_dir: String,
    manifest_sha256: String,
    bundle_sha256: String,
}

impl Candidate {
    pub fn proposal(&self) -> &Proposal {
        &self.proposal
    }
    pub fn parent(&self) -> &str {
        &self.parent
    }
    pub fn commit(&self) -> &str {
        &self.commit
    }
    pub fn tree(&self) -> &str {
        &self.tree
    }
    pub fn workdir(&self) -> &str {
        &self.workdir
    }
    pub fn intent_path(&self) -> String {
        format!("{}/publication-{}.json", self.artifact_dir, self.commit)
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Verification {
    /// An authorized repository check, executed only in the isolated candidate.
    pub script: String,
    pub timeout_secs: u64,
}

/// Successful verification is a sealed stage, not a deserializable claim.
///
/// ```compile_fail
/// use hearth_control::fleet::integration::VerifiedCandidate;
/// let _: VerifiedCandidate = serde_json::from_str("{}").unwrap();
/// ```
#[derive(Clone, Debug, Serialize)]
pub struct VerifiedCandidate {
    candidate: Candidate,
    verification_sha256: String,
    log_sha256: String,
    log_path: String,
}

impl VerifiedCandidate {
    pub fn candidate(&self) -> &Candidate {
        &self.candidate
    }
    pub fn verification_sha256(&self) -> &str {
        &self.verification_sha256
    }
    pub fn log_sha256(&self) -> &str {
        &self.log_sha256
    }
    pub fn log_path(&self) -> &str {
        &self.log_path
    }
}

/// Only the fixed verification wrapper can attest a completed failing check.
#[derive(Clone, Debug, Serialize)]
pub struct RejectedCandidate {
    candidate: Candidate,
    verification_sha256: String,
    log_path: String,
}
impl RejectedCandidate {
    pub fn candidate(&self) -> &Candidate {
        &self.candidate
    }
    pub fn verification_sha256(&self) -> &str {
        &self.verification_sha256
    }
    pub fn log_path(&self) -> &str {
        &self.log_path
    }
}
#[derive(Clone, Debug, Serialize)]
pub enum VerificationOutcome {
    Verified(VerifiedCandidate),
    Rejected(RejectedCandidate),
}

#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum PublicationState {
    Published,
    AlreadyPublished,
    NotPublished,
    TargetMoved,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Publication {
    pub state: PublicationState,
    pub expected_parent: String,
    pub candidate: String,
    pub observed_target: String,
    pub intent_path: String,
}

/// A joined fixed publication command can prove refusal before its write intent.
/// Refusal describes this invocation; it does not reconcile an earlier attempt.
#[derive(Clone, Debug, Serialize)]
pub enum PublicationOutcome {
    Published(Publication),
    Refused { exit_code: i32 },
}

pub struct Integrator<E> {
    executor: E,
    target: IntegrationTarget,
}

impl<E: IntegrationExecutor> Integrator<E> {
    pub fn new(executor: E, target: IntegrationTarget) -> Result<Self> {
        absolute(&target.repository)?;
        absolute(&target.artifact_root)?;
        if target.artifact_root == target.repository
            || target
                .artifact_root
                .starts_with(&format!("{}/", target.repository.trim_end_matches('/')))
        {
            return Err(Error::Invalid(
                "fleet artifacts must be outside the source checkout".into(),
            ));
        }
        if !target.target_ref.starts_with("refs/heads/")
            || target.target_ref.contains(['\n', '\r', '\0'])
            || target.target_ref.len() > 256
        {
            return Err(Error::Invalid(
                "integration requires a fully qualified branch ref".into(),
            ));
        }
        for text in [&target.author_name, &target.author_email] {
            if text.is_empty() || text.len() > 200 || text.contains(['\n', '\r', '\0', '<', '>']) {
                return Err(Error::Invalid(
                    "integration requires an explicit person Git identity".into(),
                ));
            }
        }
        Ok(Self { executor, target })
    }

    pub async fn receive_bundle(
        &self,
        proposal: &Proposal,
        source_path: &str,
        expected_sha256: &str,
    ) -> Result<ArtifactReceipt> {
        validate_proposal(proposal)?;
        absolute(source_path)?;
        digest(expected_sha256)?;
        let artifact_dir = self.artifact_dir(proposal);
        let bundle_path = format!("{artifact_dir}/proposal.bundle");
        let body = format!(
            "{}\nDIR={}\nSOURCE={}\nEXPECTED={}\n{}",
            scripts::ENVIRONMENT,
            quote(&artifact_dir),
            quote(source_path),
            quote(expected_sha256),
            scripts::RECEIVE,
        );
        let out = self.run(&body, GIT_TIMEOUT, "artifact receipt").await?;
        let fields: Vec<&str> = out.trim().split(' ').collect();
        if fields.len() != 2 || fields[0] != expected_sha256 {
            return Err(Error::Host(
                "artifact receipt returned invalid integrity evidence".into(),
            ));
        }
        let bytes = fields[1]
            .parse::<u64>()
            .map_err(|_| Error::Host("invalid bundle size".into()))?;
        if bytes == 0 {
            return Err(Error::Invalid("empty proposal bundle".into()));
        }
        let receipt = ArtifactReceipt {
            attempt: proposal.attempt,
            epoch: proposal.epoch,
            manifest_sha256: manifest_digest(proposal)?,
            bundle_sha256: expected_sha256.into(),
            bundle_bytes: bytes,
            bundle_path,
            receipt_path: format!("{artifact_dir}/receipt.json"),
        };
        let metadata = serde_json::to_string(&receipt)?;
        let record = format!(
            "{}\nDIR={}\nFILE={}\nBODY={}\n{}",
            scripts::ENVIRONMENT,
            quote(&artifact_dir),
            quote(&receipt.receipt_path),
            quote(&metadata),
            scripts::WRITE_RECORD,
        );
        self.run(&record, GIT_TIMEOUT, "persist artifact receipt")
            .await?;
        Ok(receipt)
    }

    /// Whether `commit` is already reachable from the target ref. Reads only.
    /// A commit the repository does not have is not contained.
    pub async fn contains(&self, commit: &str) -> Result<bool> {
        oid(commit)?;
        let script = format!(
            "{}\nREPO={}\nREF={}\nCOMMIT={}\n{}\n{}",
            scripts::ENVIRONMENT,
            quote(&self.target.repository),
            quote(&self.target.target_ref),
            quote(commit),
            scripts::VIEW,
            scripts::CONTAINS,
        );
        match self
            .run(&script, GIT_TIMEOUT, "target containment")
            .await?
            .trim()
        {
            "contained" => Ok(true),
            "absent" => Ok(false),
            _ => Err(Error::Host("invalid containment evidence".into())),
        }
    }

    /// The files `commit` conflicts with the target in. Reads only, and empty when
    /// it merges cleanly, so a refused `prepare` can name them.
    pub async fn conflicting_paths(&self, commit: &str) -> Result<Vec<String>> {
        oid(commit)?;
        let script = format!(
            "{}\nREPO={}\nREF={}\nCOMMIT={}\n{}\n{}",
            scripts::ENVIRONMENT,
            quote(&self.target.repository),
            quote(&self.target.target_ref),
            quote(commit),
            scripts::VIEW,
            scripts::CONFLICTS,
        );
        let out = self.run(&script, GIT_TIMEOUT, "conflict listing").await?;
        Ok(out.lines().map(str::to_owned).collect())
    }

    pub async fn prepare(
        &self,
        proposal: &Proposal,
        receipt: &ArtifactReceipt,
        current_epoch: i64,
    ) -> Result<Candidate> {
        self.prepare_with_message(proposal, receipt, current_epoch, FLEET_MERGE_MESSAGE)
            .await
    }

    /// As [`Self::prepare`], naming the merge commit with a one-line `message`
    /// (upstream sync says which upstream commit it merges).
    pub async fn prepare_with_message(
        &self,
        proposal: &Proposal,
        receipt: &ArtifactReceipt,
        current_epoch: i64,
        message: &str,
    ) -> Result<Candidate> {
        if message.is_empty() || message.len() > 200 || message.chars().any(char::is_control) {
            return Err(Error::Invalid(
                "a merge message is one line of at most 200 characters".into(),
            ));
        }
        self.check_epoch(proposal, current_epoch)?;
        self.check_receipt(proposal, receipt)?;
        // Inspection imports into private object storage. Only the scope and
        // ancestry checks below authorize PREPARE's receipt-bound promotion.
        let inspect = format!("{}\n{}", self.context(proposal, receipt)?, scripts::INSPECT);
        let result = self.executor.execute(&inspect, GIT_TIMEOUT).await?;
        checked(&result, "proposal inspection")?;
        let mut fields = result.stdout.split(|b| *b == 0);
        let parent = std::str::from_utf8(fields.next().unwrap_or_default())
            .map_err(|_| Error::Host("invalid target commit encoding".into()))?
            .trim()
            .to_owned();
        oid(&parent)?;
        for path in fields.filter(|p| !p.is_empty()) {
            let path = std::str::from_utf8(path)
                .map_err(|_| Error::Invalid("non-UTF8 proposal path is unsupported".into()))?;
            if !proposal.allowed_paths.iter().any(|scope| {
                scope == "*" || path == scope || path.starts_with(&format!("{scope}/"))
            }) {
                return Err(Error::Conflict(format!(
                    "proposal changes a path outside its declared scope: {}",
                    path.escape_default()
                )));
            }
        }
        let artifact_dir = self.artifact_dir(proposal);
        let workdir = format!("{artifact_dir}/candidate-{parent}");
        let prepare = format!(
            "{}\nPARENT={}\nCANDIDATE={}\nAUTHOR_NAME={}\nAUTHOR_EMAIL={}\nMESSAGE={}\n{}",
            self.context(proposal, receipt)?,
            quote(&parent),
            quote(&workdir),
            quote(&self.target.author_name),
            quote(&self.target.author_email),
            quote(message),
            scripts::PREPARE,
        );
        let out = self
            .run(
                &prepare,
                GIT_TIMEOUT,
                "merge candidate (conflicts publish nothing)",
            )
            .await?;
        let values: Vec<&str> = out.trim().split(' ').collect();
        if values.len() != 2 {
            return Err(Error::Host("invalid merge candidate evidence".into()));
        }
        oid(values[0])?;
        oid(values[1])?;
        let candidate = Candidate {
            proposal: proposal.clone(),
            parent,
            commit: values[0].into(),
            tree: values[1].into(),
            workdir,
            artifact_dir: artifact_dir.clone(),
            manifest_sha256: receipt.manifest_sha256.clone(),
            bundle_sha256: receipt.bundle_sha256.clone(),
        };
        let record = format!(
            "{}\nDIR={}\nFILE={}\nBODY={}\n{}",
            scripts::ENVIRONMENT,
            quote(&artifact_dir),
            quote(&format!(
                "{artifact_dir}/candidate-{}.json",
                candidate.parent
            )),
            quote(&serde_json::to_string(&candidate)?),
            scripts::WRITE_RECORD
        );
        self.run(&record, GIT_TIMEOUT, "persist merge candidate")
            .await?;
        Ok(candidate)
    }

    pub async fn verify_outcome(
        &self,
        candidate: Candidate,
        verification: &Verification,
    ) -> Result<VerificationOutcome> {
        self.check_candidate(&candidate)?;
        if verification.script.trim().is_empty()
            || verification.script.len() > 65_536
            || !(1..=3600).contains(&verification.timeout_secs)
        {
            return Err(Error::Invalid(
                "verification needs a command and a 1..=3600 second deadline".into(),
            ));
        }
        let verification_sha256 = hex_digest(verification.script.as_bytes());
        let log_path = format!(
            "{}/verification-{}-{}.log",
            candidate.artifact_dir, candidate.commit, verification_sha256
        );
        let script = format!(
            "{}\nCANDIDATE={}\nCOMMIT={}\nLOG={}\nVERIFY={}\n{}\n{}",
            scripts::ENVIRONMENT,
            quote(&candidate.workdir),
            quote(&candidate.commit),
            quote(&log_path),
            quote(&verification.script),
            scripts::CANDIDATE_VIEW,
            scripts::VERIFY
        );
        let result = self
            .executor
            .execute(&script, Duration::from_secs(verification.timeout_secs + 10))
            .await?;
        // Exit 52 belongs exclusively to the fixed wrapper after it has joined
        // the check and synced its private log. Other exits, loss and truncation
        // cannot prove rejection and must retain uncertain ownership.
        if result.stdout.len() > MAX_OUTPUT || result.stderr.len() > MAX_OUTPUT {
            return Err(Error::Host(
                "candidate verification: output exceeded its bound".into(),
            ));
        }
        if result.status == Some(52) {
            return Ok(VerificationOutcome::Rejected(RejectedCandidate {
                candidate,
                verification_sha256,
                log_path,
            }));
        }
        checked(&result, "candidate verification")?;
        let out = String::from_utf8(result.stdout)
            .map_err(|_| Error::Host("candidate verification: invalid result encoding".into()))?;
        let log_sha256 = out.trim().to_owned();
        digest(&log_sha256)?;
        let verified = VerifiedCandidate {
            candidate,
            verification_sha256,
            log_sha256,
            log_path,
        };
        let record = format!(
            "{}\nDIR={}\nFILE={}\nBODY={}\n{}",
            scripts::ENVIRONMENT,
            quote(&verified.candidate.artifact_dir),
            quote(&format!(
                "{}/verified-{}-{}.json",
                verified.candidate.artifact_dir,
                verified.candidate.commit,
                verified.verification_sha256
            )),
            quote(&serde_json::to_string(&verified)?),
            scripts::WRITE_RECORD
        );
        self.run(&record, GIT_TIMEOUT, "persist verification receipt")
            .await?;
        Ok(VerificationOutcome::Verified(verified))
    }

    /// Compatibility seam for callers that only consume successful checks.
    pub async fn verify(
        &self,
        candidate: Candidate,
        verification: &Verification,
    ) -> Result<VerifiedCandidate> {
        match self.verify_outcome(candidate, verification).await? {
            VerificationOutcome::Verified(verified) => Ok(verified),
            VerificationOutcome::Rejected(_) => Err(Error::Conflict(
                "candidate verification check failed; inspect retained evidence".into(),
            )),
        }
    }

    pub async fn publish(
        &self,
        verified: &VerifiedCandidate,
        current_epoch: i64,
    ) -> Result<Publication> {
        match self.publish_outcome(verified, current_epoch).await? {
            PublicationOutcome::Published(publication) => Ok(publication),
            PublicationOutcome::Refused { exit_code } => Err(Error::Conflict(format!(
                "{PUBLICATION_STAGE} failed (status {:?}); inspect retained evidence",
                Some(exit_code)
            ))),
        }
    }

    /// Distinguish fixed pre-intent refusals from potentially ambiguous effects.
    /// The executor must uphold its joined-completion contract. Only the fixed
    /// script's exits 60..=68 precede the durable intent; all other failures retain
    /// the existing error semantics and must not authorize a publication replay.
    pub async fn publish_outcome(
        &self,
        verified: &VerifiedCandidate,
        current_epoch: i64,
    ) -> Result<PublicationOutcome> {
        let candidate = &verified.candidate;
        self.check_epoch(&candidate.proposal, current_epoch)?;
        self.check_candidate(candidate)?;
        digest(&verified.log_sha256)?;
        digest(&verified.verification_sha256)?;
        if verified.log_path
            != format!(
                "{}/verification-{}-{}.log",
                candidate.artifact_dir, candidate.commit, verified.verification_sha256
            )
        {
            return Err(Error::Conflict(
                "verification log is outside its candidate evidence".into(),
            ));
        }
        let intent = serde_json::json!({
            "task": candidate.proposal.task, "attempt": candidate.proposal.attempt,
            "epoch": current_epoch, "manifest_sha256": candidate.manifest_sha256,
            "bundle_sha256": candidate.bundle_sha256, "repository": self.target.repository,
            "target_ref": self.target.target_ref, "parent": candidate.parent, "candidate": candidate.commit,
            "tree": candidate.tree, "verification_sha256": verified.verification_sha256,
            "log_sha256": verified.log_sha256,
        });
        let script = format!(
            "{}\nREPO={}\nREF={}\nPARENT={}\nCOMMIT={}\nTREE={}\nCANDIDATE={}\nDIR={}\nINTENT={}\nINTENT_FILE={}\nAUTHOR_NAME={}\nAUTHOR_EMAIL={}\nLOG={}\nLOG_SHA={}\n{}\n{}\n{}",
            scripts::ENVIRONMENT,
            quote(&self.target.repository),
            quote(&self.target.target_ref),
            quote(&candidate.parent),
            quote(&candidate.commit),
            quote(&candidate.tree),
            quote(&candidate.workdir),
            quote(&candidate.artifact_dir),
            quote(&intent.to_string()),
            quote(&candidate.intent_path()),
            quote(&self.target.author_name),
            quote(&self.target.author_email),
            quote(&verified.log_path),
            quote(&verified.log_sha256),
            scripts::VIEW,
            scripts::CANDIDATE_VIEW,
            scripts::PUBLISH
        );
        let result = self.executor.execute(&script, GIT_TIMEOUT).await?;
        if result.stdout.len() > MAX_OUTPUT || result.stderr.len() > MAX_OUTPUT {
            return Err(Error::Host(format!(
                "{PUBLICATION_STAGE}: output exceeded its bound"
            )));
        }
        if let Some(exit_code @ 60..=68) = result.status {
            return Ok(PublicationOutcome::Refused { exit_code });
        }
        checked(&result, PUBLICATION_STAGE)?;
        let out = String::from_utf8(result.stdout)
            .map_err(|_| Error::Host(format!("{PUBLICATION_STAGE}: invalid result encoding")))?;
        Ok(PublicationOutcome::Published(
            self.publication(candidate, &out)?,
        ))
    }

    pub async fn reconcile(&self, candidate: &Candidate) -> Result<Publication> {
        self.check_candidate(candidate)?;
        let script = format!(
            "{}\nREPO={}\nREF={}\nPARENT={}\nCOMMIT={}\n{}\n{}",
            scripts::ENVIRONMENT,
            quote(&self.target.repository),
            quote(&self.target.target_ref),
            quote(&candidate.parent),
            quote(&candidate.commit),
            scripts::VIEW,
            scripts::RECONCILE
        );
        let out = self
            .run(&script, GIT_TIMEOUT, "publication reconciliation")
            .await?;
        self.publication(candidate, &out)
    }

    fn artifact_dir(&self, proposal: &Proposal) -> String {
        format!(
            "{}/{}-{}",
            self.target.artifact_root.trim_end_matches('/'),
            proposal.attempt,
            proposal.epoch
        )
    }
    fn check_epoch(&self, proposal: &Proposal, current_epoch: i64) -> Result<()> {
        validate_proposal(proposal)?;
        if proposal.epoch != current_epoch {
            return Err(Error::Conflict("proposal attempt epoch is stale".into()));
        }
        Ok(())
    }
    fn check_receipt(&self, proposal: &Proposal, receipt: &ArtifactReceipt) -> Result<()> {
        if receipt.attempt != proposal.attempt
            || receipt.epoch != proposal.epoch
            || receipt.manifest_sha256 != manifest_digest(proposal)?
            || receipt.bundle_path != format!("{}/proposal.bundle", self.artifact_dir(proposal))
            || receipt.receipt_path != format!("{}/receipt.json", self.artifact_dir(proposal))
            || receipt.bundle_bytes == 0
        {
            return Err(Error::Conflict(
                "artifact receipt does not bind this proposal".into(),
            ));
        }
        digest(&receipt.bundle_sha256)
    }
    fn check_candidate(&self, candidate: &Candidate) -> Result<()> {
        validate_proposal(&candidate.proposal)?;
        oid(&candidate.parent)?;
        oid(&candidate.commit)?;
        oid(&candidate.tree)?;
        if candidate.artifact_dir != self.artifact_dir(&candidate.proposal)
            || candidate.workdir
                != format!("{}/candidate-{}", candidate.artifact_dir, candidate.parent)
            || candidate.manifest_sha256 != manifest_digest(&candidate.proposal)?
        {
            return Err(Error::Conflict(
                "candidate does not bind its durable proposal".into(),
            ));
        }
        digest(&candidate.bundle_sha256)
    }
    fn context(&self, proposal: &Proposal, receipt: &ArtifactReceipt) -> Result<String> {
        self.check_receipt(proposal, receipt)?;
        Ok(format!(
            "{}\nREPO={}\nREF={}\nBASE={}\nHEAD={}\nBUNDLE={}\nBUNDLE_SHA={}\n{}",
            scripts::ENVIRONMENT,
            quote(&self.target.repository),
            quote(&self.target.target_ref),
            quote(&proposal.base),
            quote(&proposal.head),
            quote(&receipt.bundle_path),
            quote(&receipt.bundle_sha256),
            scripts::VIEW
        ))
    }
    async fn run(&self, script: &str, timeout: Duration, stage: &str) -> Result<String> {
        let result = self.executor.execute(script, timeout).await?;
        checked(&result, stage)?;
        String::from_utf8(result.stdout)
            .map_err(|_| Error::Host(format!("{stage}: invalid result encoding")))
    }
    fn publication(&self, candidate: &Candidate, text: &str) -> Result<Publication> {
        let fields: Vec<&str> = text.trim().split(' ').collect();
        if fields.len() != 2 {
            return Err(Error::Host("invalid publication evidence".into()));
        }
        oid(fields[1])?;
        let state = match fields[0] {
            "published" => PublicationState::Published,
            "already_published" => PublicationState::AlreadyPublished,
            "not_published" => PublicationState::NotPublished,
            "target_moved" => PublicationState::TargetMoved,
            _ => return Err(Error::Host("unknown publication state".into())),
        };
        Ok(Publication {
            state,
            expected_parent: candidate.parent.clone(),
            candidate: candidate.commit.clone(),
            observed_target: fields[1].into(),
            intent_path: candidate.intent_path(),
        })
    }
}

fn checked(result: &CommandResult, stage: &str) -> Result<()> {
    if result.stdout.len() > MAX_OUTPUT || result.stderr.len() > MAX_OUTPUT {
        return Err(Error::Host(format!("{stage}: output exceeded its bound")));
    }
    if result.status != Some(0) {
        // Commands/checks may print secrets. Their private durable logs, not
        // API errors, carry detailed output. The stage identifies the failure.
        return Err(Error::Conflict(format!(
            "{stage} failed (status {:?}); inspect retained evidence",
            result.status
        )));
    }
    Ok(())
}
fn quote(value: &str) -> String {
    format!("'{}'", value.replace('\'', "'\\''"))
}
fn absolute(path: &str) -> Result<()> {
    if !path.starts_with('/')
        || path == "/"
        || path.len() > 4096
        || path.contains(['\0', '\n', '\r'])
        || path.split('/').any(|part| part == ".." || part == ".")
    {
        return Err(Error::Invalid(
            "fleet paths must be normalized absolute paths".into(),
        ));
    }
    Ok(())
}
fn oid(value: &str) -> Result<()> {
    if !matches!(value.len(), 40 | 64)
        || !value
            .bytes()
            .all(|b| b.is_ascii_hexdigit() && !b.is_ascii_uppercase())
    {
        return Err(Error::Invalid(
            "expected a complete lowercase Git object id".into(),
        ));
    }
    Ok(())
}
fn digest(value: &str) -> Result<()> {
    if value.len() != 64
        || !value
            .bytes()
            .all(|b| b.is_ascii_hexdigit() && !b.is_ascii_uppercase())
    {
        return Err(Error::Invalid("expected a lowercase SHA-256 digest".into()));
    }
    Ok(())
}
fn validate_proposal(proposal: &Proposal) -> Result<()> {
    oid(&proposal.base)?;
    oid(&proposal.head)?;
    if proposal.task.is_some_and(|task| task <= 0)
        || proposal.epoch <= 0
        || proposal.allowed_paths.is_empty()
        || proposal.allowed_paths.len() > 100
    {
        return Err(Error::Invalid(
            "proposal needs a positive task when present, positive epoch and bounded path scope"
                .into(),
        ));
    }
    super::store::validate_paths(&proposal.allowed_paths)?;
    Ok(())
}
pub fn manifest_digest(proposal: &Proposal) -> Result<String> {
    Ok(hex_digest(&serde_json::to_vec(proposal)?))
}
fn hex_digest(bytes: &[u8]) -> String {
    format!("{:x}", Sha256::digest(bytes))
}
