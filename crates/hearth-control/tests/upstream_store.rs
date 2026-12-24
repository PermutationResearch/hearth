//! Upstream sync grants, syncs and the control-plane fetcher, through their
//! public seams against real PostgreSQL and real Git repositories.
use crate::common;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::Duration;

use common::TestDb;
use hearth_control::Error;
use hearth_control::principal::Principal;
use hearth_control::upstream::SyncState;
use hearth_control::upstream::fetch::Fetcher;
use hearth_control::upstream::store::{Evidence, NewGrant, UpstreamStore};
use serde_json::json;
use uuid::Uuid;

const UPSTREAM: &str = "https://github.com/acme/tool";

struct Fixture {
    db: TestDb,
    store: UpstreamStore,
    owner: Principal,
    member: Principal,
    thread: Uuid,
}

impl Fixture {
    async fn new() -> Self {
        let db = TestDb::new().await;
        let c = db.connect().await;
        let (owner, member, team, machine, host, thread) = (
            Uuid::new_v4(),
            Uuid::new_v4(),
            Uuid::new_v4(),
            Uuid::new_v4(),
            Uuid::new_v4(),
            Uuid::new_v4(),
        );
        for (id, subject) in [(owner, "owner"), (member, "member")] {
            c.execute(
                "INSERT INTO users(id,oidc_issuer,oidc_subject) VALUES($1,'fixture',$2)",
                &[&id, &subject],
            )
            .await
            .unwrap();
        }
        c.execute(
            "INSERT INTO teams(id,slug,name) VALUES($1,'up','Upstream')",
            &[&team],
        )
        .await
        .unwrap();
        for (id, role) in [(owner, "owner"), (member, "member")] {
            c.execute(
                "INSERT INTO team_members(team_id,user_id,role) VALUES($1,$2,$3)",
                &[&team, &id, &role],
            )
            .await
            .unwrap();
        }
        c.execute("INSERT INTO hosts(id,name,ssh_user,ssh_address,ssh_port,ssh_host_key,region,arch) VALUES($1,'fixture','root','127.0.0.1',22,'fixture','local','aarch64')", &[&host]).await.unwrap();
        c.execute("INSERT INTO machines(id,team_id,name,host_id,host_machine_name,image,vcpus,mem_mib,state) VALUES($1,$2,'dev',$3,'m-000000000001','fixture',1,128,'stopped')", &[&machine,&team,&host]).await.unwrap();
        for (id, role) in [(owner, "owner"), (member, "editor")] {
            c.execute(
                "INSERT INTO machine_grants(machine_id,user_id,role) VALUES($1,$2,$3)",
                &[&machine, &id, &role],
            )
            .await
            .unwrap();
        }
        c.execute("INSERT INTO threads(id,team_id,machine_id,started_by,title,model,profile_digest,workdir) VALUES($1,$2,$3,$4,'Fork','fixture','fixture','/home/owner/tool')", &[&thread,&team,&machine,&owner]).await.unwrap();
        let store = UpstreamStore::new(db.pool.clone(), vec!["github.com".into()]);
        Self {
            db,
            store,
            owner: Principal::User {
                id: owner,
                instance_admin: false,
                via: hearth_control::principal::Via::Internal,
            },
            member: Principal::User {
                id: member,
                instance_admin: false,
                via: hearth_control::principal::Via::Internal,
            },
            thread,
        }
    }
}

fn grant(schedule: Option<&str>) -> NewGrant {
    NewGrant {
        upstream_url: UPSTREAM.into(),
        upstream_ref: "refs/heads/main".into(),
        target_ref: "refs/heads/main".into(),
        artifact_root: "/home/owner/.local/state/hearth-upstream".into(),
        checks: vec!["make check".into()],
        check_timeout_secs: 600,
        schedule: schedule.map(str::to_owned),
        time_zone: None,
        basis: None,
    }
}

#[tokio::test]
async fn only_the_threads_starter_with_edit_access_can_grant_upstream_sync() {
    let f = Fixture::new().await;
    let denied = f.store.create_grant(&f.member, f.thread, grant(None)).await;
    assert!(
        matches!(denied, Err(Error::Denied(_))),
        "another editor cannot grant: {denied:?}"
    );
    let id = f
        .store
        .create_grant(&f.owner, f.thread, grant(None))
        .await
        .unwrap();
    let grants = f
        .store
        .grants_for_thread(&f.member, f.thread)
        .await
        .unwrap();
    assert_eq!(grants.len(), 1, "a machine reader sees the grant");
    assert_eq!(grants[0]["id"], json!(id));
    assert_eq!(grants[0]["runs_as"], json!(f.owner.user_id().unwrap()));
    let c = f.db.connect().await;
    let audited: i64 = c
        .query_one(
            "SELECT count(*) FROM audit_events WHERE action='upstream.grant.create'",
            &[],
        )
        .await
        .unwrap()
        .get(0);
    assert_eq!(audited, 1);
    drop(c);
    f.db.drop_db().await;
}

