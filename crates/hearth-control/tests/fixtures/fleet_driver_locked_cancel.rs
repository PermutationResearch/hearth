//! Durable cancellation must stop an owned home command waiting for publication.
use super::{Journey, git};
use hearth_control::principal::Principal;
use std::io::Write;
use std::os::unix::fs::MetadataExt;
use std::path::Path;
use std::process::{Child, Command, Stdio};
use std::time::Duration;
use tokio::sync::watch;
use uuid::Uuid;

/// Own the lock holder through release and wait, including assertion unwinds.
struct PublicationLock {
    child: Child,
    key: String,
}
impl PublicationLock {
    async fn acquire(repository: &Path) -> Self {
        let path = repository.join(".git/hearth-fleet-publication.lock");
        let marker = repository.parent().unwrap().join("publication-lock-ready");
        let child = Command::new("bash")
            .args([
                "--noprofile",
                "--norc",
                "-c",
                "exec 9>\"$1\"; flock -x 9; printf ready >\"$2\"; read -r release || true",
                "fixture-publication-lock",
            ])
            .arg(&path)
            .arg(&marker)
            .stdin(Stdio::piped())
            .stdout(Stdio::null())
            .stderr(Stdio::inherit())
            .spawn()
            .unwrap();
        let mut owned = Self {
            child,
            key: String::new(),
        };
        tokio::time::timeout(Duration::from_secs(5), async {
            while !marker.is_file() {
                assert!(
                    owned.child.try_wait().unwrap().is_none(),
                    "lock holder exited"
                );
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        })
        .await
        .expect("owned flock holder acquired canonical publication lock");
        let metadata = std::fs::metadata(path).unwrap();
        let dev = metadata.dev();
        // /proc/locks identifies files by Linux major:minor:inode.
        let major = (dev >> 8 & 0xfff) | (dev >> 32 & 0xfffff000);
        let minor = (dev & 0xff) | (dev >> 12 & 0xffffff00);
        owned.key = format!("{major:02x}:{minor:02x}:{}", metadata.ino());
        owned
    }
    fn has_waiter(&self) -> bool {
        std::fs::read_to_string("/proc/locks")
            .expect("Linux task-VM kernel lock inventory")
            .lines()
            .any(|line| {
                line.split_whitespace().any(|field| field == "->")
                    && line.split_whitespace().any(|field| field == self.key)
            })
    }
    async fn release_and_join(&mut self) {
        if let Some(mut input) = self.child.stdin.take() {
            input.write_all(b"release\n").unwrap();
        }
        tokio::time::timeout(Duration::from_secs(5), async {
            loop {
                if let Some(status) = self.child.try_wait().unwrap() {
                    assert!(status.success(), "lock holder exited: {status}");
                    return;
                }
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        })
        .await
        .expect("owned publication lock holder joined");
    }
}
impl Drop for PublicationLock {
    fn drop(&mut self) {
        if self.child.try_wait().ok().flatten().is_none() {
            let _ = self.child.kill();
        }
        let _ = self.child.wait();
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn durable_cancel_joins_home_command_blocked_on_canonical_publication_lock() {
    let f = Journey::new(1, false, false).await;
    let mut lock = PublicationLock::acquire(&f.canonical).await;
    let (signal, cancel) = watch::channel(false);
    let runtime = f.runtime.clone();
    let threads = f.threads.clone();
    f.park(&f.attempts[0]).await;
    let attempt = f.approve(&f.attempts[0]).await;
    let mut driver =
        tokio::spawn(async move { runtime.execute_attempt(threads, attempt, cancel).await });
    // Both durable verification and a kernel-observed blocked flock are required:
    // elapsed time alone cannot establish that a canonical RPC is in flight.
    let boundary = tokio::time::timeout(Duration::from_secs(60), async {
        loop {
            let c = f.w.h.db.connect().await;
            let verified: bool = c
                .query_one(
                    "SELECT EXISTS(SELECT 1 FROM fleet_integrations WHERE attempt_id=$1 AND state='verified')",
                    &[&f.attempts[0].id],
                )
                .await
                .unwrap()
                .get(0);
            drop(c);
            if verified && lock.has_waiter() {
                break;
            }
            if driver.is_finished() {
                break;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        lock.has_waiter() && !driver.is_finished()
    })
    .await;
    let boundary_reached = matches!(boundary, Ok(true));
    let c = f.w.h.db.connect().await;
    let user: Uuid = c
        .query_one("SELECT started_by FROM fleet_runs WHERE id=$1", &[&f.run])
        .await
        .unwrap()
        .get(0);
    drop(c);
    // Deliberately leave the process-local watch false. Durable authority must
    // propagate into the already-running home RPC without supervisor assistance.
    f.runtime
        .store
        .cancel(
            &Principal::User {
                id: user,
                instance_admin: false,
                via: hearth_control::principal::Via::Internal,
            },
            f.run,
        )
        .await
        .unwrap();
    let joined = tokio::time::timeout(Duration::from_secs(8), &mut driver).await;
    let joined_while_locked = joined.is_ok();
    let rejected = matches!(&joined, Ok(Ok(Err(_))));
    if !joined_while_locked {
        driver.abort();
        let _ = driver.await;
    }
    let waiter_gone = !lock.has_waiter();
    let before_release = git(&f.canonical, &["rev-parse", "HEAD"]);
    lock.release_and_join().await;
    // Probe through a fresh authorized home command after releasing the lock.
    // This also establishes that the home transport remains usable after joining
    // the cancelled command, before inspecting its canonical effects.
    let c = f.w.h.db.connect().await;
    let coordinator: Uuid = c
        .query_one("SELECT coordinator FROM fleet_runs WHERE id=$1", &[&f.run])
        .await
        .unwrap()
        .get(0);
    let published: i64 = c
        .query_one(
            "SELECT count(*) FROM fleet_integrations WHERE attempt_id=$1 AND state='published'",
            &[&f.attempts[0].id],
        )
        .await
        .unwrap()
        .get(0);
    drop(c);
    let probe = super::IntegrationExecutor::execute(
        &super::HomeIntegrationExecutor::new(f.threads.clone(), coordinator),
        "printf 'joined-home-probe\\n'",
        Duration::from_secs(5),
    )
    .await;
    let after_release = git(&f.canonical, &["rev-parse", "HEAD"]);
    let open = f.open_tasks().await;
    let first_exists = f.canonical.join("first.txt").exists();
    let base = f.base.clone();
    tokio::time::timeout(Duration::from_secs(10), f.threads.idle_for_tests())
        .await
        .expect("all built-in worker tasks joined");
    drop(signal);
    f.close().await;
    assert!(
        boundary_reached,
        "verified driver reached canonical lock wait"
    );
    assert!(
        joined_while_locked,
        "durable cancel must join home RPC before lock release"
    );
    assert!(
        rejected,
        "cancelled production driver must reject publication"
    );
    assert!(
        waiter_gone,
        "no orphaned canonical command remains blocked on flock"
    );
    let probe = probe.expect("fresh authorized home probe completes after cancellation");
    assert_eq!(probe.status, Some(0));
    assert_eq!(probe.stdout, b"joined-home-probe\n");
    assert_eq!(before_release, base);
    assert_eq!(
        after_release, base,
        "releasing the lock cannot publish cancelled work"
    );
    assert!(!first_exists);
    assert_eq!(published, 0);
    assert_eq!(open, 1, "cancelled attempt cannot close its managed task");
}
