//! Worker preparation/collection uses real Git through the external command seam.
//! This fixture does not establish real AgentBox/provider isolation.
use hearth_control::{
    Error, Result,
    fleet::{
        store::Attempt,
        worker::{MAX_BUNDLE_BYTES, WorkerWorkspace},
    },
    sshexec::{Output, SshTarget},
    tools::MachineCommand,
};
use std::{
    path::{Path, PathBuf},
    process::Command,
    time::Duration,
};
use tokio::sync::watch;
use uuid::Uuid;
struct Sandbox {
    home: PathBuf,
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
            .env("HOME", &self.home)
            .stdin(std::process::Stdio::piped())
            .stdout(std::process::Stdio::piped())
            .stderr(std::process::Stdio::piped())
            .kill_on_drop(true)
            .spawn()?;
        let mut stdin = child.stdin.take().unwrap();
        let input = input.unwrap_or_default();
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
    repo: PathBuf,
    base: String,
    home: PathBuf,
}
impl Fixture {
    fn new() -> Self {
        let root = std::env::temp_dir().join(format!("hearth-worker-{}", Uuid::new_v4()));
        let repo = root.join("repo");
        let home = root.join("home");
        std::fs::create_dir_all(&repo).unwrap();
        std::fs::create_dir_all(&home).unwrap();
        git(&repo, &["init", "--template=", "-b", "agentbox/fixture"]);
        git(&repo, &["config", "user.name", "Fixture"]);
        git(&repo, &["config", "user.email", "fixture@example.invalid"]);
        std::fs::write(repo.join("base.txt"), "base\n").unwrap();
        git(&repo, &["add", "base.txt"]);
        git(&repo, &["commit", "-m", "base"]);
        let base = git(&repo, &["rev-parse", "HEAD"]);
        Self {
            root,
            repo,
            base,
            home,
        }
    }
    fn workspace(&self) -> WorkerWorkspace {
        WorkerWorkspace::new(
            &attempt(),
            self.repo.to_str().unwrap(),
            &self.base,
            &self.base,
            "Fixture",
            "fixture@example.invalid",
        )
        .unwrap()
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
async fn collected_worker_bundle_contains_committed_result_and_survives_worker_removal() {
    let f = Fixture::new();
    let workspace = f.workspace();
    let command = Sandbox {
        home: f.home.clone(),
    };
    let (_signal, mut cancel) = watch::channel(false);
    workspace
        .initialize(
            &command,
            &target(),
            Vec::new(),
            &mut cancel,
            Duration::from_secs(20),
        )
        .await
        .unwrap();
    std::fs::write(f.repo.join("result.txt"), "result\0bytes\n").unwrap();
    git(&f.repo, &["add", "result.txt"]);
    git(&f.repo, &["commit", "-m", "result"]);
    let collected = workspace
        .collect(&command, &target(), &mut cancel, Duration::from_secs(20))
        .await
        .unwrap();
    assert_eq!(collected.head, git(&f.repo, &["rev-parse", "HEAD"]));
    assert!(!collected.bundle.is_empty());
    assert!(collected.bundle.len() <= MAX_BUNDLE_BYTES);
    let retained = f.root.join("retained.bundle");
    std::fs::write(&retained, &collected.bundle).unwrap();
    std::fs::remove_dir_all(&f.repo).unwrap();
    assert!(retained.is_file());
}
#[tokio::test]
async fn worker_collection_refuses_uncommitted_tracked_and_untracked_work() {
    let f = Fixture::new();
    let workspace = f.workspace();
    let command = Sandbox {
        home: f.home.clone(),
    };
    let (_signal, mut cancel) = watch::channel(false);
    workspace
        .initialize(
            &command,
            &target(),
            Vec::new(),
            &mut cancel,
            Duration::from_secs(20),
        )
        .await
        .unwrap();
    std::fs::write(f.repo.join("result.txt"), "result\n").unwrap();
    git(&f.repo, &["add", "result.txt"]);
    git(&f.repo, &["commit", "-m", "result"]);
    git(
        &f.repo,
        &["update-index", "--assume-unchanged", "result.txt"],
    );
    std::fs::write(f.repo.join("result.txt"), "uncommitted\n").unwrap();
    assert!(
        workspace
            .collect(&command, &target(), &mut cancel, Duration::from_secs(20))
            .await
            .is_err()
    );
    std::fs::write(f.repo.join("result.txt"), "result\n").unwrap();
    git(
        &f.repo,
        &["update-index", "--no-assume-unchanged", "result.txt"],
    );
    std::fs::write(f.repo.join("left-behind.txt"), "untracked\n").unwrap();
    assert!(
        workspace
            .collect(&command, &target(), &mut cancel, Duration::from_secs(20))
            .await
            .is_err()
    );
}
#[tokio::test]
async fn a_worker_advanced_from_the_seed_receives_the_exact_canonical_base() {
    let f = Fixture::new();
    let seed = f.base.clone();
    std::fs::write(f.repo.join("advance.txt"), "canonical advance\n").unwrap();
    git(&f.repo, &["add", "advance.txt"]);
    git(&f.repo, &["commit", "-m", "advance"]);
    let base = git(&f.repo, &["rev-parse", "HEAD"]);
    let bundle = f.root.join("advance.bundle");
    git(
        &f.repo,
        &[
            "bundle",
            "create",
            bundle.to_str().unwrap(),
            "HEAD",
            &format!("^{seed}"),
        ],
    );
    git(&f.repo, &["checkout", "-b", "agentbox/fresh", &seed]);
    let workspace = WorkerWorkspace::new(
        &attempt(),
        f.repo.to_str().unwrap(),
        &base,
        &seed,
        "Fixture",
        "fixture@example.invalid",
    )
    .unwrap();
    let command = Sandbox {
        home: f.home.clone(),
    };
    let (_signal, mut cancel) = watch::channel(false);
    workspace
        .initialize(
            &command,
            &target(),
            std::fs::read(bundle).unwrap(),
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
