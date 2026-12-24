//! Upstream sync end to end through its public seams: a real upstream, a fork
//! carrying an agent's commit, real PostgreSQL, and fleet integration's fixed
//! scripts run locally. Those scripts need GNU coreutils (`du -sb`) and
//! `flock`, so like the fleet integration suites this runs on Linux only.
#![cfg(target_os = "linux")]
use crate::common;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use common::TestDb;
use hearth_control::fleet::integration::{CommandResult, IntegrationExecutor};
use hearth_control::principal::Principal;
use hearth_control::upstream::SyncState;
use hearth_control::upstream::driver::{self, Home};
use hearth_control::upstream::fetch::Fetcher;
use hearth_control::upstream::store::{NewGrant, UpstreamStore};
use hearth_control::{Error, Result};
use uuid::Uuid;

const UPSTREAM: &str = "https://github.com/acme/tool";

/// Runs scripts locally as the test user. Optionally loses the first
/// publication reply, or revokes the grant while its checks run.
#[derive(Clone, Default)]
struct Local {
    lose_publication: Arc<AtomicBool>,
    revoke_during_checks: Option<(Arc<UpstreamStore>, Principal, Uuid)>,
}

#[async_trait::async_trait]
impl IntegrationExecutor for Local {
    async fn execute(&self, script: &str, timeout: Duration) -> Result<CommandResult> {
        self.execute_with_input(script, Vec::new(), timeout).await
    }
}

#[async_trait::async_trait]
impl Home for Local {
    async fn execute_with_input(
        &self,
        script: &str,
        input: Vec<u8>,
        timeout: Duration,
    ) -> Result<CommandResult> {
        if script.contains("\nVERIFY=")
            && let Some((store, who, grant)) = &self.revoke_during_checks
        {
            store.revoke(who, *grant).await?;
        }
        let mut command = tokio::process::Command::new("bash");
        command
            .arg("-c")
            .arg(script)
            .stdin(std::process::Stdio::piped())
            .stdout(std::process::Stdio::piped())
            .stderr(std::process::Stdio::piped())
            .kill_on_drop(true);
        let mut child = command.spawn()?;
        if let Some(mut stdin) = child.stdin.take() {
            use tokio::io::AsyncWriteExt;
            stdin.write_all(&input).await?;
        }
        let output = tokio::time::timeout(timeout, child.wait_with_output())
            .await
            .map_err(|_| Error::Host("test command timed out".into()))??;
        if script.contains("\nINTENT_FILE=") && self.lose_publication.swap(false, Ordering::SeqCst)
        {
            return Err(Error::Host("the publication reply was lost".into()));
        }
        Ok(CommandResult {
            status: output.status.code(),
            stdout: output.stdout,
            stderr: output.stderr,
        })
    }
}

/// Removes the fixture's directory; separate from `Fixture` so a test can
/// still move `db` out of it to drop the database.
struct Cleanup(PathBuf);

impl Drop for Cleanup {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

struct Fixture {
    db: TestDb,
    store: Arc<UpstreamStore>,
    owner: Principal,
    thread: Uuid,
    root: PathBuf,
    upstream: PathBuf,
    fork: PathBuf,
    basis: String,
    _cleanup: Cleanup,
}

impl Fixture {
    async fn new() -> Self {
        let root = std::env::temp_dir().join(format!("hearth-upstream-e2e-{}", Uuid::new_v4()));
        let upstream = root.join("upstream");
        let fork = root.join("fork");
        std::fs::create_dir_all(&upstream).unwrap();
        git(&upstream, &["init", "--template=", "-b", "main"]);
        identity(&upstream);
        std::fs::write(upstream.join("shared.txt"), "upstream line\n").unwrap();
        git(&upstream, &["add", "shared.txt"]);
        git(&upstream, &["commit", "-m", "upstream base"]);
        let basis = git(&upstream, &["rev-parse", "HEAD"]);
        let status = Command::new("git")
            .args(["clone", "--quiet", "--template=", "--no-local"])
            .arg(&upstream)
            .arg(&fork)
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .env("GIT_CONFIG_GLOBAL", "/dev/null")
            .status()
            .unwrap();
        assert!(status.success());
        identity(&fork);
        std::fs::write(fork.join("agent.txt"), "an agent's change\n").unwrap();
        git(&fork, &["add", "agent.txt"]);
        git(&fork, &["commit", "-m", "agent change"]);
        // Fleet integration publishes into a checked-out branch it can see is clean.
        git(&fork, &["remote", "remove", "origin"]);

        let db = TestDb::new().await;
        let c = db.connect().await;
        let (owner, team, machine, host, thread) = (
            Uuid::new_v4(),
            Uuid::new_v4(),
            Uuid::new_v4(),
            Uuid::new_v4(),
            Uuid::new_v4(),
        );
        c.execute(
            "INSERT INTO users(id,oidc_issuer,oidc_subject) VALUES($1,'fixture','owner')",
            &[&owner],
        )
        .await
        .unwrap();
        c.execute(
            "INSERT INTO teams(id,slug,name) VALUES($1,'up','Upstream')",
            &[&team],
        )
        .await
        .unwrap();
        c.execute(
            "INSERT INTO team_members(team_id,user_id,role) VALUES($1,$2,'owner')",
            &[&team, &owner],
        )
        .await
        .unwrap();
        c.execute("INSERT INTO hosts(id,name,ssh_user,ssh_address,ssh_port,ssh_host_key,region,arch) VALUES($1,'fixture','root','127.0.0.1',22,'fixture','local','aarch64')", &[&host]).await.unwrap();
        c.execute("INSERT INTO machines(id,team_id,name,host_id,host_machine_name,image,vcpus,mem_mib,state) VALUES($1,$2,'dev',$3,'m-000000000001','fixture',1,128,'stopped')", &[&machine,&team,&host]).await.unwrap();
        c.execute(
            "INSERT INTO machine_grants(machine_id,user_id,role) VALUES($1,$2,'owner')",
            &[&machine, &owner],
        )
        .await
        .unwrap();
        let workdir = fork.to_string_lossy().into_owned();
        c.execute("INSERT INTO threads(id,team_id,machine_id,started_by,title,model,profile_digest,workdir) VALUES($1,$2,$3,$4,'Fork','fixture','fixture',$5)", &[&thread,&team,&machine,&owner,&workdir]).await.unwrap();
        drop(c);
        let store = Arc::new(UpstreamStore::new(
            db.pool.clone(),
            vec!["github.com".into()],
        ));
        Self {
            db,
            store,
            owner: Principal::User {
                id: owner,
                instance_admin: false,
                via: hearth_control::principal::Via::Internal,
            },
            thread,
            _cleanup: Cleanup(root.clone()),
            root,
            upstream,
            fork,
            basis,
        }
    }

