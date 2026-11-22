//! Public selected-file feature cases sharing one owned integration fixture.
use super::fixture::{settled, with_fixture};
use super::support::{commit, git, git_text};
use base64::Engine;
use base64::engine::general_purpose::STANDARD;
use hearth_control::sshexec::Output;
use sha2::{Digest, Sha256};
use std::time::Duration;
use uuid::Uuid;

/// The manifest hash a review page shows, which an import names.
fn shown(review: &hearth_control::heartbox::review_types::ReviewPackage) -> String {
    review.metadata().unwrap()["manifest_sha256"]
        .as_str()
        .unwrap()
        .to_owned()
}

/// Importing is a person's decision (docs/decisions/decisions-need-a-browser.md): a
/// CLI token is sent to the review page, and an import must name the manifest hash
/// the page showed. Each refusal publishes nothing.
#[tokio::test]
async fn an_import_needs_a_browser_and_the_manifest_hash_it_was_shown() {
    with_fixture("true", async |f| {
        std::fs::write(f.db.world.worker.join("selected.txt"), b"after\n").unwrap();
        let review = f.db.review(&["selected.txt"]).await;
        let (session, rid) = (f.db.session.id, review.review_id);
        let token = hearth_control::principal::Principal::User {
            id: f.db.alice.user_id().unwrap(),
            instance_admin: false,
            via: hearth_control::principal::Via::Token,
        };
        let refusals = [
            (&token, shown(&review), "needs a browser"),
            (&f.db.alice, "0".repeat(64), "reload the review"),
            (&f.db.alice, String::new(), "names the manifest hash"),
        ];
        for (who, hash, why) in refusals {
            let id = Uuid::new_v4();
            let refused = f
                .runtime
                .import(who, session, rid, id, "fixture", &hash)
                .await
                .unwrap_err()
                .to_string();
            assert!(refused.contains(why), "{refused}");
            assert!(
                f.runtime.store.get(&f.db.alice, session, id).await.is_err(),
                "a refused import publishes nothing"
            );
        }
        let to_page = format!("/heartboxes/{session}/reviews/{rid}");
        let refused = f
            .runtime
            .import(
                &token,
                session,
                rid,
                Uuid::new_v4(),
                "fixture",
                &shown(&review),
            )
            .await
            .unwrap_err()
            .to_string();
        assert!(
            refused.contains(&to_page),
            "the token is sent to the review page: {refused}"
        );
        let id = Uuid::new_v4();
        f.runtime
            .import(&f.db.alice, session, rid, id, "fixture", &shown(&review))
            .await
            .unwrap();
        let published = settled(&f.runtime, &f.db.alice, session, id).await;
        assert_eq!(published.state, "published", "{:?}", published.error);
    })
    .await;
}

#[tokio::test]
async fn selected_import_and_current_policy_undo_preserve_later_unrelated_history() {
    with_fixture("grep -q '^after$' selected.txt",async |f| {
        std::fs::write(f.db.world.worker.join("selected.txt"),b"after\n").unwrap();
        let review=f.db.review(&["selected.txt"]).await;
        f.db.dispose_worker().await;
        let id=Uuid::new_v4();f.runtime.import(&f.db.alice,f.db.session.id,review.review_id,id,"fixture",&shown(&review)).await.unwrap();
        let published=settled(&f.runtime,&f.db.alice,f.db.session.id,id).await;
        assert_eq!(published.state,"published","{:?}",published.error);
        assert!(published.evidence.as_ref().unwrap()["candidate"]["proposal"]["task"].is_null());
        assert_eq!(std::fs::read(f.db.world.canonical.join("selected.txt")).unwrap(),b"after\n");
        assert!(f.db.reviews.get(&f.db.alice,f.db.session.id,review.review_id).await.is_ok());
        let counts=f.db.pool.get().await.unwrap().query_one("SELECT (SELECT count(*) FROM threads),(SELECT count(*) FROM machine_tasks),(SELECT count(*) FROM fleet_runs)",&[]).await.unwrap();
        assert_eq!((counts.get::<_,i64>(0),counts.get::<_,i64>(1),counts.get::<_,i64>(2)),(0,0,0),"standalone import must not fabricate a coordinator, task or Fleet run");
        std::fs::write(f.db.world.canonical.join("later.txt"),b"later unrelated commit\n").unwrap();
        let later=commit(&f.db.world.canonical,"later unrelated edit");
        f.runtime.shutdown().await.unwrap();
        let current=f.another_runtime("grep -q '^seed$' selected.txt");let reverse=Uuid::new_v4();
        current.undo(&f.db.alice,f.db.session.id,id,reverse).await.unwrap();
        let reversed=settled(&current,&f.db.alice,f.db.session.id,reverse).await;
        assert_eq!(reversed.state,"published","{:?}",reversed.error);
        assert_eq!(reversed.reverse_of,Some(id));assert_eq!(reversed.project.verification.script,"grep -q '^seed$' selected.txt");
        assert_eq!(std::fs::read(f.db.world.canonical.join("selected.txt")).unwrap(),b"seed\n");
        assert_eq!(std::fs::read(f.db.world.canonical.join("later.txt")).unwrap(),b"later unrelated commit\n");
        git(&f.db.world.canonical,&["merge-base","--is-ancestor",&later,"HEAD"]);
        assert_ne!(git_text(&f.db.world.canonical,&["rev-parse","HEAD"]),later,"undo appends verified history");
        assert_eq!(f.runtime.store.get(&f.db.alice,f.db.session.id,id).await.unwrap().state,"published");
    }).await;
}

