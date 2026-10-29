//! Public selected-file feature cases sharing one owned integration fixture.
use super::db_fixture::{chunk, with_database};
use base64::Engine;
use base64::engine::general_purpose::STANDARD;
use hearth_control::Error;
use hearth_control::heartbox::review_store::ReviewFileSelection;
use serde_json::json;
use sha2::{Digest, Sha256};
use uuid::Uuid;

#[tokio::test]
async fn immutable_review_bytes_and_selected_images_survive_disposal_and_revocation() {
    with_database(async |f| {
        let bytes = b"export\0\xff";
        std::fs::write(f.world.worker.join("selected.txt"), bytes).unwrap();
        let package = f.review(&["selected.txt"]).await;
        let metadata = f
            .reviews
            .get(&f.alice, f.session.id, package.review_id)
            .await
            .unwrap();
        assert_eq!(
            f.reviews
                .persist(f.session.id, package.review_id, &package)
                .await
                .unwrap(),
            metadata,
            "identical retry keeps immutable history"
        );
        let mut changed = package.clone();
        let image = changed.files[0].after.as_mut().unwrap();
        image.content_base64 = STANDARD.encode(b"tamper");
        image.bytes = 6;
        image.sha256 = format!("{:x}", Sha256::digest(b"tamper"));
        assert!(
            f.reviews
                .persist(f.session.id, package.review_id, &changed)
                .await
                .is_err()
        );
        f.dispose_worker().await;
        f.db.connect()
            .await
            .execute(
                "DELETE FROM team_members WHERE team_id=$1 AND user_id=$2",
                &[&f.team, &f.alice.user_id().unwrap()],
            )
            .await
            .unwrap();
        assert_eq!(
            f.reviews
                .get(&f.alice, f.session.id, package.review_id)
                .await
                .unwrap(),
            metadata
        );
        let content = f
            .reviews
            .content_chunk(&f.alice, f.session.id, package.review_id, 0, 1024 * 1024)
            .await
            .unwrap();
        assert_eq!(chunk(&content), package.canonical_bytes().unwrap());
        let part = f
            .reviews
            .file_chunk(
                &f.alice,
                f.session.id,
                package.review_id,
                ReviewFileSelection {
                    path: "selected.txt",
                    side: "after",
                },
                1,
                3,
            )
            .await
            .unwrap();
        assert_eq!(chunk(&part), bytes[1..4]);
        assert!(matches!(
            f.reviews.get(&f.bob, f.session.id, package.review_id).await,
            Err(Error::Denied(_))
        ));
        assert!(
            f.reviews
                .file_chunk(
                    &f.alice,
                    f.session.id,
                    package.review_id,
                    ReviewFileSelection {
                        path: "untouched.txt",
                        side: "after"
                    },
                    0,
                    10
                )
                .await
                .is_err(),
            "unselected bytes cannot be retrieved through this review"
        );
    })
    .await;
}

#[tokio::test]
async fn fresh_review_requires_the_active_uncancelled_exact_selection() {
    with_database(async |f| {
        std::fs::write(f.world.worker.join("selected.txt"), b"after\n").unwrap();
        let (package, command) = f.capture(&["selected.txt"]).await;
        let mut wrong = package.clone();
        wrong.generation += 1;
        assert!(
            f.reviews
                .persist(f.session.id, command.id, &wrong)
                .await
                .is_err()
        );
        let mut wrong = package.clone();
        wrong.files[0].path = "untouched.txt".into();
        assert!(
            f.reviews
                .persist(f.session.id, command.id, &wrong)
                .await
                .is_err()
        );
        f.store
            .cancel(&f.alice, f.session.id, command.id)
            .await
            .unwrap();
        assert!(
            f.reviews
                .persist(f.session.id, command.id, &package)
                .await
                .is_err()
        );
        assert!(
            f.reviews
                .get(&f.alice, f.session.id, command.id)
                .await
                .is_err(),
            "refused capture cannot become durable history"
        );
    })
    .await;
}

