//! Heartbox preparation/collection uses real Git through the command seam.
//! The local fixture does not establish guest isolation or host qualification.
use hearth_control::fleet::store::Attempt;
use hearth_control::fleet::worker::{MAX_BUNDLE_BYTES, WorkerWorkspace};
use hearth_control::sshexec::{Output, SshTarget};
use hearth_control::tools::MachineCommand;
use hearth_control::{Error, Result};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::Duration;
use tokio::sync::watch;
use uuid::Uuid;

struct Sandbox {
    home: PathBuf,
    corrupt_input: bool,
}
#[async_trait::async_trait]
impl MachineCommand for Sandbox {
    async fn run(
        &self,
        _: &SshTarget,
        script: &str,
        input: Option<Vec<u8>>,
        timeout: Duration,
        cancel: &mut watch::Receiver<bool>,
    ) -> Result<Output> {
        use tokio::io::AsyncWriteExt;
        if *cancel.borrow() {
            return Ok(Output {
                cancelled: true,
                ..Output::default()
            });
        }
        let mut child = tokio::process::Command::new("bash")
            .arg("--noprofile")
            .arg("--norc")
            .arg("-c")
            .arg(script)
            .env_clear()
            .env("PATH", "/usr/local/bin:/usr/bin:/bin")
            .env("HOME", &self.home)
            .stdin(std::process::Stdio::piped())
            .stdout(std::process::Stdio::piped())
            .stderr(std::process::Stdio::piped())
            .kill_on_drop(true)
            .spawn()?;
        let mut stdin = child.stdin.take().unwrap();
        let mut input = input.unwrap_or_default();
        if self.corrupt_input {
            let last = input.last_mut().expect("test transports a nonempty bundle");
            *last ^= 1;
        }
        let write = async {
            stdin.write_all(&input).await?;
            drop(stdin);
            Ok::<_, std::io::Error>(())
        };
        let (written, output) = tokio::join!(
            write,
            tokio::time::timeout(timeout, child.wait_with_output())
        );
        written?;
        let output = output.map_err(|_| Error::Host("fixture timeout".into()))??;
        if !output.status.success() {
            eprintln!(
                "worker fixture stderr: {}",
                String::from_utf8_lossy(&output.stderr)
            );
        }
        Ok(Output {
            stdout: output.stdout,
            stderr: output.stderr,
            status: output.status.code(),
            ..Output::default()
        })
    }
}
struct Fixture {
    root: PathBuf,
    canonical: PathBuf,
    repo: PathBuf,
    seed: String,
    home: PathBuf,
}
impl Fixture {
    fn new() -> Self {
        let root = std::env::temp_dir().join(format!("heartbox-worker-{}", Uuid::new_v4()));
        let canonical = root.join("canonical");
        let repo = root.join("worker");
        let home = root.join("home");
        std::fs::create_dir_all(&canonical).unwrap();
        std::fs::create_dir_all(&home).unwrap();
        git(&canonical, &["init", "--template=", "-b", "main"]);
        git(
            &canonical,
            &[
                "config",
                "credential.helper",
                "!false host-only-credential-helper",
            ],
        );
        std::fs::write(canonical.join("base.txt"), "base\n").unwrap();
        git(&canonical, &["add", "base.txt"]);
        git(&canonical, &["commit", "-m", "base"]);
        let seed = git(&canonical, &["rev-parse", "HEAD"]);
        Self {
            root,
            canonical,
            repo,
            seed,
            home,
        }
    }
    fn workspace(&self, base: &str) -> WorkerWorkspace {
        WorkerWorkspace::new(
            &attempt(),
            self.repo.to_str().unwrap(),
            base,
            &self.seed,
            "Fixture",
            "fixture@example.invalid",
        )
        .unwrap()
    }
    fn command(&self) -> Sandbox {
        Sandbox {
            home: self.home.clone(),
            corrupt_input: false,
        }
    }
    fn bundle(&self, exclude_seed: bool) -> Vec<u8> {
        let bundle = self.root.join(format!("{}.bundle", Uuid::new_v4()));
        let excluded = format!("^{}", self.seed);
        let mut args = vec!["bundle", "create", bundle.to_str().unwrap(), "HEAD"];
        if exclude_seed {
            args.push(&excluded);
        }
        git(&self.canonical, &args);
        std::fs::read(bundle).unwrap()
    }
    async fn initialize(&self) {
        let (_signal, mut cancel) = watch::channel(false);
        self.workspace(&self.seed)
            .initialize(
                &self.command(),
                &target(),
                self.bundle(false),
                &mut cancel,
                Duration::from_secs(20),
            )
            .await
            .unwrap();
    }
    fn commit_result(&self) {
        std::fs::write(self.repo.join("result.txt"), "result\0bytes\n").unwrap();
        git(&self.repo, &["add", "result.txt"]);
        git(&self.repo, &["commit", "-m", "result"]);
    }
}
impl Drop for Fixture {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.root);
    }
}
fn attempt() -> Attempt {
    Attempt {
        id: Uuid::from_u128(41),
        item: Uuid::from_u128(42),
        run: Uuid::from_u128(43),
        task: 1,
        epoch: 1,
        holder: Uuid::from_u128(44),
        paths: vec!["*".into()],
    }
}
fn target() -> SshTarget {
    SshTarget {
        addr: "127.0.0.1:1".parse().unwrap(),
        user: "fixture".into(),
        host_key: String::new(),
        certificate: String::new(),
    }
}
fn git(repo: &Path, args: &[&str]) -> String {
    let out = Command::new("git")
        .arg("-C")
        .arg(repo)
        .args([
            "-c",
            "user.name=Fixture",
            "-c",
            "user.email=fixture@example.invalid",
        ])
        .args(args)
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .env("GIT_CONFIG_GLOBAL", "/dev/null")
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "git {args:?}: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    String::from_utf8(out.stdout).unwrap().trim().into()
}