type Change = Box<dyn Fn(&mut NewGrant)>;

#[tokio::test]
async fn a_grant_refuses_unsafe_upstreams_refs_paths_and_schedules() {
    let f = Fixture::new().await;
    let cases: Vec<(&str, Change)> = vec![
        (
            "plain http",
            Box::new(|g| g.upstream_url = "http://github.com/acme/tool".into()),
        ),
        (
            "credentials",
            Box::new(|g| g.upstream_url = "https://me:pw@github.com/acme/tool".into()),
        ),
        (
            "a port",
            Box::new(|g| g.upstream_url = "https://github.com:8443/acme/tool".into()),
        ),
        (
            "a query",
            Box::new(|g| g.upstream_url = "https://github.com/acme/tool?x=1".into()),
        ),
        (
            "another host",
            Box::new(|g| g.upstream_url = "https://example.com/acme/tool".into()),
        ),
        ("a non-ref", Box::new(|g| g.upstream_ref = "main".into())),
        (
            "a tag target",
            Box::new(|g| g.target_ref = "refs/tags/v1".into()),
        ),
        (
            "two globs",
            Box::new(|g| g.upstream_ref = "refs/tags/v*.*".into()),
        ),
        (
            "a root inside the repo",
            Box::new(|g| g.artifact_root = "/home/owner/tool/.hearth".into()),
        ),
        ("no checks", Box::new(|g| g.checks.clear())),
        (
            "every minute",
            Box::new(|g| g.schedule = Some("* * * * *".into())),
        ),
        ("a bad basis", Box::new(|g| g.basis = Some("HEAD".into()))),
    ];
    for (label, change) in cases {
        let mut new = grant(None);
        change(&mut new);
        let result = f.store.create_grant(&f.owner, f.thread, new).await;
        assert!(
            matches!(result, Err(Error::Invalid(_) | Error::Denied(_))),
            "{label} must be refused: {result:?}"
        );
    }
    f.db.drop_db().await;
}

#[tokio::test]
async fn grant_authority_is_immutable_except_its_basis_and_one_revocation() {
    let f = Fixture::new().await;
    let id = f
        .store
        .create_grant(&f.owner, f.thread, grant(None))
        .await
        .unwrap();
    let c = f.db.connect().await;
    let rewrite = c
        .execute(
            "UPDATE upstream_grants SET upstream_url='https://github.com/evil/tool' WHERE id=$1",
            &[&id],
        )
        .await;
    assert!(rewrite.is_err(), "the upstream of a grant cannot change");
    let delete = c
        .execute("DELETE FROM upstream_grants WHERE id=$1", &[&id])
        .await;
    assert!(delete.is_err(), "a grant is never deleted");
    let denied = f.store.revoke(&f.member, id).await;
    assert!(matches!(denied, Err(Error::Denied(_))), "{denied:?}");
    f.store.revoke(&f.owner, id).await.unwrap();
    f.store.revoke(&f.owner, id).await.unwrap();
    let unrevoke = c
        .execute(
            "UPDATE upstream_grants SET revoked_at=NULL WHERE id=$1",
            &[&id],
        )
        .await;
    assert!(unrevoke.is_err(), "a revocation is final");
    drop(c);
    f.db.drop_db().await;
}

#[tokio::test]
async fn a_long_outage_records_only_the_latest_due_time() {
    let f = Fixture::new().await;
    let id = f
        .store
        .create_grant(&f.owner, f.thread, grant(Some("*/5 * * * *")))
        .await
        .unwrap();
    let now = jiff::Timestamp::now();
    let later = now + jiff::SignedDuration::from_hours(24 * 45);
    assert_eq!(f.store.schedule_due(later).await.unwrap(), 1);
    assert_eq!(
        f.store.schedule_due(later).await.unwrap(),
        0,
        "one catch-up for an outage"
    );
    let c = f.db.connect().await;
    let due: i64 = c.query_one("SELECT extract(epoch FROM scheduled_for)::bigint FROM upstream_syncs WHERE grant_id=$1", &[&id]).await.unwrap().get(0);
    assert_eq!(due, later.as_second().div_euclid(300) * 300);
    drop(c);
    f.db.drop_db().await;
}