#[tokio::test]
async fn publication_retries_are_owner_bound_and_a_queued_operation_is_claimed_once() {
    with_database(async |f| {
        std::fs::write(f.world.worker.join("selected.txt"), b"after\n").unwrap();
        let review = f.review(&["selected.txt"]).await;
        let project = f.project("true");
        let id = Uuid::new_v4();
        let (first, fresh) = f
            .publications
            .admit_import(&f.alice, f.session.id, review.review_id, id, &project, 30)
            .await
            .unwrap();
        assert!(fresh);
        let mut current_policy = project.clone();
        current_policy.verification.script = "false".into();
        let (retry, fresh) = f
            .publications
            .admit_import(
                &f.alice,
                f.session.id,
                review.review_id,
                id,
                &current_policy,
                30,
            )
            .await
            .unwrap();
        assert!(!fresh);
        assert_eq!(
            retry.project.verification.script, first.project.verification.script,
            "same ID keeps its original admitted policy"
        );
        assert!(
            f.publications
                .admit_import(&f.bob, f.session.id, review.review_id, id, &project, 30)
                .await
                .is_err()
        );
        assert!(
            f.publications
                .admit_import(&f.alice, f.session.id, Uuid::new_v4(), id, &project, 30)
                .await
                .is_err()
        );
        let (a, b) = tokio::join!(
            f.publications.claim(f.session.id, id),
            f.publications.claim(f.session.id, id)
        );
        assert_eq!(
            usize::from(a.is_ok()) + usize::from(b.is_ok()),
            1,
            "one durable operation gets one effect owner"
        );
        f.db.connect()
            .await
            .execute(
                "DELETE FROM machine_grants WHERE machine_id=$1 AND user_id=$2",
                &[&f.canonical, &f.alice.user_id().unwrap()],
            )
            .await
            .unwrap();
        assert!(
            f.publications
                .require_current(f.session.id, id)
                .await
                .is_err()
        );
        assert_eq!(
            f.publications
                .get(&f.alice, f.session.id, id)
                .await
                .unwrap()
                .state,
            "preparing"
        );
        assert!(
            f.publications
                .cancel(&f.alice, f.session.id, id)
                .await
                .unwrap()
                .cancel_requested
        );
        f.publications
            .finish(
                f.session.id,
                id,
                "cancelled",
                Some("fixture joined without effects"),
                None,
            )
            .await
            .unwrap();
        let (retry, fresh) = f
            .publications
            .admit_import(&f.alice, f.session.id, review.review_id, id, &project, 30)
            .await
            .unwrap();
        assert!(!fresh);
        assert_eq!(retry.state, "cancelled");
        assert!(f.publications.claim(f.session.id, id).await.is_err());
    })
    .await;
}

#[tokio::test]
async fn standalone_and_fleet_publications_share_repository_admission() {
    with_database(async |f| {
        std::fs::write(f.world.worker.join("selected.txt"), b"after\n").unwrap();
        let review = f.review(&["selected.txt"]).await;
        let (fleet, attempt) = f.submitted_fleet().await;
        let project = f.project("true");
        let a = Uuid::new_v4();
        let b = Uuid::new_v4();
        let (first, second) = tokio::join!(
            f.publications
                .admit_import(&f.alice, f.session.id, review.review_id, a, &project, 30),
            f.publications
                .admit_import(&f.alice, f.session.id, review.review_id, b, &project, 30)
        );
        assert_eq!(
            usize::from(first.is_ok()) + usize::from(second.is_ok()),
            1,
            "one repository admits one publication"
        );
        let admitted = first.or(second).unwrap().0;
        assert!(
            fleet
                .prepare_integration(&attempt, &f.world.base)
                .await
                .is_err(),
            "Fleet must see standalone busy state"
        );
        f.publications
            .finish(f.session.id, admitted.id, "cancelled", None, None)
            .await
            .unwrap();
        fleet
            .prepare_integration(&attempt, &f.world.base)
            .await
            .unwrap();
        assert!(
            f.publications
                .admit_import(
                    &f.alice,
                    f.session.id,
                    review.review_id,
                    Uuid::new_v4(),
                    &project,
                    30
                )
                .await
                .is_err(),
            "standalone must see Fleet busy state"
        );
    })
    .await;
}

#[tokio::test]
async fn recovered_expired_publication_is_observed_without_replaying_effects() {
    with_database(async |f| {
        std::fs::write(f.world.worker.join("selected.txt"),b"after\n").unwrap();let review=f.review(&["selected.txt"]).await;
        let original=Uuid::new_v4();let project=f.project("true");
        f.publications.admit_import(&f.alice,f.session.id,review.review_id,original,&project,30).await.unwrap();
        f.publications.finish(f.session.id,original,"cancelled",None,None).await.unwrap();
        let expired=Uuid::new_v4();
        // Seed a valid persisted crash boundary with an already elapsed deadline.
        f.db.connect().await.execute("INSERT INTO heartbox_publications(id,session_id,owner_id,team_id,team,login,uid,epoch,review_id,machine_id,repository,project,request_sha256,state,deadline_at) SELECT $1,session_id,owner_id,team_id,team,login,uid,epoch,review_id,machine_id,repository,project,request_sha256,'preparing',clock_timestamp()-interval '1 second' FROM heartbox_publications WHERE id=$2",&[&expired,&original]).await.unwrap();
        assert_eq!(f.publications.get(&f.alice,f.session.id,expired).await.unwrap().state,"uncertain");
        assert!(f.publications.claim(f.session.id,expired).await.is_err());
        assert_eq!(f.publications.finish(f.session.id,expired,"not_published",Some("late callback"),None).await.unwrap().state,"uncertain");
        f.publications.cancel(&f.alice,f.session.id,expired).await.unwrap();
        let(observing,fresh)=f.publications.begin_reconcile(&f.alice,f.session.id,expired).await.unwrap();
        assert!(fresh&&observing.cancel_requested,"the old effect cancellation remains recorded");
        assert!(!f.publications.request_cancelled(f.session.id,expired).await.unwrap(),"fresh read-only observation has its own cancellation");
        f.publications.require_current(f.session.id,expired).await.unwrap();
        assert_eq!(f.publications.finish(f.session.id,expired,"not_published",Some("late old effect callback"),None).await.unwrap().state,"reconciling");
        let dir=format!("{}/{}-{}",project.artifact_root,expired,f.session.epoch);
        let late=hearth_control::fleet::integration::ArtifactReceipt{attempt:expired,epoch:f.session.epoch,manifest_sha256:"c".repeat(64),bundle_sha256:"d".repeat(64),bundle_bytes:42,bundle_path:format!("{dir}/proposal.bundle"),receipt_path:format!("{dir}/receipt.json")};
        let unchanged=f.publications.record_receipt(f.session.id,expired,&late).await.unwrap();
        assert_eq!(unchanged.state,"reconciling");assert!(unchanged.artifact_receipt.is_none(),"old effect callback must not populate observer evidence");
        f.publications.cancel(&f.alice,f.session.id,expired).await.unwrap();
        assert!(f.publications.request_cancelled(f.session.id,expired).await.unwrap());
        assert!(f.publications.require_current(f.session.id,expired).await.is_err());
        let resolved=f.publications.finish_observation(f.session.id,expired,"not_published",None,Some(json!({"state":"not_published","observed_target":f.world.base}))).await.unwrap();
        assert_eq!(resolved.state,"not_published","only observation completion may resolve its claim");
    }).await;
}

