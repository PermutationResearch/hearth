//! Real repositories exercise the public integration boundary. Only this test
//! executor runs scripts locally; production callers supply person-bound IO.
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::Duration;

use hearth_control::fleet::integration::{
    CommandResult, IntegrationExecutor, IntegrationTarget, Integrator, Proposal, PublicationState,
    Verification,
};
use hearth_control::{Error, Result};
use sha2::{Digest, Sha256};
use uuid::Uuid;

struct Local;
#[async_trait::async_trait]
impl IntegrationExecutor for Local {
    async fn execute(&self, script: &str, timeout: Duration) -> Result<CommandResult> {
        let mut command = tokio::process::Command::new("bash");
        command.arg("-c").arg(script).kill_on_drop(true);
        let output = tokio::time::timeout(timeout, command.output())
            .await
            .map_err(|_| Error::Host("test command timed out".into()))??;
        if !output.status.success() {
            eprintln!(
                "fixture integration command failed: status={:?} stderr={}",
                output.status.code(),
                String::from_utf8_lossy(&output.stderr)
            );
        }
        Ok(CommandResult {
            status: output.status.code(),
            stdout: output.stdout,
            stderr: output.stderr,
        })
    }
}

struct Fixture {
    root: PathBuf,
    repo: PathBuf,
    base: String,
}
impl Fixture {
    fn new() -> Self {
        let root = std::env::temp_dir().join(format!("hearth-fleet-git-{}", Uuid::new_v4()));
        let repo = root.join("home");
        std::fs::create_dir_all(&repo).unwrap();
        git(&repo, &["init", "--template=", "-b", "main"]);
        git(&repo, &["config", "user.name", "Hearth Test"]);
        git(
            &repo,
            &["config", "user.email", "hearth-test@example.invalid"],
        );
        std::fs::write(repo.join("shared"), "base\n").unwrap();
        git(&repo, &["add", "shared"]);
        git(&repo, &["commit", "-m", "base"]);
        let base = git(&repo, &["rev-parse", "HEAD"]);
        Self { root, repo, base }
    }
    fn integration(&self) -> Integrator<Local> {
        Integrator::new(
            Local,
            IntegrationTarget {
                repository: self.repo.to_string_lossy().into_owned(),
                target_ref: "refs/heads/main".into(),
                artifact_root: self.root.join("artifacts").to_string_lossy().into_owned(),
                author_name: "Hearth Test".into(),
                author_email: "hearth-test@example.invalid".into(),
            },
        )
        .unwrap()
    }
    fn proposal(&self, path: &str, content: &str) -> (Proposal, PathBuf, String) {
        let id = Uuid::new_v4();
        let branch = format!("worker-{id}");
        let checkout = self.root.join(&branch);
        git(
            &self.repo,
            &[
                "worktree",
                "add",
                "-b",
                &branch,
                checkout.to_str().unwrap(),
                &self.base,
            ],
        );
        if let Some(parent) = checkout.join(path).parent() {
            std::fs::create_dir_all(parent).unwrap();
        }
        std::fs::write(checkout.join(path), content).unwrap();
        git(&checkout, &["add", "--", path]);
        git(&checkout, &["commit", "-m", "worker result"]);
        let head = git(&checkout, &["rev-parse", "HEAD"]);
        let bundle = self.root.join(format!("{id}.bundle"));
        git(
            &checkout,
            &["bundle", "create", bundle.to_str().unwrap(), &branch],
        );
        let digest = format!("{:x}", Sha256::digest(std::fs::read(&bundle).unwrap()));
        (
            Proposal {
                task: Some(1),
                attempt: id,
                epoch: 1,
                base: self.base.clone(),
                head,
                allowed_paths: vec![path.into()],
            },
            bundle,
            digest,
        )
    }
}
impl Drop for Fixture {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.root);
    }
}
fn git(repo: &Path, args: &[&str]) -> String {
    let output = Command::new("git")
        .arg("-C")
        .arg(repo)
        .args(args)
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .env("GIT_CONFIG_GLOBAL", "/dev/null")
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "git {args:?}: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    String::from_utf8(output.stdout).unwrap().trim().into()
}
fn verify(script: &str) -> Verification {
    Verification {
        script: script.into(),
        timeout_secs: 30,
    }
}

