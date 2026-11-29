//! Public fetch behavior against local repositories; no remote network is used.
use crate::common;

use std::path::Path;
use std::process::Command;

use common::TempDir;
use hearth_control::upstream::fetch::Fetcher;
use sha2::Digest;
use uuid::Uuid;

const URL: &str = "https://github.com/acme/tool";

fn git(repo: &Path, args: &[&str]) -> String {
    let result = Command::new("git")
        .current_dir(repo)
        .args(args)
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .env("GIT_CONFIG_GLOBAL", "/dev/null")
        .output()
        .unwrap();
    assert!(
        result.status.success(),
        "git failed: {}",
        String::from_utf8_lossy(&result.stderr)
    );
    String::from_utf8(result.stdout).unwrap().trim().to_owned()
}

async fn fetch(attributes_path: &str, attributes: &str) -> hearth_control::Result<String> {
    let root = TempDir::new();
    let repo = root.0.join("repo");
    std::fs::create_dir_all(&repo).unwrap();
    git(&repo, &["init", "--template=", "-b", "main"]);
    git(&repo, &["config", "user.name", "Fixture"]);
    git(&repo, &["config", "user.email", "fixture@example.test"]);
    let file = repo.join(attributes_path);
    std::fs::create_dir_all(file.parent().unwrap()).unwrap();
    std::fs::write(file, attributes).unwrap();
    git(&repo, &["add", "--", "."]);
    git(&repo, &["commit", "-m", "attributes"]);
    Fetcher::with_local_upstreams(
        root.0.join("mirrors"),
        vec!["github.com".into()],
        1 << 30,
        vec![(URL.into(), repo)],
    )
    .fetch(Uuid::new_v4(), URL, "refs/heads/main")
    .await
}

#[tokio::test]
async fn nested_lfs_attributes_are_refused() {
    for path in [
        ".gitattributes",
        "assets space/deeper/.gitattributes",
        "odd\nname/.gitattributes",
    ] {
        let result = fetch(path, "*.bin filter=lfs diff=lfs merge=lfs -text\n").await;
        assert!(
            matches!(result, Err(hearth_control::Error::Invalid(ref message)) if message.contains("Git LFS")),
            "LFS must be refused for {path:?}: {result:?}"
        );
    }
}

#[tokio::test]
async fn ordinary_nested_attributes_are_accepted() {
    fetch("assets space/deeper/.gitattributes", "*.txt text eol=lf\n")
        .await
        .unwrap();
}

#[tokio::test]
async fn bundle_distinguishes_unrelated_history_from_git_failure() {
    let root = TempDir::new();
    let repo = root.0.join("repo");
    std::fs::create_dir_all(&repo).unwrap();
    git(&repo, &["init", "--template=", "-b", "main"]);
    git(&repo, &["config", "user.name", "Fixture"]);
    git(&repo, &["config", "user.email", "fixture@example.test"]);
    std::fs::write(repo.join("main.txt"), "main").unwrap();
    git(&repo, &["add", "."]);
    git(&repo, &["commit", "-m", "main"]);
    let main = git(&repo, &["rev-parse", "HEAD"]);
    git(&repo, &["checkout", "--orphan", "other"]);
    git(&repo, &["rm", "-rf", "."]);
    std::fs::write(repo.join("other.txt"), "other").unwrap();
    git(&repo, &["add", "."]);
    git(&repo, &["commit", "-m", "other"]);
    let other = git(&repo, &["rev-parse", "HEAD"]);
    let fetcher = Fetcher::with_local_upstreams(
        root.0.join("mirrors"),
        vec!["github.com".into()],
        1 << 30,
        vec![(URL.into(), repo)],
    );
    let grant = Uuid::new_v4();
    fetcher.fetch(grant, URL, "refs/heads/main").await.unwrap();
    fetcher.fetch(grant, URL, "refs/heads/other").await.unwrap();
    let unrelated = fetcher.bundle(grant, &main, Some(&other)).await;
    assert!(
        matches!(unrelated, Err(hearth_control::Error::Conflict(_))),
        "unrelated history must require a new basis: {unrelated:?}"
    );
    let bundle = fetcher.bundle(grant, &main, None).await.unwrap();
    assert!(
        bundle.bytes.starts_with(b"# v"),
        "a valid bundle should remain deliverable"
    );
    assert_eq!(
        bundle.sha256,
        format!("{:x}", sha2::Sha256::digest(&bundle.bytes))
    );
    let missing = fetcher.bundle(grant, &main, Some(&"f".repeat(40))).await;
    assert!(
        matches!(missing, Err(hearth_control::Error::Host(_))),
        "a missing basis is a Git failure: {missing:?}"
    );
}