#[tokio::test]
async fn restricted_sql_cannot_rewrite_selected_history_or_publication_binding() {
    with_database(async |f| {
        std::fs::write(f.world.worker.join("selected.txt"),b"after\n").unwrap();let review=f.review(&["selected.txt"]).await;
        let id=Uuid::new_v4();f.publications.admit_import(&f.alice,f.session.id,review.review_id,id,&f.project("true"),30).await.unwrap();
        let c=f.pool.get().await.unwrap();
        let bob=f.bob.user_id().unwrap();
        for(sql,args) in [
            ("UPDATE heartbox_reviews SET metadata='{}' WHERE id=$1",vec![&review.review_id as &(dyn tokio_postgres::types::ToSql+Sync)]),
            ("DELETE FROM heartbox_reviews WHERE id=$1",vec![&review.review_id as &(dyn tokio_postgres::types::ToSql+Sync)]),
            ("UPDATE heartbox_publications SET repository='/other' WHERE id=$1",vec![&id as &(dyn tokio_postgres::types::ToSql+Sync)]),
            ("UPDATE heartbox_publications SET owner_id=$2 WHERE id=$1",vec![&id as &(dyn tokio_postgres::types::ToSql+Sync),&bob]),
            ("UPDATE heartbox_publications SET deadline_at=clock_timestamp()+interval '1 hour' WHERE id=$1",vec![&id as &(dyn tokio_postgres::types::ToSql+Sync)]),
        ] {
            let error=c.execute(sql,&args).await.unwrap_err();
            let expected=if sql.contains("heartbox_reviews") {tokio_postgres::error::SqlState::INSUFFICIENT_PRIVILEGE}else{tokio_postgres::error::SqlState::RAISE_EXCEPTION};
            assert_eq!(error.code(),Some(&expected),"database guard for {sql}: {error}");
        }
        drop(c);f.publications.finish(f.session.id,id,"cancelled",None,None).await.unwrap();
        let error=f.pool.get().await.unwrap().execute("UPDATE heartbox_publications SET error='rewritten' WHERE id=$1",&[&id]).await.unwrap_err();
        assert_eq!(error.code(),Some(&tokio_postgres::error::SqlState::RAISE_EXCEPTION));
        assert_eq!(f.publications.get(&f.alice,f.session.id,id).await.unwrap().state,"cancelled");
        assert_eq!(f.reviews.get(&f.alice,f.session.id,review.review_id).await.unwrap()["id"],json!(review.review_id));
    }).await;
}

#[tokio::test]
async fn cancelling_unclaimed_publication_releases_repository_without_uncertain_effects() {
    with_database(async |f| {
        std::fs::write(f.world.worker.join("selected.txt"), b"after\n").unwrap();
        let review = f.review(&["selected.txt"]).await;
        let project = f.project("true");
        let id = Uuid::new_v4();
        f.publications
            .admit_import(&f.alice, f.session.id, review.review_id, id, &project, 30)
            .await
            .unwrap();
        let cancelled = f
            .publications
            .cancel(&f.alice, f.session.id, id)
            .await
            .unwrap();
        assert_eq!(cancelled.state, "cancelled");
        assert!(cancelled.cancel_requested);
        assert!(f.publications.claim(f.session.id, id).await.is_err());
        assert!(
            f.publications
                .admit_import(
                    &f.alice,
                    f.session.id,
                    review.review_id,
                    Uuid::new_v4(),
                    &project,
                    30
                )
                .await
                .unwrap()
                .1
        );
    })
    .await;
}