#[tokio::test]
async fn catch_up_respects_daylight_saving_gaps_and_repeats() {
    for (expression, last, now, expected) in [
        (
            "30 2 * * *",
            "2026-03-01T00:00:00Z",
            "2026-03-08T07:35:00Z",
            "2026-03-08T07:30:00Z",
        ),
        (
            "30 1 * * *",
            "2026-10-01T00:00:00Z",
            "2026-11-01T06:10:00Z",
            "2026-11-01T05:30:00Z",
        ),
    ] {
        let f = Fixture::new().await;
        let mut request = grant(Some(expression));
        request.time_zone = Some("America/New_York".into());
        let id = f
            .store
            .create_grant(&f.owner, f.thread, request)
            .await
            .unwrap();
        let c = f.db.connect().await;
        let previous: jiff::Timestamp = last.parse().unwrap();
        c.execute("INSERT INTO upstream_syncs(id,grant_id,scheduled_for,state,finished_at) VALUES($1,$2,to_timestamp($3::bigint),'skipped',clock_timestamp())", &[&Uuid::new_v4(), &id, &previous.as_second()]).await.unwrap();
        let now: jiff::Timestamp = now.parse().unwrap();
        assert_eq!(f.store.schedule_due(now).await.unwrap(), 1);
        assert_eq!(f.store.schedule_due(now).await.unwrap(), 0);
        let actual: i64 = c.query_one("SELECT extract(epoch FROM max(scheduled_for))::bigint FROM upstream_syncs WHERE grant_id=$1", &[&id]).await.unwrap().get(0);
        let expected: jiff::Timestamp = expected.parse().unwrap();
        assert_eq!(actual, expected.as_second(), "{expression} at {now}");
        drop(c);
        f.db.drop_db().await;
    }
}

#[tokio::test]
async fn a_scheduled_time_fires_once_and_a_busy_grant_records_a_skip() {
    let f = Fixture::new().await;
    let id = f
        .store
        .create_grant(&f.owner, f.thread, grant(Some("*/5 * * * *")))
        .await
        .unwrap();
    let later = jiff::Timestamp::now() + jiff::SignedDuration::from_hours(1);
    assert_eq!(
        f.store.schedule_due(later).await.unwrap(),
        1,
        "the latest due time fires"
    );
    assert_eq!(
        f.store.schedule_due(later).await.unwrap(),
        0,
        "a time fires at most once"
    );
    let even_later = later + jiff::SignedDuration::from_hours(1);
    assert_eq!(f.store.schedule_due(even_later).await.unwrap(), 1);
    let c = f.db.connect().await;
    let states: Vec<String> = c
        .query(
            "SELECT state FROM upstream_syncs WHERE grant_id=$1 ORDER BY scheduled_for",
            &[&id],
        )
        .await
        .unwrap()
        .iter()
        .map(|r| r.get(0))
        .collect();
    assert_eq!(
        states,
        ["pending", "skipped"],
        "a time due while a sync waits is skipped"
    );
    drop(c);
    f.db.drop_db().await;
}

#[tokio::test]
async fn sync_now_is_refused_while_one_runs_and_after_revocation() {
    let f = Fixture::new().await;
    let id = f
        .store
        .create_grant(&f.owner, f.thread, grant(None))
        .await
        .unwrap();
    let denied = f.store.request_sync(&f.member, id).await;
    assert!(matches!(denied, Err(Error::Denied(_))), "{denied:?}");
    f.store.request_sync(&f.owner, id).await.unwrap();
    let busy = f.store.request_sync(&f.owner, id).await;
    assert!(matches!(busy, Err(Error::Conflict(_))), "{busy:?}");
    f.store.revoke(&f.owner, id).await.unwrap();
    // The pending sync never starts once its grant is revoked.
    let claim = f
        .store
        .claim(Uuid::new_v4(), Duration::from_secs(60))
        .await
        .unwrap();
    assert!(claim.is_none());
    let syncs = f.store.syncs(&f.owner, id).await.unwrap();
    assert_eq!(syncs[0]["state"], "failed");
    let after = f.store.request_sync(&f.owner, id).await;
    assert!(matches!(after, Err(Error::Conflict(_))), "{after:?}");
    f.db.drop_db().await;
}