#[tokio::test]
async fn two_independent_worker_results_are_verified_and_merged_sequentially() {
    let fixture = Fixture::new();
    let integration = fixture.integration();
    let (first, first_bundle, first_sha) = fixture.proposal("first.txt", "first\n");
    let (second, second_bundle, second_sha) = fixture.proposal("second.txt", "second\n");
    let first_receipt = integration
        .receive_bundle(&first, first_bundle.to_str().unwrap(), &first_sha)
        .await
        .unwrap();
    let second_receipt = integration
        .receive_bundle(&second, second_bundle.to_str().unwrap(), &second_sha)
        .await
        .unwrap();
    std::fs::remove_file(first_bundle).unwrap();
    std::fs::remove_file(second_bundle).unwrap();
    let candidate = integration
        .prepare(&first, &first_receipt, 1)
        .await
        .unwrap();
    let verified = integration
        .verify(
            candidate,
            &verify("test -f first.txt && test ! -f second.txt"),
        )
        .await
        .unwrap();
    let published = integration.publish(&verified, 1).await.unwrap();
    assert_eq!(published.state, PublicationState::Published);
    let candidate = integration
        .prepare(&second, &second_receipt, 1)
        .await
        .unwrap();
    let verified = integration
        .verify(
            candidate,
            &verify("test -f first.txt && test -f second.txt"),
        )
        .await
        .unwrap();
    let published = integration.publish(&verified, 1).await.unwrap();
    assert_eq!(published.state, PublicationState::Published);
    assert_eq!(
        std::fs::read_to_string(fixture.repo.join("first.txt")).unwrap(),
        "first\n"
    );
    assert_eq!(
        std::fs::read_to_string(fixture.repo.join("second.txt")).unwrap(),
        "second\n"
    );
    assert_eq!(
        git(
            &fixture.repo,
            &["rev-list", "--count", "--first-parent", "main"]
        ),
        "3"
    );
    assert!(
        Path::new(&first_receipt.bundle_path).is_file(),
        "durable artifact survives worker removal"
    );
    assert!(Path::new(&second_receipt.bundle_path).is_file());
}

#[tokio::test]
async fn conflicting_proposal_leaves_the_home_checkout_unchanged() {
    let fixture = Fixture::new();
    let integration = fixture.integration();
    let (proposal, bundle, sha) = fixture.proposal("shared", "worker\n");
    std::fs::write(fixture.repo.join("shared"), "person\n").unwrap();
    git(&fixture.repo, &["commit", "-am", "person change"]);
    let before = git(&fixture.repo, &["rev-parse", "HEAD"]);
    let index = std::fs::read(fixture.repo.join(".git/index")).unwrap();
    let receipt = integration
        .receive_bundle(&proposal, bundle.to_str().unwrap(), &sha)
        .await
        .unwrap();
    let failure = integration
        .prepare(&proposal, &receipt, 1)
        .await
        .unwrap_err();
    assert!(failure.to_string().contains("conflict"), "{failure}");
    assert_eq!(git(&fixture.repo, &["rev-parse", "HEAD"]), before);
    assert_eq!(
        std::fs::read(fixture.repo.join(".git/index")).unwrap(),
        index
    );
    assert_eq!(
        std::fs::read_to_string(fixture.repo.join("shared")).unwrap(),
        "person\n"
    );
}

#[tokio::test]
async fn failed_combined_verification_cannot_publish() {
    let fixture = Fixture::new();
    let integration = fixture.integration();
    let (proposal, bundle, sha) = fixture.proposal("first.txt", "first\n");
    let receipt = integration
        .receive_bundle(&proposal, bundle.to_str().unwrap(), &sha)
        .await
        .unwrap();
    let candidate = integration.prepare(&proposal, &receipt, 1).await.unwrap();
    let failure = integration
        .verify(candidate, &verify("test -f missing-required-file"))
        .await
        .unwrap_err();
    assert!(failure.to_string().contains("verification"), "{failure}");
    assert_eq!(git(&fixture.repo, &["rev-parse", "HEAD"]), fixture.base);
    assert!(!fixture.repo.join("first.txt").exists());
}