#[tokio::test]
async fn configured_verification_rejection_never_changes_the_canonical_checkout() {
    with_fixture("test -f required-but-missing", async |f| {
        std::fs::write(f.db.world.worker.join("selected.txt"), b"after\n").unwrap();
        let review = f.db.review(&["selected.txt"]).await;
        let index = std::fs::read(f.db.world.canonical.join(".git/index")).unwrap();
        let id = Uuid::new_v4();
        f.runtime
            .import(
                &f.db.alice,
                f.db.session.id,
                review.review_id,
                id,
                "fixture",
                &shown(&review),
            )
            .await
            .unwrap();
        let result = settled(&f.runtime, &f.db.alice, f.db.session.id, id).await;
        assert_eq!(result.state, "rejected", "{:?}", result.error);
        assert!(
            result.artifact_receipt.is_some() && result.receipt.is_some(),
            "rejected verification keeps independent durable evidence"
        );
        assert_eq!(
            git_text(&f.db.world.canonical, &["rev-parse", "HEAD"]),
            f.db.world.base
        );
        assert_eq!(
            std::fs::read(f.db.world.canonical.join("selected.txt")).unwrap(),
            b"seed\n"
        );
        assert_eq!(
            std::fs::read(f.db.world.canonical.join(".git/index")).unwrap(),
            index
        );
    })
    .await;
}

#[tokio::test]
async fn overlapping_canonical_edits_produce_a_visible_conflict_without_overwriting_them() {
    with_fixture("true", async |f| {
        std::fs::write(f.db.world.worker.join("selected.txt"), b"worker\n").unwrap();
        let review = f.db.review(&["selected.txt"]).await;
        std::fs::write(f.db.world.canonical.join("selected.txt"), b"person\n").unwrap();
        let before = commit(&f.db.world.canonical, "person selected edit");
        let index = std::fs::read(f.db.world.canonical.join(".git/index")).unwrap();
        let id = Uuid::new_v4();
        f.runtime
            .import(
                &f.db.alice,
                f.db.session.id,
                review.review_id,
                id,
                "fixture",
                &shown(&review),
            )
            .await
            .unwrap();
        let result = settled(&f.runtime, &f.db.alice, f.db.session.id, id).await;
        assert_eq!(result.state, "conflict", "{:?}", result.error);
        assert_eq!(
            git_text(&f.db.world.canonical, &["rev-parse", "HEAD"]),
            before
        );
        assert_eq!(
            std::fs::read(f.db.world.canonical.join("selected.txt")).unwrap(),
            b"person\n"
        );
        assert_eq!(
            std::fs::read(f.db.world.canonical.join(".git/index")).unwrap(),
            index
        );
    })
    .await;
}

#[tokio::test]
async fn canonical_staging_refuses_bytes_that_differ_from_the_approved_review() {
    with_fixture("true", async |f| {
        std::fs::write(f.db.world.worker.join("selected.txt"), b"actual proposal\n").unwrap();
        let (mut review, command) = f.db.capture(&["selected.txt"]).await;
        let image = review.files[0].after.as_mut().unwrap();
        let forged = b"forged payload!\n";
        image.content_base64 = STANDARD.encode(forged);
        image.sha256 = format!("{:x}", Sha256::digest(forged));
        image.bytes = forged.len() as u64;
        f.db.reviews
            .persist(f.db.session.id, review.review_id, &review)
            .await
            .unwrap();
        f.db.store
            .finish(
                f.db.session.id,
                command.id,
                f.db.session.epoch,
                &Output {
                    status: Some(0),
                    group_started: true,
                    cleanup_confirmed: true,
                    ..Output::default()
                },
                None,
            )
            .await
            .unwrap();
        let id = Uuid::new_v4();
        f.runtime
            .import(
                &f.db.alice,
                f.db.session.id,
                review.review_id,
                id,
                "fixture",
                &shown(&review),
            )
            .await
            .unwrap();
        let result = settled(&f.runtime, &f.db.alice, f.db.session.id, id).await;
        assert_eq!(result.state, "conflict", "{:?}", result.error);
        assert_eq!(
            git_text(&f.db.world.canonical, &["rev-parse", "HEAD"]),
            f.db.world.base
        );
        assert_eq!(
            std::fs::read(f.db.world.canonical.join("selected.txt")).unwrap(),
            b"seed\n"
        );
    })
    .await;
}