#[cfg(unix)]
#[tokio::test]
async fn oversized_bundle_reader_stops_before_the_stream_ends() {
    use std::os::unix::fs::PermissionsExt;
    use std::sync::Arc;
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::time::Duration;

    const CHILD: &str = "HEARTH_BUNDLE_LIMIT_CHILD";
    const MARKER: &str = "HEARTH_BUNDLE_FIFO_MARKER";
    if std::env::var_os(CHILD).is_none() {
        let root = TempDir::new();
        let fake = root.0.join("git");
        std::fs::write(
            &fake,
            r##"#!/bin/sh
while [ "$#" -gt 0 ]; do
  if [ "$1" = bundle ] && [ "${2-}" = create ]; then
    /usr/bin/mkfifo "$3" || exit 1
    printf '%s' "$3" > __MARKER__
    exit 0
  fi
  shift
done
exit 0
"##
            .replace(
                "__MARKER__",
                &hearth_control::sshexec::quote(root.0.join("marker").to_str().unwrap()),
            ),
        )
        .unwrap();
        std::fs::set_permissions(&fake, std::fs::Permissions::from_mode(0o700)).unwrap();
        let path = format!("{}:/usr/bin:/bin", root.0.display());
        let mut child = tokio::process::Command::new(std::env::current_exe().unwrap());
        child
            .args([
                "--exact",
                "oversized_bundle_reader_stops_before_the_stream_ends",
                "--nocapture",
            ])
            .env(CHILD, "1")
            .env(MARKER, root.0.join("marker"))
            .env("PATH", path)
            .kill_on_drop(true);
        let output = tokio::time::timeout(Duration::from_secs(15), child.output())
            .await
            .expect("bundle limit subprocess did not stop")
            .unwrap();
        assert!(
            output.status.success(),
            "bundle limit subprocess failed: {} {}",
            String::from_utf8_lossy(&output.stdout),
            String::from_utf8_lossy(&output.stderr)
        );
        return;
    }

    let root = TempDir::new();
    let marker = std::path::PathBuf::from(std::env::var_os(MARKER).unwrap());
    let stop = Arc::new(AtomicBool::new(false));
    let writer_stop = stop.clone();
    let writer = tokio::task::spawn_blocking(move || {
        use std::io::Write;
        for _ in 0..500 {
            if marker.exists() {
                break;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        let path = std::fs::read_to_string(marker).expect("git fixture did not create its pipe");
        let mut pipe = std::fs::OpenOptions::new().write(true).open(path).unwrap();
        let chunk = [0_u8; 64 * 1024];
        for _ in 0..1025 {
            if pipe.write_all(&chunk).is_err() {
                return;
            }
            std::thread::sleep(Duration::from_millis(1));
        }
        while !writer_stop.load(Ordering::Relaxed) {
            std::thread::sleep(Duration::from_millis(10));
        }
    });
    let fetcher = Fetcher::new(
        root.0.join("mirrors"),
        vec![],
        1 << 30,
        Duration::from_secs(10),
    );
    let mut task =
        tokio::spawn(async move { fetcher.bundle(Uuid::new_v4(), &"a".repeat(40), None).await });
    let result = tokio::time::timeout(Duration::from_secs(5), &mut task).await;
    stop.store(true, Ordering::Relaxed);
    writer.await.unwrap();
    let outcome = match result {
        Ok(result) => result.unwrap(),
        Err(_) => {
            let _ = task.await.unwrap();
            panic!("reader waited for the oversized stream to end");
        }
    };
    assert!(
        matches!(outcome, Err(hearth_control::Error::Invalid(ref message)) if message.contains("exceeds")),
        "oversized input must be refused: {outcome:?}"
    );
}