    async fn grant(&self, checks: &[&str]) -> Uuid {
        self.store
            .create_grant(
                &self.owner,
                self.thread,
                NewGrant {
                    upstream_url: UPSTREAM.into(),
                    upstream_ref: "refs/heads/main".into(),
                    target_ref: "refs/heads/main".into(),
                    artifact_root: self.root.join("artifacts").to_string_lossy().into_owned(),
                    checks: checks.iter().map(|c| (*c).to_owned()).collect(),
                    check_timeout_secs: 60,
                    schedule: None,
                    time_zone: None,
                    basis: Some(self.basis.clone()),
                },
            )
            .await
            .unwrap()
    }

    fn fetcher(&self) -> Fetcher {
        Fetcher::with_local_upstreams(
            self.root.join("mirrors"),
            vec!["github.com".into()],
            1 << 30,
            vec![(UPSTREAM.into(), self.upstream.clone())],
        )
    }

    fn upstream_commit(&self, file: &str, body: &str) -> String {
        std::fs::write(self.upstream.join(file), body).unwrap();
        git(&self.upstream, &["add", "--", file]);
        git(&self.upstream, &["commit", "-m", file]);
        git(&self.upstream, &["rev-parse", "HEAD"])
    }

    /// Request one sync and run it with `home`.
    async fn sync(&self, grant: Uuid, home: Local) -> SyncState {
        self.store.request_sync(&self.owner, grant).await.unwrap();
        let claim = self
            .store
            .claim(Uuid::new_v4(), Duration::from_secs(600))
            .await
            .unwrap()
            .expect("the requested sync is claimed");
        driver::run(&self.store, &self.fetcher(), home, &claim)
            .await
            .unwrap()
    }