#[tokio::test]
async fn lost_publication_reply_is_reconciled_without_verification_or_publication_replay() {
    let verification = "printf x >> \"$HOME/verification-count\"; test -f selected.txt";
    with_fixture(verification, async |f| {
        std::fs::write(f.db.world.worker.join("selected.txt"), b"after\n").unwrap();
        let review = f.db.review(&["selected.txt"]).await;
        f.host.lose_publish_reply();
        let id = Uuid::new_v4();
        f.runtime
            .import(
                &f.db.alice,
                f.db.session.id,
                review.review_id,
                id,
                "fixture",
                &shown(&review),
            )
            .await
            .unwrap();
        let uncertain = settled(&f.runtime, &f.db.alice, f.db.session.id, id).await;
        assert_eq!(uncertain.state, "uncertain", "{:?}", uncertain.error);
        assert!(uncertain.evidence.is_some() && uncertain.artifact_receipt.is_some());
        let head = git_text(&f.db.world.canonical, &["rev-parse", "HEAD"]);
        assert_ne!(head, f.db.world.base);
        assert_eq!(
            std::fs::read(f.db.world.canonical.join("selected.txt")).unwrap(),
            b"after\n"
        );
        let verified = std::fs::read(f.db.world.root.join("verification-count")).unwrap();
        assert_eq!(verified, b"x");
        f.runtime.shutdown().await.unwrap();
        let observer = f.another_runtime(verification);
        observer
            .reconcile(&f.db.alice, f.db.session.id, id)
            .await
            .unwrap();
        let resolved = settled(&observer, &f.db.alice, f.db.session.id, id).await;
        assert_eq!(resolved.state, "published", "{:?}", resolved.error);
        assert_eq!(
            git_text(&f.db.world.canonical, &["rev-parse", "HEAD"]),
            head
        );
        assert_eq!(
            std::fs::read(f.db.world.root.join("verification-count")).unwrap(),
            verified,
            "observation must not rerun configured checks"
        );
    })
    .await;
}

#[tokio::test]
async fn canonical_revocation_cancels_and_joins_the_owned_remote_execution() {
    with_fixture("true", async |f| {
        std::fs::write(f.db.world.worker.join("selected.txt"), b"after\n").unwrap();
        let review = f.db.review(&["selected.txt"]).await;
        let held = f.host.hold(false);
        let id = Uuid::new_v4();
        f.runtime
            .import(
                &f.db.alice,
                f.db.session.id,
                review.review_id,
                id,
                "fixture",
                &shown(&review),
            )
            .await
            .unwrap();
        tokio::time::timeout(Duration::from_secs(10), held.entered)
            .await
            .unwrap()
            .unwrap();
        f.db.db
            .connect()
            .await
            .execute(
                "DELETE FROM machine_grants WHERE machine_id=$1 AND user_id=$2",
                &[&f.db.canonical, &f.db.alice.user_id().unwrap()],
            )
            .await
            .unwrap();
        tokio::time::timeout(Duration::from_secs(10), held.joined)
            .await
            .unwrap()
            .unwrap();
        drop(held.release);
        let result = settled(&f.runtime, &f.db.alice, f.db.session.id, id).await;
        assert_eq!(result.state, "uncertain");
        assert_eq!(
            git_text(&f.db.world.canonical, &["rev-parse", "HEAD"]),
            f.db.world.base
        );
        f.runtime
            .cancel(&f.db.alice, f.db.session.id, id)
            .await
            .unwrap();
        assert!(
            f.runtime
                .reconcile(&f.db.alice, f.db.session.id, id)
                .await
                .is_err(),
            "historical owner access cannot grant current canonical effects"
        );
    })
    .await;
}