#[tokio::test]
async fn a_fresh_heartbox_is_initialized_from_a_complete_bundle_without_host_settings() {
    let f = Fixture::new();
    assert!(
        !f.repo.exists(),
        "the native image supplies no pre-seeded checkout"
    );
    f.initialize().await;
    assert_eq!(git(&f.repo, &["rev-parse", "HEAD"]), f.seed);
    assert_eq!(std::fs::read(f.repo.join("base.txt")).unwrap(), b"base\n");
    assert!(git(&f.repo, &["branch", "--show-current"]).starts_with("heartbox/"));
    assert!(
        !git(&f.repo, &["config", "--local", "--list"]).contains("credential.helper"),
        "bundles must not import the canonical repository's credential configuration"
    );
    assert_eq!(
        std::fs::read_to_string(f.home.join(".gitconfig")).unwrap(),
        "[user]\n\tname = Fixture\n\temail = fixture@example.invalid\n"
    );
}

#[tokio::test]
async fn collected_worker_bundle_contains_committed_result_and_survives_worker_removal() {
    let f = Fixture::new();
    f.initialize().await;
    f.commit_result();
    let (_signal, mut cancel) = watch::channel(false);
    let collected = f
        .workspace(&f.seed)
        .collect(
            &f.command(),
            &target(),
            &mut cancel,
            Duration::from_secs(20),
        )
        .await
        .unwrap();
    assert_eq!(collected.head, git(&f.repo, &["rev-parse", "HEAD"]));
    assert!(!collected.bundle.is_empty());
    assert!(collected.bundle.len() <= MAX_BUNDLE_BYTES);
    let retained = f.root.join("retained.bundle");
    std::fs::write(&retained, &collected.bundle).unwrap();
    std::fs::remove_dir_all(&f.repo).unwrap();
    assert_eq!(std::fs::read(retained).unwrap(), collected.bundle);
}

#[tokio::test]
async fn worker_collection_refuses_tracked_changes_hidden_by_index_flags() {
    for flag in ["--assume-unchanged", "--skip-worktree"] {
        let f = Fixture::new();
        f.initialize().await;
        f.commit_result();
        git(&f.repo, &["update-index", flag, "result.txt"]);
        std::fs::write(f.repo.join("result.txt"), "uncommitted\n").unwrap();
        let (_signal, mut cancel) = watch::channel(false);
        assert!(
            f.workspace(&f.seed)
                .collect(
                    &f.command(),
                    &target(),
                    &mut cancel,
                    Duration::from_secs(20)
                )
                .await
                .is_err(),
            "{flag} must not conceal uncollected tracked bytes"
        );
    }
}

