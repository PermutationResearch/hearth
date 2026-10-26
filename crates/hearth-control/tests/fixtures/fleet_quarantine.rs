//! Independent object storage is essential: a shared worktree hides early imports.
use super::*;

fn object_entries(directory: &Path) -> Vec<PathBuf> {
    fn visit(directory: &Path, files: &mut Vec<PathBuf>) {
        for entry in std::fs::read_dir(directory).unwrap() {
            let path = entry.unwrap().path();
            if path.is_dir() {
                visit(&path, files);
            } else {
                files.push(path);
            }
        }
    }
    let mut files = Vec::new();
    visit(directory, &mut files);
    files.sort();
    files
}
fn has_commit(repo: &Path, commit: &str) -> bool {
    Command::new("git")
        .arg("-C")
        .arg(repo)
        .args(["cat-file", "-e", &format!("{commit}^{{commit}}")])
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .status()
        .unwrap()
        .success()
}

#[tokio::test]
async fn rejected_independent_bundle_never_imports_objects_into_the_canonical_repository() {
    let fixture = Fixture::new();
    let worker = fixture.root.join("independent-worker");
    git(
        &fixture.root,
        &[
            "clone",
            "--no-local",
            fixture.repo.to_str().unwrap(),
            worker.to_str().unwrap(),
        ],
    );
    git(&worker, &["config", "user.name", "Hearth Test"]);
    git(
        &worker,
        &["config", "user.email", "hearth-test@example.invalid"],
    );
    git(&worker, &["checkout", "-b", "proposal"]);
    std::fs::write(worker.join("outside.txt"), "unaccepted worker result\n").unwrap();
    git(&worker, &["add", "outside.txt"]);
    git(&worker, &["commit", "-m", "outside assigned scope"]);
    let head = git(&worker, &["rev-parse", "HEAD"]);
    assert!(
        !has_commit(&fixture.repo, &head),
        "fixture must use independent Git object storage"
    );
    let bundle = fixture.root.join("independent.bundle");
    git(
        &worker,
        &["bundle", "create", bundle.to_str().unwrap(), "proposal"],
    );
    let sha = format!("{:x}", Sha256::digest(std::fs::read(&bundle).unwrap()));
    let proposal = Proposal {
        task: Some(1),
        attempt: Uuid::new_v4(),
        epoch: 1,
        base: fixture.base.clone(),
        head: head.clone(),
        allowed_paths: vec!["allowed".into()],
    };
    let integration = fixture.integration();
    let receipt = integration
        .receive_bundle(&proposal, bundle.to_str().unwrap(), &sha)
        .await
        .unwrap();
    let objects = fixture.repo.join(".git/objects");
    let before = object_entries(&objects);
    let rejected = integration
        .prepare(&proposal, &receipt, 1)
        .await
        .unwrap_err();
    assert!(
        rejected.to_string().contains("outside its declared scope"),
        "scope check must reject this proposal: {rejected}"
    );
    assert!(
        !has_commit(&fixture.repo, &head),
        "rejected worker objects must remain quarantined"
    );
    assert_eq!(
        object_entries(&objects),
        before,
        "rejecting a proposal must not alter canonical object storage"
    );
    assert_eq!(git(&fixture.repo, &["rev-parse", "HEAD"]), fixture.base);
}