    fn fork_head(&self) -> String {
        git(&self.fork, &["rev-parse", "refs/heads/main"])
    }
}

fn identity(repo: &Path) {
    git(repo, &["config", "user.name", "Hearth Test"]);
    git(
        repo,
        &["config", "user.email", "hearth-test@example.invalid"],
    );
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

fn parents(repo: &Path, commit: &str) -> Vec<String> {
    git(repo, &["rev-list", "--parents", "-n", "1", commit])
        .split(' ')
        .skip(1)
        .map(str::to_owned)
        .collect()
}

#[tokio::test]
async fn a_clean_upstream_merges_checks_and_publishes_at_the_recorded_head() {
    let f = Fixture::new().await;
    let grant = f
        .grant(&["test -f upstream.txt", "test -f agent.txt"])
        .await;
    let before = f.fork_head();
    let upstream = f.upstream_commit("upstream.txt", "new upstream work\n");
    assert_eq!(f.sync(grant, Local::default()).await, SyncState::Published);
    let after = f.fork_head();
    assert_eq!(
        parents(&f.fork, &after),
        [before, upstream.clone()],
        "a two-parent merge onto the fork"
    );
    let message = git(&f.fork, &["log", "-1", "--format=%s", &after]);
    assert_eq!(
        message,
        format!("Merge upstream refs/heads/main at {}", &upstream[..12])
    );
    let grants = f.store.grants_for_thread(&f.owner, f.thread).await.unwrap();
    assert_eq!(
        grants[0]["basis"], upstream,
        "the merged upstream commit becomes the basis"
    );
    assert_eq!(
        f.sync(grant, Local::default()).await,
        SyncState::UpToDate,
        "nothing new upstream"
    );
    assert_eq!(f.fork_head(), after, "an up-to-date sync merges nothing");
    f.db.drop_db().await;
}

#[tokio::test]
async fn an_upstream_the_branch_already_contains_is_up_to_date() {
    let f = Fixture::new().await;
    let grant = f.grant(&["true"]).await;
    f.upstream_commit("upstream.txt", "merged by hand\n");
    git(
        &f.fork,
        &["fetch", "--quiet", f.upstream.to_str().unwrap(), "main"],
    );
    git(&f.fork, &["merge", "--quiet", "--no-edit", "FETCH_HEAD"]);
    let head = f.fork_head();
    assert_eq!(f.sync(grant, Local::default()).await, SyncState::UpToDate);
    assert_eq!(f.fork_head(), head);
    f.db.drop_db().await;
}

#[tokio::test]
async fn a_conflicting_upstream_publishes_nothing() {
    let f = Fixture::new().await;
    let grant = f.grant(&["true"]).await;
    std::fs::write(f.fork.join("shared.txt"), "the agent's version\n").unwrap();
    git(&f.fork, &["commit", "-qam", "agent edits shared"]);
    let head = f.fork_head();
    f.upstream_commit("shared.txt", "upstream's version\n");
    assert_eq!(f.sync(grant, Local::default()).await, SyncState::Conflict);
    assert_eq!(
        f.fork_head(),
        head,
        "a conflict leaves the branch where it was"
    );
    f.db.drop_db().await;
}

#[tokio::test]
async fn failing_checks_publish_nothing_and_keep_their_log() {
    let f = Fixture::new().await;
    let grant = f.grant(&["echo checking; test -f never-there.txt"]).await;
    let head = f.fork_head();
    f.upstream_commit("upstream.txt", "work\n");
    assert_eq!(
        f.sync(grant, Local::default()).await,
        SyncState::CheckFailed
    );
    assert_eq!(f.fork_head(), head);
    let syncs = f.store.syncs(&f.owner, grant).await.unwrap();
    let detail = syncs[0]["detail"].as_str().unwrap();
    let log = detail.rsplit(' ').next().unwrap();
    assert!(
        std::fs::read_to_string(log).unwrap().contains("checking"),
        "the failing log is kept"
    );
    f.db.drop_db().await;
}

#[tokio::test]
async fn a_branch_that_moves_during_the_checks_is_merged_again_from_its_new_head() {
    let f = Fixture::new().await;
    let mark = f.root.join("moved-once");
    let fork = f.fork.to_string_lossy().into_owned();
    // The first run of the checks moves the branch, as an agent publishing would.
    let check = format!(
        "if [ ! -e '{}' ]; then touch '{}'; git -C '{fork}' -c user.name=x -c user.email=x@example.invalid commit -q --allow-empty -m moved; fi",
        mark.display(),
        mark.display()
    );
    let grant = f.grant(&[&check]).await;
    let upstream = f.upstream_commit("upstream.txt", "work\n");
    assert_eq!(f.sync(grant, Local::default()).await, SyncState::Published);
    let head = f.fork_head();
    let merged = parents(&f.fork, &head);
    assert_eq!(merged[1], upstream);
    assert_eq!(
        git(&f.fork, &["log", "-1", "--format=%s", &merged[0]]),
        "moved",
        "re-prepared on the moved head"
    );
    f.db.drop_db().await;
}

#[tokio::test]
async fn a_lost_publication_reply_is_reconciled_and_never_replayed() {
    let f = Fixture::new().await;
    let grant = f.grant(&["true"]).await;
    let before = f.fork_head();
    f.upstream_commit("upstream.txt", "work\n");
    let home = Local {
        lose_publication: Arc::new(AtomicBool::new(true)),
        ..Local::default()
    };
    assert_eq!(f.sync(grant, home).await, SyncState::Published);
    let head = f.fork_head();
    assert_eq!(
        parents(&f.fork, &head)[0],
        before,
        "exactly one merge commit was published"
    );
    f.db.drop_db().await;
}

#[tokio::test]
async fn a_grant_revoked_during_its_checks_publishes_nothing() {
    let f = Fixture::new().await;
    let grant = f.grant(&["true"]).await;
    let head = f.fork_head();
    f.upstream_commit("upstream.txt", "work\n");
    let home = Local {
        revoke_during_checks: Some((f.store.clone(), f.owner.clone(), grant)),
        ..Local::default()
    };
    assert_eq!(f.sync(grant, home).await, SyncState::Failed);
    assert_eq!(f.fork_head(), head);
    f.db.drop_db().await;
}