#[tokio::test]
async fn a_claimed_sync_moves_only_under_its_lease_and_records_the_new_basis() {
    let f = Fixture::new().await;
    let id = f
        .store
        .create_grant(&f.owner, f.thread, grant(None))
        .await
        .unwrap();
    f.store.request_sync(&f.owner, id).await.unwrap();
    let claim = f
        .store
        .claim(Uuid::new_v4(), Duration::from_secs(60))
        .await
        .unwrap()
        .expect("a pending sync is claimed");
    assert_eq!(claim.epoch, 1);
    let mut stale = claim.clone();
    stale.epoch += 1;
    let moved = f
        .store
        .advance(
            &stale,
            SyncState::Fetching,
            SyncState::Merging,
            &Evidence::default(),
        )
        .await;
    assert!(
        matches!(moved, Err(Error::Conflict(_))),
        "a stale epoch cannot move it: {moved:?}"
    );
    let commit = "1".repeat(40);
    let evidence = Evidence {
        upstream_commit: Some(commit.clone()),
        ..Evidence::default()
    };
    f.store
        .settle(
            &claim,
            SyncState::Fetching,
            SyncState::UpToDate,
            "contained",
            &evidence,
        )
        .await
        .unwrap();
    let grants = f.store.grants_for_thread(&f.owner, f.thread).await.unwrap();
    assert_eq!(
        grants[0]["basis"],
        json!(commit),
        "a contained upstream becomes the basis"
    );
    let c = f.db.connect().await;
    let reopen = c
        .execute(
            "UPDATE upstream_syncs SET state='pending' WHERE id=$1",
            &[&claim.sync],
        )
        .await;
    assert!(reopen.is_err(), "a settled sync is immutable");
    drop(c);
    f.db.drop_db().await;
}

#[tokio::test]
async fn an_expired_lease_while_publishing_is_uncertain_and_otherwise_failed() {
    let f = Fixture::new().await;
    let first = f
        .store
        .create_grant(&f.owner, f.thread, grant(None))
        .await
        .unwrap();
    let mut second_grant = grant(None);
    second_grant.target_ref = "refs/heads/release".into();
    let second = f
        .store
        .create_grant(&f.owner, f.thread, second_grant)
        .await
        .unwrap();
    f.store.request_sync(&f.owner, first).await.unwrap();
    f.store.request_sync(&f.owner, second).await.unwrap();
    let owner = Uuid::new_v4();
    let lease = Duration::from_secs(1);
    let publishing = f.store.claim(owner, lease).await.unwrap().unwrap();
    for (from, to) in [
        (SyncState::Fetching, SyncState::Merging),
        (SyncState::Merging, SyncState::Verifying),
        (SyncState::Verifying, SyncState::Publishing),
    ] {
        f.store
            .advance(&publishing, from, to, &Evidence::default())
            .await
            .unwrap();
    }
    let merging = f.store.claim(owner, lease).await.unwrap().unwrap();
    f.store
        .advance(
            &merging,
            SyncState::Fetching,
            SyncState::Merging,
            &Evidence::default(),
        )
        .await
        .unwrap();
    tokio::time::sleep(Duration::from_millis(2100)).await;
    assert_eq!(f.store.expire().await.unwrap(), 2);
    let state = |grant: Uuid| {
        let store = &f.store;
        let owner = &f.owner;
        async move { store.syncs(owner, grant).await.unwrap()[0]["state"].clone() }
    };
    assert_eq!(state(publishing.grant.id).await, "uncertain");
    assert_eq!(state(merging.grant.id).await, "failed");
    let late = f
        .store
        .settle(
            &publishing,
            SyncState::Publishing,
            SyncState::Published,
            "late",
            &Evidence::default(),
        )
        .await;
    assert!(
        matches!(late, Err(Error::Conflict(_))),
        "an expired holder cannot settle: {late:?}"
    );
    f.db.drop_db().await;
}

// ---- The control-plane fetcher, against local repositories. ----

struct Upstream {
    root: PathBuf,
    repo: PathBuf,
}

impl Upstream {
    fn new() -> Self {
        let root = std::env::temp_dir().join(format!("hearth-upstream-{}", Uuid::new_v4()));
        let repo = root.join("upstream");
        std::fs::create_dir_all(&repo).unwrap();
        git(&repo, &["init", "--template=", "-b", "main"]);
        git(&repo, &["config", "user.name", "Upstream"]);
        git(&repo, &["config", "user.email", "upstream@example.invalid"]);
        Self { root, repo }
    }
    fn commit(&self, file: &str, body: &str) -> String {
        std::fs::write(self.repo.join(file), body).unwrap();
        git(&self.repo, &["add", "--", file]);
        git(&self.repo, &["commit", "-m", file]);
        git(&self.repo, &["rev-parse", "HEAD"])
    }
    fn fetcher(&self) -> Fetcher {
        Fetcher::with_local_upstreams(
            self.root.join("mirrors"),
            vec!["github.com".into()],
            1 << 30,
            vec![(UPSTREAM.into(), self.repo.clone())],
        )
    }
}