#[tokio::test]
async fn worker_collection_refuses_unexplained_untracked_work() {
    let f = Fixture::new();
    f.initialize().await;
    f.commit_result();
    std::fs::write(f.repo.join("left-behind.txt"), "untracked\n").unwrap();
    let (_signal, mut cancel) = watch::channel(false);
    assert!(
        f.workspace(&f.seed)
            .collect(
                &f.command(),
                &target(),
                &mut cancel,
                Duration::from_secs(20)
            )
            .await
            .is_err()
    );
}

#[tokio::test]
async fn a_worker_advanced_from_the_seed_receives_the_exact_canonical_base_without_a_seed_checkout()
{
    let f = Fixture::new();
    std::fs::write(f.canonical.join("advance.txt"), "canonical advance\n").unwrap();
    git(&f.canonical, &["add", "advance.txt"]);
    git(&f.canonical, &["commit", "-m", "advance"]);
    let base = git(&f.canonical, &["rev-parse", "HEAD"]);
    let (_signal, mut cancel) = watch::channel(false);
    f.workspace(&base)
        .initialize(
            &f.command(),
            &target(),
            f.bundle(false),
            &mut cancel,
            Duration::from_secs(20),
        )
        .await
        .unwrap();
    assert_eq!(git(&f.repo, &["rev-parse", "HEAD"]), base);
    assert_eq!(
        std::fs::read_to_string(f.repo.join("advance.txt")).unwrap(),
        "canonical advance\n"
    );
}

#[tokio::test]
async fn an_incremental_bundle_cannot_initialize_a_clean_heartbox() {
    let f = Fixture::new();
    std::fs::write(f.canonical.join("advance.txt"), "advance\n").unwrap();
    git(&f.canonical, &["add", "advance.txt"]);
    git(&f.canonical, &["commit", "-m", "advance"]);
    let base = git(&f.canonical, &["rev-parse", "HEAD"]);
    let (_signal, mut cancel) = watch::channel(false);
    assert!(
        f.workspace(&base)
            .initialize(
                &f.command(),
                &target(),
                f.bundle(true),
                &mut cancel,
                Duration::from_secs(20),
            )
            .await
            .is_err()
    );
    assert!(!f.repo.join("advance.txt").exists());
}

#[tokio::test]
async fn transport_corruption_is_rejected_before_a_workspace_is_created() {
    let f = Fixture::new();
    let command = Sandbox {
        home: f.home.clone(),
        corrupt_input: true,
    };
    let (_signal, mut cancel) = watch::channel(false);
    assert!(
        f.workspace(&f.seed)
            .initialize(
                &command,
                &target(),
                f.bundle(false),
                &mut cancel,
                Duration::from_secs(20),
            )
            .await
            .is_err()
    );
    assert!(
        !f.repo.exists(),
        "corrupt bytes must be refused before checkout creation"
    );
}

#[tokio::test]
async fn initialization_preserves_existing_workspace_files_instead_of_overwriting_them() {
    let f = Fixture::new();
    std::fs::create_dir(&f.repo).unwrap();
    std::fs::write(f.repo.join("personal.txt"), "preserve me\n").unwrap();
    let (_signal, mut cancel) = watch::channel(false);
    assert!(
        f.workspace(&f.seed)
            .initialize(
                &f.command(),
                &target(),
                f.bundle(false),
                &mut cancel,
                Duration::from_secs(20),
            )
            .await
            .is_err()
    );
    assert_eq!(
        std::fs::read(f.repo.join("personal.txt")).unwrap(),
        b"preserve me\n"
    );
    assert!(!f.repo.join(".git").exists());
}

#[cfg(unix)]
#[tokio::test]
async fn initialization_refuses_a_symlinked_workspace_even_when_its_target_is_empty() {
    let f = Fixture::new();
    let outside = f.root.join("outside");
    std::fs::create_dir(&outside).unwrap();
    std::os::unix::fs::symlink(&outside, &f.repo).unwrap();
    let (_signal, mut cancel) = watch::channel(false);
    assert!(
        f.workspace(&f.seed)
            .initialize(
                &f.command(),
                &target(),
                f.bundle(false),
                &mut cancel,
                Duration::from_secs(20),
            )
            .await
            .is_err()
    );
    assert!(std::fs::read_dir(outside).unwrap().next().is_none());
}