#[tokio::test]
async fn stale_attempt_epoch_cannot_prepare_or_publish() {
    let fixture = Fixture::new();
    let integration = fixture.integration();
    let (proposal, bundle, sha) = fixture.proposal("first.txt", "first\n");
    let receipt = integration
        .receive_bundle(&proposal, bundle.to_str().unwrap(), &sha)
        .await
        .unwrap();
    assert!(
        integration
            .prepare(&proposal, &receipt, 2)
            .await
            .unwrap_err()
            .to_string()
            .contains("epoch")
    );
    let candidate = integration.prepare(&proposal, &receipt, 1).await.unwrap();
    let verified = integration
        .verify(candidate, &verify("test -f first.txt"))
        .await
        .unwrap();
    assert!(
        integration
            .publish(&verified, 2)
            .await
            .unwrap_err()
            .to_string()
            .contains("epoch")
    );
    assert_eq!(git(&fixture.repo, &["rev-parse", "HEAD"]), fixture.base);
}

#[tokio::test]
async fn changed_paths_must_belong_to_the_declared_scope() {
    let fixture = Fixture::new();
    let integration = fixture.integration();
    let (mut proposal, bundle, sha) = fixture.proposal("secret.txt", "unexpected\n");
    proposal.allowed_paths = vec!["src".into()];
    let receipt = integration
        .receive_bundle(&proposal, bundle.to_str().unwrap(), &sha)
        .await
        .unwrap();
    let failure = integration
        .prepare(&proposal, &receipt, 1)
        .await
        .unwrap_err();
    assert!(failure.to_string().contains("scope"), "{failure}");
    assert_eq!(git(&fixture.repo, &["rev-parse", "HEAD"]), fixture.base);
}

#[tokio::test]
async fn publication_refuses_a_target_that_moved_after_verification() {
    let fixture = Fixture::new();
    let integration = fixture.integration();
    let (proposal, bundle, sha) = fixture.proposal("first.txt", "first\n");
    let receipt = integration
        .receive_bundle(&proposal, bundle.to_str().unwrap(), &sha)
        .await
        .unwrap();
    let candidate = integration.prepare(&proposal, &receipt, 1).await.unwrap();
    let verified = integration
        .verify(candidate, &verify("test -f first.txt"))
        .await
        .unwrap();
    std::fs::write(fixture.repo.join("later.txt"), "later\n").unwrap();
    git(&fixture.repo, &["add", "later.txt"]);
    git(&fixture.repo, &["commit", "-m", "target moved"]);
    let current = git(&fixture.repo, &["rev-parse", "HEAD"]);
    assert!(
        integration
            .publish(&verified, 1)
            .await
            .unwrap_err()
            .to_string()
            .contains("moved")
    );
    assert_eq!(git(&fixture.repo, &["rev-parse", "HEAD"]), current);
    assert!(!fixture.repo.join("first.txt").exists());
}

#[tokio::test]
async fn repeated_publication_is_reconciled_without_another_merge() {
    let fixture = Fixture::new();
    let integration = fixture.integration();
    let (proposal, bundle, sha) = fixture.proposal("first.txt", "first\n");
    let receipt = integration
        .receive_bundle(&proposal, bundle.to_str().unwrap(), &sha)
        .await
        .unwrap();
    let candidate = integration.prepare(&proposal, &receipt, 1).await.unwrap();
    let verified = integration
        .verify(candidate, &verify("test -f first.txt"))
        .await
        .unwrap();
    integration.publish(&verified, 1).await.unwrap();
    let repeated = integration.publish(&verified, 1).await.unwrap();
    assert_eq!(repeated.state, PublicationState::AlreadyPublished);
    assert_eq!(
        integration
            .reconcile(verified.candidate())
            .await
            .unwrap()
            .state,
        PublicationState::AlreadyPublished
    );
    assert_eq!(
        git(
            &fixture.repo,
            &["rev-list", "--count", "--first-parent", "main"]
        ),
        "2"
    );
}

#[tokio::test]
async fn corrupt_artifacts_and_dirty_home_checkouts_are_refused() {
    let fixture = Fixture::new();
    let integration = fixture.integration();
    let (proposal, bundle, sha) = fixture.proposal("first.txt", "first\n");
    assert!(
        integration
            .receive_bundle(&proposal, bundle.to_str().unwrap(), &"0".repeat(64))
            .await
            .is_err()
    );
    let receipt = integration
        .receive_bundle(&proposal, bundle.to_str().unwrap(), &sha)
        .await
        .unwrap();
    let candidate = integration.prepare(&proposal, &receipt, 1).await.unwrap();
    let verified = integration
        .verify(candidate, &verify("test -f first.txt"))
        .await
        .unwrap();
    std::fs::write(fixture.repo.join("shared"), "unsaved person edit\n").unwrap();
    assert!(
        integration
            .publish(&verified, 1)
            .await
            .unwrap_err()
            .to_string()
            .contains("dirty")
    );
    assert_eq!(
        std::fs::read_to_string(fixture.repo.join("shared")).unwrap(),
        "unsaved person edit\n"
    );
}