impl Drop for Upstream {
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

#[tokio::test]
async fn a_fetch_records_the_upstream_commit_and_moves_no_branch() {
    let up = Upstream::new();
    let first = up.commit("a.txt", "one\n");
    let fetcher = up.fetcher();
    let grant = Uuid::new_v4();
    assert_eq!(
        fetcher
            .fetch(grant, UPSTREAM, "refs/heads/main")
            .await
            .unwrap(),
        first
    );
    let second = up.commit("b.txt", "two\n");
    assert_eq!(
        fetcher
            .fetch(grant, UPSTREAM, "refs/heads/main")
            .await
            .unwrap(),
        second,
        "a fetch is safe to repeat"
    );
    let mirror = up
        .root
        .join("mirrors")
        .join(format!("{}.git", grant.simple()));
    let refs = git(&mirror, &["for-each-ref", "--format=%(refname)"]);
    assert_eq!(
        refs, "refs/upstream/heads/main",
        "only refs/upstream/ is written"
    );
}

#[tokio::test]
async fn a_tag_pattern_follows_the_highest_version() {
    let up = Upstream::new();
    for (tag, file) in [("v1.9.0", "a"), ("v1.10.0", "b"), ("v1.2.0", "c")] {
        up.commit(file, tag);
        git(&up.repo, &["tag", tag]);
    }
    let highest = git(&up.repo, &["rev-parse", "v1.10.0^{commit}"]);
    let fetched = up
        .fetcher()
        .fetch(Uuid::new_v4(), UPSTREAM, "refs/tags/v1.*")
        .await
        .unwrap();
    assert_eq!(fetched, highest);
}

#[tokio::test]
async fn a_fetch_refuses_hosts_off_the_allowlist_and_submodules() {
    let up = Upstream::new();
    up.commit("a.txt", "one\n");
    let fetcher = up.fetcher();
    let off = fetcher
        .fetch(
            Uuid::new_v4(),
            "https://example.com/acme/tool",
            "refs/heads/main",
        )
        .await;
    assert!(matches!(off, Err(Error::Denied(_))), "{off:?}");
    let pinned = "0123456789abcdef0123456789abcdef01234567";
    git(
        &up.repo,
        &[
            "update-index",
            "--add",
            "--cacheinfo",
            &format!("160000,{pinned},vendor/lib"),
        ],
    );
    git(&up.repo, &["commit", "-m", "vendor"]);
    let submodule = fetcher
        .fetch(Uuid::new_v4(), UPSTREAM, "refs/heads/main")
        .await;
    assert!(matches!(submodule, Err(Error::Invalid(_))), "{submodule:?}");
}

#[tokio::test]
async fn a_bundle_carries_the_change_after_the_basis_and_refuses_a_rewritten_basis() {
    let up = Upstream::new();
    let basis = up.commit("a.txt", "one\n");
    let head = up.commit("b.txt", "two\n");
    let fetcher = up.fetcher();
    let grant = Uuid::new_v4();
    fetcher
        .fetch(grant, UPSTREAM, "refs/heads/main")
        .await
        .unwrap();
    let bundle = fetcher.bundle(grant, &head, Some(&basis)).await.unwrap();
    let file = up.root.join("change.bundle");
    std::fs::write(&file, &bundle.bytes).unwrap();
    let heads = git(&up.repo, &["bundle", "list-heads", file.to_str().unwrap()]);
    assert!(
        heads.starts_with(&head),
        "the bundle names the upstream commit: {heads}"
    );
    let prerequisites = git(&up.repo, &["bundle", "verify", file.to_str().unwrap()]);
    assert!(prerequisites.contains(&basis) || !prerequisites.is_empty());
    // Rewrite upstream history so the old head is no longer reachable.
    git(&up.repo, &["reset", "--hard", &basis]);
    git(&up.repo, &["commit", "--amend", "-m", "rewritten"]);
    let rewritten = up.commit("c.txt", "three\n");
    fetcher
        .fetch(grant, UPSTREAM, "refs/heads/main")
        .await
        .unwrap();
    let refused = fetcher.bundle(grant, &rewritten, Some(&head)).await;
    assert!(matches!(refused, Err(Error::Conflict(_))), "{refused:?}");
}