#[tokio::test]
async fn known_dirty_checkout_refusal_preserves_edits_and_is_terminal_conflict() {
    with_fixture("true", async |f| {
        std::fs::write(f.db.world.worker.join("selected.txt"), b"after\n").unwrap();
        let review = f.db.review(&["selected.txt"]).await;
        std::fs::write(
            f.db.world.canonical.join("untouched.txt"),
            b"unsaved unrelated edit\n",
        )
        .unwrap();
        let index = std::fs::read(f.db.world.canonical.join(".git/index")).unwrap();
        let id = Uuid::new_v4();
        f.runtime
            .import(
                &f.db.alice,
                f.db.session.id,
                review.review_id,
                id,
                "fixture",
                &shown(&review),
            )
            .await
            .unwrap();
        let result = settled(&f.runtime, &f.db.alice, f.db.session.id, id).await;
        assert_eq!(result.state, "conflict", "{:?}", result.error);
        assert!(
            result.evidence.is_some() && result.artifact_receipt.is_some(),
            "dirty refusal must follow successful sealed verification"
        );
        assert_eq!(
            git_text(&f.db.world.canonical, &["rev-parse", "HEAD"]),
            f.db.world.base
        );
        assert_eq!(
            std::fs::read(f.db.world.canonical.join("untouched.txt")).unwrap(),
            b"unsaved unrelated edit\n"
        );
        assert_eq!(
            std::fs::read(f.db.world.canonical.join("selected.txt")).unwrap(),
            b"seed\n"
        );
        assert_eq!(
            std::fs::read(f.db.world.canonical.join(".git/index")).unwrap(),
            index
        );
    })
    .await;
}

#[tokio::test]
async fn an_old_effect_cannot_execute_after_another_instance_claims_observation() {
    with_fixture("true", async |f| {
        std::fs::write(f.db.world.worker.join("selected.txt"), b"after\n").unwrap();
        let review = f.db.review(&["selected.txt"]).await;
        let mut held = f.host.hold(true);
        let id = Uuid::new_v4();
        f.runtime
            .import(
                &f.db.alice,
                f.db.session.id,
                review.review_id,
                id,
                "fixture",
                &shown(&review),
            )
            .await
            .unwrap();
        tokio::time::timeout(Duration::from_secs(15), &mut held.entered)
            .await
            .unwrap()
            .unwrap();
        // Model another instance's completed observer claim atomically, so the
        // old guard cannot pass by seeing the transient uncertain phase.
        let mut c = f.db.pool.get().await.unwrap();
        let tx = c.transaction().await.unwrap();
        tx.execute(
            "UPDATE heartbox_publications SET state='uncertain' WHERE id=$1",
            &[&id],
        )
        .await
        .unwrap();
        tx.execute(
            "UPDATE heartbox_publications SET state='reconciling' WHERE id=$1",
            &[&id],
        )
        .await
        .unwrap();
        tx.commit().await.unwrap();
        drop(c);
        assert_eq!(
            f.runtime
                .store
                .get(&f.db.alice, f.db.session.id, id)
                .await
                .unwrap()
                .state,
            "reconciling"
        );
        let observed = tokio::time::timeout(Duration::from_secs(2), &mut held.joined).await;
        if observed.is_err() {
            f.runtime.request_stop();
            tokio::time::timeout(Duration::from_secs(10), &mut held.joined)
                .await
                .unwrap()
                .unwrap();
        }
        drop(held.release);
        f.runtime.shutdown().await.unwrap();
        assert!(
            observed.is_ok(),
            "old effect retained authority during the observer phase"
        );
        assert_eq!(
            f.db.publications
                .get(&f.db.alice, f.db.session.id, id)
                .await
                .unwrap()
                .state,
            "reconciling",
            "late effect completion must not overwrite observer ownership"
        );
        assert_eq!(
            git_text(&f.db.world.canonical, &["rev-parse", "HEAD"]),
            f.db.world.base
        );
    })
    .await;
}

#[tokio::test]
async fn verification_that_edits_the_candidate_cannot_publish_even_when_it_exits_zero() {
    with_fixture("printf verification-modified > selected.txt", async |f| {
        std::fs::write(f.db.world.worker.join("selected.txt"), b"after\n").unwrap();
        let review = f.db.review(&["selected.txt"]).await;
        let id = Uuid::new_v4();
        f.runtime
            .import(
                &f.db.alice,
                f.db.session.id,
                review.review_id,
                id,
                "fixture",
                &shown(&review),
            )
            .await
            .unwrap();
        let result = settled(&f.runtime, &f.db.alice, f.db.session.id, id).await;
        assert_eq!(result.state, "conflict", "{:?}", result.error);
        assert!(result.artifact_receipt.is_some());
        assert_eq!(
            git_text(&f.db.world.canonical, &["rev-parse", "HEAD"]),
            f.db.world.base
        );
        assert_eq!(
            std::fs::read(f.db.world.canonical.join("selected.txt")).unwrap(),
            b"seed\n"
        );
    })
    .await;
}