#[tokio::test]
async fn moved_target_can_be_reprepared_and_reverified_before_publication() {
    let fixture = Fixture::new();
    let integration = fixture.integration();
    let (proposal, bundle, sha) = fixture.proposal("first.txt", "first\n");
    let receipt = integration
        .receive_bundle(&proposal, bundle.to_str().unwrap(), &sha)
        .await
        .unwrap();
    let original = integration.prepare(&proposal, &receipt, 1).await.unwrap();
    let verified = integration
        .verify(original, &verify("test -f first.txt"))
        .await
        .unwrap();
    let old_log = std::fs::read(verified.log_path()).unwrap();
    std::fs::write(fixture.repo.join("later.txt"), "later\n").unwrap();
    git(&fixture.repo, &["add", "later.txt"]);
    git(&fixture.repo, &["commit", "-m", "target moved"]);
    assert!(integration.publish(&verified, 1).await.is_err());
    let fresh = integration.prepare(&proposal, &receipt, 1).await.unwrap();
    assert_ne!(fresh.commit(), verified.candidate().commit());
    let checked = integration
        .verify(fresh, &verify("test -f first.txt && test -f later.txt"))
        .await
        .unwrap();
    assert_ne!(checked.log_path(), verified.log_path());
    integration.publish(&checked, 1).await.unwrap();
    assert!(fixture.repo.join("first.txt").is_file());
    assert!(fixture.repo.join("later.txt").is_file());
    assert_eq!(
        std::fs::read(verified.log_path()).unwrap(),
        old_log,
        "previous evidence remains immutable"
    );
}

#[tokio::test]
async fn repository_hooks_and_filters_do_not_run_during_integration() {
    let fixture = Fixture::new();
    let integration = fixture.integration();
    let (proposal, bundle, sha) = fixture.proposal("first.txt", "first\n");
    let marker = fixture.root.join("hook-ran");
    let hook = fixture.repo.join(".git/hooks/post-merge");
    std::fs::create_dir_all(hook.parent().unwrap()).unwrap();
    std::fs::write(&hook, format!("#!/bin/sh\ntouch '{}'\n", marker.display())).unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&hook, std::fs::Permissions::from_mode(0o700)).unwrap();
    }
    git(
        &fixture.repo,
        &[
            "config",
            "core.fsmonitor",
            &format!("touch '{}'", marker.display()),
        ],
    );
    let receipt = integration
        .receive_bundle(&proposal, bundle.to_str().unwrap(), &sha)
        .await
        .unwrap();
    let candidate = integration.prepare(&proposal, &receipt, 1).await.unwrap();
    let candidate_config = Path::new(candidate.workdir()).join(".git/config");
    let candidate_attrs = Path::new(candidate.workdir()).join(".git/info/attributes");
    std::fs::create_dir_all(candidate_attrs.parent().unwrap()).unwrap();
    std::fs::write(candidate_attrs, "* filter=fleet\n").unwrap();
    use std::io::Write;
    let mut config = std::fs::OpenOptions::new()
        .append(true)
        .open(candidate_config)
        .unwrap();
    writeln!(
        config,
        "\n[filter \"fleet\"]\nclean = touch '{}'; cat\nsmudge = touch '{}'; cat",
        marker.display(),
        marker.display()
    )
    .unwrap();
    let checked = integration
        .verify(candidate, &verify("test -f first.txt"))
        .await
        .unwrap();
    integration.publish(&checked, 1).await.unwrap();
    assert!(
        !marker.exists(),
        "untrusted repository configuration executed a program"
    );
}

#[tokio::test]
async fn verification_that_changes_tracked_files_is_not_accepted() {
    let fixture = Fixture::new();
    let integration = fixture.integration();
    let (proposal, bundle, sha) = fixture.proposal("first.txt", "first\n");
    let receipt = integration
        .receive_bundle(&proposal, bundle.to_str().unwrap(), &sha)
        .await
        .unwrap();
    let candidate = integration.prepare(&proposal, &receipt, 1).await.unwrap();
    assert!(
        integration
            .verify(candidate, &verify("printf 'changed\\n' > first.txt"))
            .await
            .is_err()
    );
    assert_eq!(git(&fixture.repo, &["rev-parse", "HEAD"]), fixture.base);
}

#[tokio::test]
async fn completed_verification_is_reused_without_executing_the_check_again() {
    let fixture = Fixture::new();
    let integration = fixture.integration();
    let (proposal, bundle, sha) = fixture.proposal("first.txt", "first\n");
    let receipt = integration
        .receive_bundle(&proposal, bundle.to_str().unwrap(), &sha)
        .await
        .unwrap();
    let candidate = integration.prepare(&proposal, &receipt, 1).await.unwrap();
    let check = verify("test ! -e check-ran && touch check-ran");
    let checked = integration.verify(candidate.clone(), &check).await.unwrap();
    let repeated = integration.verify(candidate, &check).await.unwrap();
    assert_eq!(checked.log_sha256(), repeated.log_sha256());
    assert_eq!(checked.log_path(), repeated.log_path());
}

#[tokio::test]
async fn integration_accepts_the_same_exact_directory_and_wildcard_scopes_as_the_store() {
    use hearth_control::fleet::store::validate_paths;
    let fixture = Fixture::new();
    let integration = fixture.integration();
    for (path, scope) in [
        ("src/module.rs", "src"),
        ("docs/note.md", "*"),
        ("exact.txt", "exact.txt"),
    ] {
        let (mut proposal, bundle, sha) = fixture.proposal(path, "scoped content\n");
        proposal.allowed_paths = vec![scope.into()];
        validate_paths(&proposal.allowed_paths).unwrap();
        let receipt = integration
            .receive_bundle(&proposal, bundle.to_str().unwrap(), &sha)
            .await
            .unwrap();
        integration.prepare(&proposal, &receipt, 1).await.unwrap();
    }
    let (mut outside, bundle, sha) = fixture.proposal("src-other/module.rs", "outside\n");
    outside.allowed_paths = vec!["src".into()];
    validate_paths(&outside.allowed_paths).unwrap();
    let receipt = integration
        .receive_bundle(&outside, bundle.to_str().unwrap(), &sha)
        .await
        .unwrap();
    assert!(
        integration
            .prepare(&outside, &receipt, 1)
            .await
            .unwrap_err()
            .to_string()
            .contains("scope")
    );
}

#[tokio::test]
async fn integration_refuses_the_same_non_normalized_scopes_as_the_store() {
    use hearth_control::fleet::store::validate_paths;
    let fixture = Fixture::new();
    let integration = fixture.integration();
    let (mut proposal, bundle, sha) = fixture.proposal("first.txt", "first\n");
    for scope in [
        "src/",
        "src//module",
        "src/../module",
        "src\\module",
        "src\tmodule",
    ] {
        proposal.allowed_paths = vec![scope.into()];
        assert!(
            validate_paths(&proposal.allowed_paths).is_err(),
            "store accepted {scope:?}"
        );
        assert!(
            matches!(
                integration
                    .receive_bundle(&proposal, bundle.to_str().unwrap(), &sha)
                    .await,
                Err(Error::Invalid(_))
            ),
            "integration accepted {scope:?}"
        );
    }
}

#[tokio::test]
async fn verification_cannot_hide_changed_tracked_bytes_with_assume_unchanged() {
    let fixture = Fixture::new();
    let integration = fixture.integration();
    let (proposal, bundle, sha) = fixture.proposal("first.txt", "committed bytes\n");
    let receipt = integration
        .receive_bundle(&proposal, bundle.to_str().unwrap(), &sha)
        .await
        .unwrap();
    let candidate = integration.prepare(&proposal, &receipt, 1).await.unwrap();
    let result = integration
        .verify(
            candidate,
            &verify("git update-index --assume-unchanged first.txt && printf 'uncommitted bytes\\n' > first.txt && grep -q uncommitted first.txt"),
        )
        .await;
    assert!(
        result.is_err(),
        "verification accepted tracked bytes hidden by assume-unchanged"
    );
    assert_eq!(git(&fixture.repo, &["rev-parse", "HEAD"]), fixture.base);
}

#[tokio::test]
async fn verification_cannot_hide_changed_tracked_bytes_with_skip_worktree() {
    let fixture = Fixture::new();
    let integration = fixture.integration();
    let (proposal, bundle, sha) = fixture.proposal("first.txt", "committed bytes\n");
    let receipt = integration
        .receive_bundle(&proposal, bundle.to_str().unwrap(), &sha)
        .await
        .unwrap();
    let candidate = integration.prepare(&proposal, &receipt, 1).await.unwrap();
    let result = integration
        .verify(
            candidate,
            &verify("git update-index --skip-worktree first.txt && printf 'uncommitted bytes\\n' > first.txt && grep -q uncommitted first.txt"),
        )
        .await;
    assert!(
        result.is_err(),
        "verification accepted tracked bytes hidden by skip-worktree"
    );
    assert_eq!(git(&fixture.repo, &["rev-parse", "HEAD"]), fixture.base);
}

#[tokio::test]
async fn publication_rechecks_bytes_hidden_after_successful_verification() {
    let fixture = Fixture::new();
    let integration = fixture.integration();
    let (proposal, bundle, sha) = fixture.proposal("first.txt", "committed bytes\n");
    let receipt = integration
        .receive_bundle(&proposal, bundle.to_str().unwrap(), &sha)
        .await
        .unwrap();
    let candidate = integration.prepare(&proposal, &receipt, 1).await.unwrap();
    let checked = integration
        .verify(candidate, &verify("test -f first.txt"))
        .await
        .unwrap();
    let workdir = Path::new(checked.candidate().workdir());
    git(workdir, &["update-index", "--skip-worktree", "first.txt"]);
    std::fs::write(workdir.join("first.txt"), "unverified bytes\n").unwrap();
    assert!(integration.publish(&checked, 1).await.is_err());
    assert_eq!(git(&fixture.repo, &["rev-parse", "HEAD"]), fixture.base);
    assert!(!fixture.repo.join("first.txt").exists());
}

#[tokio::test]
async fn verification_refuses_staged_changes_even_when_worktree_matches_commit() {
    let fixture = Fixture::new();
    let integration = fixture.integration();
    let (proposal, bundle, sha) = fixture.proposal("first.txt", "committed bytes\n");
    let receipt = integration
        .receive_bundle(&proposal, bundle.to_str().unwrap(), &sha)
        .await
        .unwrap();
    let candidate = integration.prepare(&proposal, &receipt, 1).await.unwrap();
    let result = integration
        .verify(
            candidate,
            &verify("printf 'staged bytes\\n' > first.txt && git add first.txt && printf 'committed bytes\\n' > first.txt"),
        )
        .await;
    assert!(
        result.is_err(),
        "verification ignored genuine staged changes"
    );
    assert_eq!(git(&fixture.repo, &["rev-parse", "HEAD"]), fixture.base);
}

fn recorded_verification(
    checked: &hearth_control::fleet::integration::VerifiedCandidate,
) -> serde_json::Value {
    serde_json::json!({
        "status":0,
        "candidate":checked.candidate(),
        "verification_sha256":checked.verification_sha256(),
        "log_sha256":checked.log_sha256(),
        "log_path":checked.log_path(),
        "intent_path":checked.candidate().intent_path(),
    })
}

#[tokio::test]
async fn retained_verification_observes_exact_publication_without_replaying_checks() {
    let fixture = Fixture::new();
    let integration = fixture.integration();
    let (proposal, bundle, sha) = fixture.proposal("first.txt", "verified bytes\n");
    let receipt = integration
        .receive_bundle(&proposal, bundle.to_str().unwrap(), &sha)
        .await
        .unwrap();
    let candidate = integration.prepare(&proposal, &receipt, 1).await.unwrap();
    let marker = fixture.root.join("verification-count");
    let script = format!(
        "printf x >> '{}'",
        marker.display().to_string().replace('\'', "'\\''")
    );
    let checked = integration
        .verify(candidate, &verify(&script))
        .await
        .unwrap();
    let evidence = recorded_verification(&checked);
    integration.publish(&checked, 1).await.unwrap();
    let head = git(&fixture.repo, &["rev-parse", "HEAD"]);
    drop(checked);
    let observed = integration
        .observe_recorded(&proposal, &receipt, &evidence)
        .await
        .unwrap();
    assert_eq!(observed.state, PublicationState::AlreadyPublished);
    assert_eq!(observed.observed_target, head);
    assert_eq!(
        std::fs::read_to_string(marker).unwrap(),
        "x",
        "observation never reruns a verification command"
    );
    assert_eq!(git(&fixture.repo, &["rev-parse", "HEAD"]), head);
}

#[tokio::test]
async fn retained_verification_without_publication_is_only_not_published() {
    let fixture = Fixture::new();
    let integration = fixture.integration();
    let (proposal, bundle, sha) = fixture.proposal("first.txt", "verified bytes\n");
    let receipt = integration
        .receive_bundle(&proposal, bundle.to_str().unwrap(), &sha)
        .await
        .unwrap();
    let candidate = integration.prepare(&proposal, &receipt, 1).await.unwrap();
    let checked = integration
        .verify(candidate, &verify("test -f first.txt"))
        .await
        .unwrap();
    let evidence = recorded_verification(&checked);
    assert!(!Path::new(&checked.candidate().intent_path()).exists());
    let observed = integration
        .observe_recorded(&proposal, &receipt, &evidence)
        .await
        .unwrap();
    assert_eq!(observed.state, PublicationState::NotPublished);
    assert_eq!(observed.observed_target, fixture.base);
    assert_eq!(git(&fixture.repo, &["rev-parse", "HEAD"]), fixture.base);
    assert!(!fixture.repo.join("first.txt").exists());
}

#[tokio::test]
async fn retained_verification_refuses_a_tampered_log() {
    let fixture = Fixture::new();
    let integration = fixture.integration();
    let (proposal, bundle, sha) = fixture.proposal("first.txt", "verified bytes\n");
    let receipt = integration
        .receive_bundle(&proposal, bundle.to_str().unwrap(), &sha)
        .await
        .unwrap();
    let candidate = integration.prepare(&proposal, &receipt, 1).await.unwrap();
    let checked = integration
        .verify(candidate, &verify("printf original-log"))
        .await
        .unwrap();
    let evidence = recorded_verification(&checked);
    integration.publish(&checked, 1).await.unwrap();
    assert_eq!(
        integration
            .observe_recorded(&proposal, &receipt, &evidence)
            .await
            .unwrap()
            .state,
        PublicationState::AlreadyPublished
    );
    std::fs::write(checked.log_path(), "changed-log").unwrap();
    assert!(
        integration
            .observe_recorded(&proposal, &receipt, &evidence)
            .await
            .is_err(),
        "unverified retained log cannot authorize SQL completion"
    );
}

#[tokio::test]
async fn retained_verification_refuses_changed_durable_metadata() {
    for kind in ["receipt", "candidate", "verified", "intent"] {
        let fixture = Fixture::new();
        let integration = fixture.integration();
        let (proposal, bundle, sha) = fixture.proposal("first.txt", "verified bytes\n");
        let receipt = integration
            .receive_bundle(&proposal, bundle.to_str().unwrap(), &sha)
            .await
            .unwrap();
        let candidate = integration.prepare(&proposal, &receipt, 1).await.unwrap();
        let checked = integration
            .verify(candidate, &verify("test -f first.txt"))
            .await
            .unwrap();
        let evidence = recorded_verification(&checked);
        integration.publish(&checked, 1).await.unwrap();
        assert_eq!(
            integration
                .observe_recorded(&proposal, &receipt, &evidence)
                .await
                .unwrap()
                .state,
            PublicationState::AlreadyPublished
        );
        let dir = Path::new(&receipt.bundle_path).parent().unwrap();
        let path = match kind {
            "receipt" => PathBuf::from(&receipt.receipt_path),
            "candidate" => dir.join(format!("candidate-{}.json", checked.candidate().parent())),
            "verified" => dir.join(format!(
                "verified-{}-{}.json",
                checked.candidate().commit(),
                checked.verification_sha256()
            )),
            "intent" => PathBuf::from(checked.candidate().intent_path()),
            _ => unreachable!(),
        };
        std::fs::write(&path, "{\"changed\":true}\n").unwrap();
        assert!(
            integration
                .observe_recorded(&proposal, &receipt, &evidence)
                .await
                .is_err(),
            "tampered {kind} metadata was accepted"
        );
    }
}

#[tokio::test]
async fn retained_publication_with_an_advanced_target_remains_uncertain() {
    let fixture = Fixture::new();
    let integration = fixture.integration();
    let (proposal, bundle, sha) = fixture.proposal("first.txt", "verified bytes\n");
    let receipt = integration
        .receive_bundle(&proposal, bundle.to_str().unwrap(), &sha)
        .await
        .unwrap();
    let candidate = integration.prepare(&proposal, &receipt, 1).await.unwrap();
    let checked = integration
        .verify(candidate, &verify("test -f first.txt"))
        .await
        .unwrap();
    let evidence = recorded_verification(&checked);
    integration.publish(&checked, 1).await.unwrap();
    std::fs::write(fixture.repo.join("shared"), "person advanced target\n").unwrap();
    git(&fixture.repo, &["commit", "-am", "person advanced target"]);
    let before = git(&fixture.repo, &["rev-parse", "HEAD"]);
    let observed = integration
        .observe_recorded(&proposal, &receipt, &evidence)
        .await
        .unwrap();
    assert_eq!(
        observed.state,
        PublicationState::TargetMoved,
        "ancestry alone cannot finalize the exact verified target"
    );
    assert_eq!(git(&fixture.repo, &["rev-parse", "HEAD"]), before);
}

#[tokio::test]
async fn retained_verification_refuses_a_tampered_bundle() {
    let fixture = Fixture::new();
    let integration = fixture.integration();
    let (proposal, bundle, sha) = fixture.proposal("first.txt", "verified bytes\n");
    let receipt = integration
        .receive_bundle(&proposal, bundle.to_str().unwrap(), &sha)
        .await
        .unwrap();
    let candidate = integration.prepare(&proposal, &receipt, 1).await.unwrap();
    let checked = integration
        .verify(candidate, &verify("test -f first.txt"))
        .await
        .unwrap();
    let evidence = recorded_verification(&checked);
    integration.publish(&checked, 1).await.unwrap();
    assert_eq!(
        integration
            .observe_recorded(&proposal, &receipt, &evidence)
            .await
            .unwrap()
            .state,
        PublicationState::AlreadyPublished
    );
    std::fs::write(&receipt.bundle_path, "changed bundle bytes").unwrap();
    assert!(
        integration
            .observe_recorded(&proposal, &receipt, &evidence)
            .await
            .is_err(),
        "a stored digest alone cannot authorize completion"
    );
}

#[tokio::test]
async fn retained_verification_checks_git_tree_even_when_metadata_agrees() {
    let fixture = Fixture::new();
    let integration = fixture.integration();
    let (proposal, bundle, sha) = fixture.proposal("first.txt", "verified bytes\n");
    let receipt = integration
        .receive_bundle(&proposal, bundle.to_str().unwrap(), &sha)
        .await
        .unwrap();
    let candidate = integration.prepare(&proposal, &receipt, 1).await.unwrap();
    let checked = integration
        .verify(candidate, &verify("test -f first.txt"))
        .await
        .unwrap();
    let mut evidence = recorded_verification(&checked);
    integration.publish(&checked, 1).await.unwrap();
    assert_eq!(
        integration
            .observe_recorded(&proposal, &receipt, &evidence)
            .await
            .unwrap()
            .state,
        PublicationState::AlreadyPublished
    );
    // Every mutable JSON record agrees, but the immutable commit disagrees.
    let other_tree = git(
        &fixture.repo,
        &["rev-parse", &format!("{}^{{tree}}", fixture.base)],
    );
    evidence["candidate"]["tree"] = serde_json::json!(other_tree);
    let dir = Path::new(&receipt.bundle_path).parent().unwrap();
    std::fs::write(
        dir.join(format!("candidate-{}.json", checked.candidate().parent())),
        serde_json::to_vec(&evidence["candidate"]).unwrap(),
    )
    .unwrap();
    let mut verified = serde_json::to_value(&checked).unwrap();
    verified["candidate"] = evidence["candidate"].clone();
    std::fs::write(
        dir.join(format!(
            "verified-{}-{}.json",
            checked.candidate().commit(),
            checked.verification_sha256()
        )),
        serde_json::to_vec(&verified).unwrap(),
    )
    .unwrap();
    let intent_path = checked.candidate().intent_path();
    let mut intent: serde_json::Value =
        serde_json::from_slice(&std::fs::read(&intent_path).unwrap()).unwrap();
    intent["tree"] = serde_json::json!(other_tree);
    std::fs::write(intent_path, serde_json::to_vec(&intent).unwrap()).unwrap();
    assert!(
        integration
            .observe_recorded(&proposal, &receipt, &evidence)
            .await
            .is_err(),
        "matching JSON cannot override the immutable Git tree"
    );
}

#[path = "fixtures/fleet_quarantine.rs"]
mod quarantine;
