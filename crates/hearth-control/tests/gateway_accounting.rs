#![cfg(feature = "synthetic-provider")]
//! Public managed-session accounting behavior on PostgreSQL; no provider calls.
use crate::common;
use common::TestDb;
use hearth_control::gateway_accounting::{
    AccountingScope, Admission, BudgetRefusal, CallOutcome, FinalizationKind, GatewayAccounting,
    Reservation,
};
use hearth_control::models::Usage;
use hearth_control::principal::Principal;
use hearth_control::threads::{ProviderSessions, SessionLease};
use hearth_provider_registry::*;
use serde_json::json;
use std::collections::BTreeSet;
use std::time::Duration;
use uuid::Uuid;

struct Fixture {
    db: TestDb,
    accounting: GatewayAccounting,
    lease: SessionLease,
    team: Uuid,
    person: Uuid,
    machine: Uuid,
}
async fn fixture() -> Fixture {
    fixture_for_api(ModelApi::OpenaiResponses).await
}
async fn fixture_for_api(api: ModelApi) -> Fixture {
    let db = TestDb::new().await;
    let c = db.connect().await;
    let (team, person, host, machine, thread) = (
        Uuid::new_v4(),
        Uuid::new_v4(),
        Uuid::new_v4(),
        Uuid::new_v4(),
        Uuid::new_v4(),
    );
    c.execute("INSERT INTO users(id,oidc_issuer,oidc_subject,unix_name,unix_uid) VALUES($1,'test','person','alice',2000)",&[&person]).await.unwrap();
    c.execute(
        "INSERT INTO teams(id,slug,name) VALUES($1,'gateway','Gateway')",
        &[&team],
    )
    .await
    .unwrap();
    c.execute(
        "INSERT INTO team_members(team_id,user_id,role) VALUES($1,$2,'owner')",
        &[&team, &person],
    )
    .await
    .unwrap();
    c.execute("INSERT INTO hosts(id,name,ssh_user,ssh_address,ssh_port,ssh_host_key,region,arch) VALUES($1,'host','operator','localhost',22,'fixture','test','aarch64')",&[&host]).await.unwrap();
    c.execute("INSERT INTO machines(id,team_id,name,host_id,host_machine_name,image,vcpus,mem_mib,state) VALUES($1,$2,'dev',$3,'m-0123456789ab','ubuntu',1,512,'running')",&[&machine,&team,&host]).await.unwrap();
    c.execute(
        "INSERT INTO machine_grants(machine_id,user_id,role) VALUES($1,$2,'owner')",
        &[&machine, &person],
    )
    .await
    .unwrap();
    c.execute("INSERT INTO machine_accounts(machine_id,user_id,last_written_at) VALUES($1,$2,clock_timestamp())",&[&machine,&person]).await.unwrap();
    let registry = ProviderRegistry::synthetic_fixture_for_api(api);
    let binding = registry
        .resolve(&SelectionRequest {
            provider: Some(ProviderId::Synthetic),
            platform: Platform::LINUX_AARCH64,
            route: ModelRoute {
                id: "managed".into(),
                api,
                authorized: true,
            },
            authorized_providers: BTreeSet::from([ProviderId::Synthetic]),
            negotiated: Some(CapabilitySet::all()),
            policy: PolicySnapshot::new("policy-v1", CapabilitySet::all()).unwrap(),
            required: CapabilitySet::from([Capability::TextPrompt]),
        })
        .unwrap();
    let binding: serde_json::Value = serde_json::from_str(&binding.encode().unwrap()).unwrap();
    c.execute("INSERT INTO threads(id,team_id,machine_id,started_by,title,model,profile_digest,provider,provider_binding,workdir,state,lease_owner,lease_expires_at) VALUES($1,$2,$3,$4,'work','managed','fixture','synthetic',$5,'/home/alice/project','running','gateway-tests',clock_timestamp()+interval '5 minutes')",&[&thread,&team,&machine,&person,&binding]).await.unwrap();
    c.execute(
        "INSERT INTO machine_event_counters(machine_id,seq) VALUES($1,1)",
        &[&machine],
    )
    .await
    .unwrap();
    c.execute("INSERT INTO thread_events(thread_id,seq,machine_id,machine_seq,actor_kind,actor_user,kind,payload) VALUES($1,1,$2,1,'user',$3,'user.message',$4)",&[&thread,&machine,&person,&json!({"text":"work"})]).await.unwrap();
    c.execute(
        "UPDATE machine_event_counters SET seq=seq+1 WHERE machine_id=$1",
        &[&machine],
    )
    .await
    .unwrap();
    c.execute("INSERT INTO thread_events(thread_id,seq,machine_id,machine_seq,actor_kind,kind,payload) VALUES($1,2,$2,2,'system','turn.started','{}')",&[&thread,&machine]).await.unwrap();
    let store = ProviderSessions::new(
        db.pool.clone(),
        "gateway-tests",
        registry,
        Duration::from_secs(30),
    )
    .unwrap();
    let lease = store.begin(thread).await.unwrap();
    let accounting = GatewayAccounting::new(db.pool.clone(), "gateway-tests").unwrap();
    Fixture {
        db,
        accounting,
        lease,
        team,
        person,
        machine,
    }
}
/// Independent thread/session locks ensure concurrency exercises budget rows,
/// rather than accidentally serializing on one thread before accounting.
async fn extra_scope(f: &Fixture, same_person: bool) -> AccountingScope {
    let c = f.db.connect().await;
    let person = if same_person {
        f.person
    } else {
        Uuid::new_v4()
    };
    let login = if same_person { "alice" } else { "bob" };
    if !same_person {
        c.execute("INSERT INTO users(id,oidc_issuer,oidc_subject,unix_name,unix_uid) VALUES($1,'test','bob','bob',2001)",&[&person]).await.unwrap();
        c.execute(
            "INSERT INTO team_members(team_id,user_id,role) VALUES($1,$2,'member')",
            &[&f.team, &person],
        )
        .await
        .unwrap();
        c.execute(
            "INSERT INTO machine_grants(machine_id,user_id,role) VALUES($1,$2,'editor')",
            &[&f.machine, &person],
        )
        .await
        .unwrap();
        c.execute("INSERT INTO machine_accounts(machine_id,user_id,last_written_at) VALUES($1,$2,clock_timestamp())",&[&f.machine,&person]).await.unwrap();
        f.accounting
            .set_limit(&f.owner(), f.team, Some(person), 100)
            .await
            .unwrap();
    }
    let thread = Uuid::new_v4();
    let binding: serde_json::Value = c
        .query_one(
            "SELECT provider_binding FROM threads WHERE id=$1",
            &[&f.lease.scope().thread],
        )
        .await
        .unwrap()
        .get(0);
    c.execute("INSERT INTO threads(id,team_id,machine_id,started_by,title,model,profile_digest,provider,provider_binding,workdir,state,lease_owner,lease_expires_at)
        VALUES($1,$2,$3,$4,'parallel','managed','fixture','synthetic',$5,$6,'running','gateway-tests',clock_timestamp()+interval '5 minutes')",
        &[&thread,&f.team,&f.machine,&person,&binding,&format!("/home/{login}/project")]).await.unwrap();
    for (seq, kind, actor, user) in [
        (1i64, "user.message", "user", Some(person)),
        (2, "turn.started", "system", None),
    ] {
        let machine_seq: i64 = c
            .query_one(
                "UPDATE machine_event_counters SET seq=seq+1 WHERE machine_id=$1 RETURNING seq",
                &[&f.machine],
            )
            .await
            .unwrap()
            .get(0);
        c.execute("INSERT INTO thread_events(thread_id,seq,machine_id,machine_seq,actor_kind,actor_user,kind,payload) VALUES($1,$2,$3,$4,$5,$6,$7,'{}')",
            &[&thread,&seq,&f.machine,&machine_seq,&actor,&user,&kind]).await.unwrap();
    }
    let store = ProviderSessions::new(
        f.db.pool.clone(),
        "gateway-tests",
        ProviderRegistry::synthetic_fixture(),
        Duration::from_secs(30),
    )
    .unwrap();
    let lease = store.begin(thread).await.unwrap();
    f.accounting
        .authorize_scope(&lease, f.machine)
        .await
        .unwrap()
}
impl Fixture {
    fn owner(&self) -> Principal {
        Principal::User {
            id: self.person,
            instance_admin: false,
            via: hearth_control::principal::Via::Internal,
        }
    }
    async fn scope(&self) -> AccountingScope {
        self.accounting
            .authorize_scope(&self.lease, self.machine)
            .await
            .unwrap()
    }
    async fn limits(&self, team: i64, person: i64) {
        self.accounting
            .set_limit(&self.owner(), self.team, None, team)
            .await
            .unwrap();
        self.accounting
            .set_limit(&self.owner(), self.team, Some(self.person), person)
            .await
            .unwrap();
    }
    async fn reserve(&self, scope: &AccountingScope, amount: i64) -> Reservation {
        admitted(
            self.accounting
                .reserve(scope, Uuid::new_v4(), amount, Duration::from_secs(30))
                .await
                .unwrap(),
        )
    }
}
fn admitted(result: Admission) -> Reservation {
    match result {
        Admission::Reserved(r) => r,
        other => panic!("expected reservation, got {other:?}"),
    }
}
fn usage(cost: i64) -> Usage {
    Usage {
        input_tokens: Some(10),
        output_tokens: Some(20),
        cache_read_tokens: Some(0),
        cache_write_tokens: Some(0),
        total_tokens: 30,
        cost_micros: Some(cost),
    }
}

#[tokio::test]
async fn pending_comparison_holds_share_the_gateway_spending_limit() {
    let f = fixture().await;
    f.limits(100, 100).await;
    let scope = f.scope().await;
    let mut client = f.db.connect().await;
    let tx = client.transaction().await.unwrap();
    let row = tx.query_one("INSERT INTO model_calls(thread_id,team_id,machine_id,user_id,purpose,model,owner) VALUES($1,$2,$3,$4,'comparison','managed','comparison-owner') RETURNING id,date_trunc('month',started_at AT TIME ZONE 'UTC')::date::text", &[&f.lease.scope().thread,&f.team,&f.machine,&f.person]).await.unwrap();
    let call: i64 = row.get(0);
    let month: String = row.get(1);
    tx.execute("INSERT INTO comparison_reservations(model_call_id,reserved_micros,month) VALUES($1,70,$2::text::date)", &[&call,&month]).await.unwrap();
    tx.commit().await.unwrap();
    let accepted = f
        .accounting
        .reserve(&scope, Uuid::new_v4(), 20, Duration::from_secs(30))
        .await
        .unwrap();
    assert!(
        matches!(accepted, Admission::Reserved(_)),
        "a funded request must fit beside the existing comparison hold: {accepted:?}"
    );
    let refused = f
        .accounting
        .reserve(&scope, Uuid::new_v4(), 11, Duration::from_secs(30))
        .await
        .unwrap();
    assert!(
        matches!(refused, Admission::Refused(BudgetRefusal::TeamExhausted)),
        "comparison and gateway holds must share the same limit: {refused:?}"
    );
}

#[tokio::test]
async fn comparison_ledger_call_requires_a_durable_reservation() {
    let f = fixture().await;
    let client = f.db.connect().await;
    let result = client.execute("INSERT INTO model_calls(thread_id,team_id,machine_id,user_id,purpose,model,owner) VALUES($1,$2,$3,$4,'comparison','managed','comparison-owner')", &[&f.lease.scope().thread,&f.team,&f.machine,&f.person]).await;
    assert!(
        result.is_err(),
        "an unreserved comparison call must not commit"
    );
}

#[tokio::test]
async fn gateway_requires_an_explicit_execution_grant_for_every_team_role() {
    for role in ["member", "admin", "owner"] {
        let f = fixture().await;
        let c = f.db.connect().await;
        c.execute(
            "UPDATE team_members SET role=$3 WHERE team_id=$1 AND user_id=$2",
            &[&f.team, &f.person, &role],
        )
        .await
        .unwrap();
        // An existing session and installed account cannot replace a grant.
        c.execute(
            "DELETE FROM machine_grants WHERE machine_id=$1 AND user_id=$2",
            &[&f.machine, &f.person],
        )
        .await
        .unwrap();
        assert!(
            f.accounting
                .authorize_scope(&f.lease, f.machine)
                .await
                .is_err(),
            "{role} without a grant"
        );
        c.execute(
            "INSERT INTO machine_grants(machine_id,user_id,role) VALUES($1,$2,'viewer')",
            &[&f.machine, &f.person],
        )
        .await
        .unwrap();
        assert!(
            f.accounting
                .authorize_scope(&f.lease, f.machine)
                .await
                .is_err(),
            "{role} with viewer"
        );
        c.execute(
            "UPDATE machine_grants SET role='editor' WHERE machine_id=$1 AND user_id=$2",
            &[&f.machine, &f.person],
        )
        .await
        .unwrap();
        let scope = f.scope().await;
        c.execute(
            "DELETE FROM machine_grants WHERE machine_id=$1 AND user_id=$2",
            &[&f.machine, &f.person],
        )
        .await
        .unwrap();
        assert!(
            f.accounting
                .authorize_scope(&f.lease, f.machine)
                .await
                .is_err(),
            "revoked {role}"
        );
        assert!(
            f.accounting
                .reserve(&scope, Uuid::new_v4(), 1, Duration::from_secs(30))
                .await
                .is_err()
        );
    }
}

#[tokio::test]
async fn another_quarantined_account_blocks_existing_gateway_sessions_and_new_reservations() {
    let f = fixture().await;
    let scope = f.scope().await;
    let c = f.db.connect().await;
    let other = common::insert_user(&f.db.pool, "historical@test").await;
    c.execute(
        "INSERT INTO machine_accounts(machine_id,user_id,reprovision_required) VALUES($1,$2,true)",
        &[&f.machine, &other],
    )
    .await
    .unwrap();
    assert!(
        f.accounting
            .authorize_scope(&f.lease, f.machine)
            .await
            .is_err()
    );
    assert!(f.accounting.revalidate_scope(&scope).await.is_err());
    assert!(
        f.accounting
            .reserve(&scope, Uuid::new_v4(), 1, Duration::from_secs(30))
            .await
            .is_err()
    );
}

#[tokio::test]
async fn scope_requires_current_person_machine_run_and_ingress_authority() {
    let f = fixture().await;
    let scope = f.scope().await;
    assert_eq!(scope.scope(), f.lease.scope());
    assert_eq!(scope.model_api(), ModelApi::OpenaiResponses);
    assert!(scope.expires_at_unix() > 0);
    assert!(
        f.accounting
            .authorize_scope(&f.lease, Uuid::new_v4())
            .await
            .is_err()
    );
    f.db.connect()
        .await
        .execute(
            "DELETE FROM team_members WHERE team_id=$1 AND user_id=$2",
            &[&f.team, &f.person],
        )
        .await
        .unwrap();
    assert!(f.accounting.revalidate_scope(&scope).await.is_err());
    assert!(
        f.accounting
            .reserve(&scope, Uuid::new_v4(), 1, Duration::from_secs(30))
            .await
            .is_err()
    );
}

#[tokio::test]
async fn missing_limits_fail_closed_and_only_team_owner_sets_audited_limits() {
    let f = fixture().await;
    let scope = f.scope().await;
    assert_eq!(
        f.accounting
            .reserve(&scope, Uuid::new_v4(), 10, Duration::from_secs(30))
            .await
            .unwrap(),
        Admission::Refused(BudgetRefusal::MissingTeamLimit)
    );
    assert!(
        f.accounting
            .set_limit(&Principal::LocalAdmin, f.team, None, 100)
            .await
            .is_err()
    );
    f.accounting
        .set_limit(&f.owner(), f.team, None, 100)
        .await
        .unwrap();
    assert_eq!(
        f.accounting
            .reserve(&scope, Uuid::new_v4(), 10, Duration::from_secs(30))
            .await
            .unwrap(),
        Admission::Refused(BudgetRefusal::MissingPersonLimit)
    );
    f.accounting
        .set_limit(&f.owner(), f.team, Some(f.person), 100)
        .await
        .unwrap();
    f.reserve(&scope, 10).await;
    let audit: i64 =
        f.db.connect()
            .await
            .query_one(
                "SELECT count(*) FROM audit_events WHERE action='gateway.budget.set'",
                &[],
            )
            .await
            .unwrap()
            .get(0);
    assert_eq!(
        audit, 2,
        "successful limit changes are audited in their transaction"
    );
}

#[tokio::test]
async fn concurrent_reservations_cannot_overspend_person_or_team_capacity() {
    for same_person in [true, false] {
        let f = fixture().await;
        f.limits(if same_person { 200 } else { 100 }, 100).await;
        let a_scope = f.scope().await;
        let b_scope = extra_scope(&f, same_person).await;
        assert_ne!(a_scope.scope().thread, b_scope.scope().thread);
        let (a, b) = tokio::join!(
            f.accounting
                .reserve(&a_scope, Uuid::new_v4(), 60, Duration::from_secs(30)),
            f.accounting
                .reserve(&b_scope, Uuid::new_v4(), 60, Duration::from_secs(30))
        );
        let results = [a.unwrap(), b.unwrap()];
        assert_eq!(
            results
                .iter()
                .filter(|r| matches!(r, Admission::Reserved(_)))
                .count(),
            1
        );
        let expected = if same_person {
            BudgetRefusal::PersonExhausted
        } else {
            BudgetRefusal::TeamExhausted
        };
        assert!(
            results.contains(&Admission::Refused(expected)),
            "distinct sessions must serialize the shared budget"
        );
    }
}

#[tokio::test]
async fn replay_is_one_attempt_and_changed_estimate_is_refused() {
    let f = fixture().await;
    f.limits(100, 100).await;
    let scope = f.scope().await;
    let key = Uuid::new_v4();
    let first = admitted(
        f.accounting
            .reserve(&scope, key, 60, Duration::from_secs(30))
            .await
            .unwrap(),
    );
    let replay = admitted(
        f.accounting
            .reserve(&scope, key, 60, Duration::from_secs(30))
            .await
            .unwrap(),
    );
    assert!(first.fresh());
    assert!(!replay.fresh());
    assert_eq!(first.model_call(), replay.model_call());
    assert!(
        f.accounting
            .reserve(&scope, key, 61, Duration::from_secs(30))
            .await
            .is_err()
    );
}

#[tokio::test]
async fn exact_settlement_releases_only_proven_difference_and_is_idempotent() {
    let f = fixture().await;
    f.limits(100, 100).await;
    let scope = f.scope().await;
    let r = f.reserve(&scope, 60).await;
    let finalization = f
        .accounting
        .settle(&r, CallOutcome::Ok, Some(usage(30)))
        .await
        .unwrap();
    assert_eq!(
        (finalization.kind, finalization.charged_micros),
        (FinalizationKind::Exact, 30)
    );
    assert_eq!(
        f.accounting
            .settle(&r, CallOutcome::Ok, Some(usage(30)))
            .await
            .unwrap(),
        finalization
    );
    assert!(
        f.accounting
            .settle(&r, CallOutcome::Ok, Some(usage(29)))
            .await
            .is_err()
    );
    f.reserve(&scope, 70).await;
    assert!(matches!(
        f.accounting
            .reserve(&scope, Uuid::new_v4(), 1, Duration::from_secs(30))
            .await
            .unwrap(),
        Admission::Refused(_)
    ));
    let c = f.db.connect().await;
    let tokens: i64 = c
        .query_one(
            "SELECT tokens_used FROM threads WHERE id=$1",
            &[&scope.scope().thread],
        )
        .await
        .unwrap()
        .get(0);
    assert_eq!(
        tokens, 30,
        "provider measurements count against thread budget exactly once"
    );
    assert!(
        c.execute(
            "UPDATE gateway_finalizations SET charged_micros=0 WHERE reservation_id=$1",
            &[&r.id()]
        )
        .await
        .is_err()
    );
}

#[tokio::test]
async fn unknown_usage_retains_estimate_without_fabricating_ledger_tokens_or_cost() {
    let f = fixture().await;
    f.limits(100, 100).await;
    let scope = f.scope().await;
    let r = f.reserve(&scope, 60).await;
    let terminal = f
        .accounting
        .settle(&r, CallOutcome::Error, None)
        .await
        .unwrap();
    assert_eq!(
        (terminal.kind, terminal.charged_micros),
        (FinalizationKind::Unknown, 60)
    );
    assert!(matches!(
        f.accounting
            .reserve(&scope, Uuid::new_v4(), 41, Duration::from_secs(30))
            .await
            .unwrap(),
        Admission::Refused(_)
    ));
    let row =
        f.db.connect()
            .await
            .query_one(
                "SELECT input_tokens,output_tokens,cost_micros FROM model_calls WHERE id=$1",
                &[&r.model_call()],
            )
            .await
            .unwrap();
    assert_eq!(
        (
            row.get::<_, Option<i64>>(0),
            row.get::<_, Option<i64>>(1),
            row.get::<_, Option<i64>>(2)
        ),
        (None, None, None)
    );
}

#[tokio::test]
async fn recovery_fences_a_dead_owner_without_abandoning_a_live_owner() {
    let f = fixture().await;
    f.limits(100, 100).await;
    let scope = f.scope().await;
    let r = f.reserve(&scope, 60).await;
    assert_eq!(
        f.accounting.recover().await.unwrap(),
        0,
        "current live attempts remain pending"
    );
    let replacement = GatewayAccounting::new(f.db.pool.clone(), "replacement").unwrap();
    assert_eq!(
        replacement.recover().await.unwrap(),
        0,
        "another live owner is not dead"
    );
    let owner: String =
        f.db.connect()
            .await
            .query_one(
                "SELECT owner FROM gateway_reservations WHERE id=$1",
                &[&r.id()],
            )
            .await
            .unwrap()
            .get(0);
    // Terminate only the dedicated connection that owns this fixture's
    // advisory lock; the accounting object must not reconnect and resume it.
    let terminated: bool =
        f.db.connect()
            .await
            .query_one(
                "SELECT pg_terminate_backend(l.pid) FROM pg_locks l
         WHERE l.locktype='advisory' AND l.granted AND l.objsubid=1
           AND l.classid=((hashtextextended($1,484541525448)>>32)&4294967295)::oid
           AND l.objid=(hashtextextended($1,484541525448)&4294967295)::oid",
                &[&owner],
            )
            .await
            .unwrap()
            .get(0);
    assert!(terminated);
    assert!(
        f.accounting
            .reserve(&scope, Uuid::new_v4(), 1, Duration::from_secs(30))
            .await
            .is_err()
    );
    assert_eq!(replacement.recover().await.unwrap(), 1);
    assert_eq!(replacement.recover().await.unwrap(), 0);
    assert!(
        f.accounting
            .settle(&r, CallOutcome::Ok, Some(usage(1)))
            .await
            .is_err()
    );
    let row=f.db.connect().await.query_one("SELECT f.kind,f.charged_micros,c.outcome,c.cost_micros FROM gateway_finalizations f JOIN gateway_reservations r ON r.id=f.reservation_id JOIN model_calls c ON c.id=r.model_call_id WHERE r.id=$1",&[&r.id()]).await.unwrap();
    assert_eq!(
        (
            row.get::<_, String>(0),
            row.get::<_, i64>(1),
            row.get::<_, String>(2)
        ),
        ("abandoned".into(), 60, "abandoned".into())
    );
    assert_eq!(row.get::<_, Option<i64>>(3), None);
}

#[tokio::test]
async fn ledger_cannot_finish_outside_atomic_gateway_finalization() {
    let f = fixture().await;
    f.limits(100, 100).await;
    let scope = f.scope().await;
    let r = f.reserve(&scope, 60).await;
    let c = f.db.connect().await;
    assert!(
        c.execute(
            "UPDATE model_calls SET outcome='abandoned',finished_at=clock_timestamp() WHERE id=$1",
            &[&r.model_call()]
        )
        .await
        .is_err()
    );
    f.accounting
        .settle(&r, CallOutcome::Ok, Some(usage(10)))
        .await
        .unwrap();
}

#[tokio::test]
async fn shared_builtin_cost_counts_and_person_limit_can_be_tighter_than_team() {
    let f = fixture().await;
    f.limits(200, 100).await;
    let scope = f.scope().await;
    f.db.connect().await.execute("INSERT INTO model_calls(thread_id,team_id,machine_id,user_id,purpose,model,owner,outcome,finished_at,input_tokens,output_tokens,cost_micros) VALUES($1,$2,$3,$4,'turn','managed','builtin','ok',clock_timestamp(),10,20,50)",&[&scope.scope().thread,&f.team,&f.machine,&f.person]).await.unwrap();
    assert_eq!(
        f.accounting
            .reserve(&scope, Uuid::new_v4(), 51, Duration::from_secs(30))
            .await
            .unwrap(),
        Admission::Refused(BudgetRefusal::PersonExhausted)
    );
    f.reserve(&scope, 50).await;
}

#[tokio::test]
async fn idle_recovery_is_bounded_and_real_activity_delays_abandonment() {
    let f = fixture().await;
    f.limits(100, 100).await;
    let scope = f.scope().await;
    assert!(
        f.accounting
            .reserve(&scope, Uuid::new_v4(), 10, Duration::ZERO)
            .await
            .is_err()
    );
    assert!(
        f.accounting
            .reserve(&scope, Uuid::new_v4(), 10, Duration::from_secs(301))
            .await
            .is_err()
    );
    let r = admitted(
        f.accounting
            .reserve(&scope, Uuid::new_v4(), 60, Duration::from_secs(3))
            .await
            .unwrap(),
    );
    tokio::time::sleep(Duration::from_secs(2)).await;
    f.accounting.touch(&r, &scope).await.unwrap();
    tokio::time::sleep(Duration::from_secs(2)).await;
    assert_eq!(
        f.accounting.recover().await.unwrap(),
        0,
        "real activity extends the idle deadline"
    );
    tokio::time::sleep(Duration::from_secs(2)).await;
    assert_eq!(f.accounting.recover().await.unwrap(), 1);
    assert!(
        f.accounting.touch(&r, &scope).await.is_err(),
        "activity cannot revive a finalized attempt"
    );
}

#[tokio::test]
async fn partial_measurements_remain_unknown_and_do_not_invent_thread_usage() {
    let f = fixture().await;
    f.limits(100, 100).await;
    let scope = f.scope().await;
    let r = f.reserve(&scope, 60).await;
    let partial = Usage {
        input_tokens: Some(10),
        total_tokens: 10,
        ..Usage::default()
    };
    assert!(
        f.accounting
            .settle(
                &r,
                CallOutcome::Ok,
                Some(Usage {
                    cost_micros: Some(1),
                    ..partial
                })
            )
            .await
            .is_err()
    );
    let finalization = f
        .accounting
        .settle(&r, CallOutcome::Error, Some(partial))
        .await
        .unwrap();
    assert_eq!(
        (finalization.kind, finalization.charged_micros),
        (FinalizationKind::Unknown, 60)
    );
    let c = f.db.connect().await;
    let row = c
        .query_one(
            "SELECT input_tokens,output_tokens,cost_micros FROM model_calls WHERE id=$1",
            &[&r.model_call()],
        )
        .await
        .unwrap();
    assert_eq!(
        (
            row.get::<_, Option<i64>>(0),
            row.get::<_, Option<i64>>(1),
            row.get::<_, Option<i64>>(2)
        ),
        (Some(10), None, None)
    );
    assert_eq!(
        c.query_one(
            "SELECT tokens_used FROM threads WHERE id=$1",
            &[&scope.scope().thread]
        )
        .await
        .unwrap()
        .get::<_, i64>(0),
        0
    );
}

#[tokio::test]
async fn actual_cost_above_reservation_is_recorded_and_blocks_later_admission() {
    let f = fixture().await;
    f.limits(100, 100).await;
    let scope = f.scope().await;
    let r = f.reserve(&scope, 60).await;
    let finalization = f
        .accounting
        .settle(&r, CallOutcome::Ok, Some(usage(120)))
        .await
        .unwrap();
    assert_eq!(
        finalization.charged_micros, 120,
        "a reserve is not a cap on measured provider cost"
    );
    assert!(matches!(
        f.accounting
            .reserve(&scope, Uuid::new_v4(), 1, Duration::from_secs(30))
            .await
            .unwrap(),
        Admission::Refused(_)
    ));
}

#[tokio::test]
async fn baseline_only_excludes_completed_unpriced_history() {
    let f = fixture().await;
    f.limits(100, 100).await;
    let scope = f.scope().await;
    let c = f.db.connect().await;
    c.execute("INSERT INTO model_calls(thread_id,team_id,machine_id,user_id,purpose,model,owner,outcome,started_at,finished_at,input_tokens,output_tokens) VALUES($1,$2,$3,$4,'turn','managed','historic','ok',clock_timestamp()-interval '2 minutes',clock_timestamp()-interval '1 minute',10,20)", &[&scope.scope().thread,&f.team,&f.machine,&f.person]).await.unwrap();
    assert_eq!(
        f.accounting
            .reserve(&scope, Uuid::new_v4(), 1, Duration::from_secs(30))
            .await
            .unwrap(),
        Admission::Refused(BudgetRefusal::UnknownHistoricalCost)
    );
    assert!(
        f.accounting
            .baseline_unpriced_usage(&Principal::System, f.team)
            .await
            .is_err()
    );
    let (_, count) = f
        .accounting
        .baseline_unpriced_usage(&f.owner(), f.team)
        .await
        .unwrap();
    assert_eq!(count, 1);
    assert!(
        f.accounting
            .baseline_unpriced_usage(&f.owner(), f.team)
            .await
            .is_err()
    );
    assert!(
        c.execute(
            "UPDATE gateway_unpriced_baselines SET cutoff=clock_timestamp() WHERE team_id=$1",
            &[&f.team]
        )
        .await
        .is_err()
    );
    assert!(
        c.execute(
            "DELETE FROM gateway_unpriced_baselines WHERE team_id=$1",
            &[&f.team]
        )
        .await
        .is_err()
    );
    let reservation = f.reserve(&scope, 20).await;
    f.accounting
        .settle(&reservation, CallOutcome::Ok, Some(usage(10)))
        .await
        .unwrap();
    c.execute("INSERT INTO model_calls(thread_id,team_id,machine_id,user_id,purpose,model,owner,outcome,finished_at) VALUES($1,$2,$3,$4,'turn','managed','later','abandoned',clock_timestamp())", &[&scope.scope().thread,&f.team,&f.machine,&f.person]).await.unwrap();
    assert_eq!(
        f.accounting
            .reserve(&scope, Uuid::new_v4(), 1, Duration::from_secs(30))
            .await
            .unwrap(),
        Admission::Refused(BudgetRefusal::UnknownHistoricalCost)
    );
    assert_eq!(c.query_one("SELECT count(*) FROM model_calls_accounted WHERE team_id=$1 AND owner='historic' AND cost_micros IS NULL", &[&f.team]).await.unwrap().get::<_,i64>(0),1);
}

#[tokio::test]
async fn baseline_does_not_hide_an_unfinished_older_call() {
    let f = fixture().await;
    f.limits(100, 100).await;
    let scope = f.scope().await;
    let c = f.db.connect().await;
    c.execute("INSERT INTO model_calls(thread_id,team_id,machine_id,user_id,purpose,model,owner,started_at) VALUES($1,$2,$3,$4,'turn','managed','inflight',clock_timestamp()-interval '1 minute')", &[&scope.scope().thread,&f.team,&f.machine,&f.person]).await.unwrap();
    let (_, count) = f
        .accounting
        .baseline_unpriced_usage(&f.owner(), f.team)
        .await
        .unwrap();
    assert_eq!(count, 0);
    assert_eq!(
        f.accounting
            .reserve(&scope, Uuid::new_v4(), 1, Duration::from_secs(30))
            .await
            .unwrap(),
        Admission::Refused(BudgetRefusal::UnknownHistoricalCost)
    );
}

#[tokio::test]
async fn unpriced_unreserved_history_does_not_turn_into_available_budget() {
    let f = fixture().await;
    f.limits(100, 100).await;
    let scope = f.scope().await;
    f.db.connect().await.execute("INSERT INTO model_calls(thread_id,team_id,machine_id,user_id,purpose,model,owner,outcome,finished_at) VALUES($1,$2,$3,$4,'turn','managed','builtin','abandoned',clock_timestamp())",
        &[&scope.scope().thread,&f.team,&f.machine,&f.person]).await.unwrap();
    assert_eq!(
        f.accounting
            .reserve(&scope, Uuid::new_v4(), 1, Duration::from_secs(30))
            .await
            .unwrap(),
        Admission::Refused(BudgetRefusal::UnknownHistoricalCost)
    );
}

#[tokio::test]
async fn a_new_user_turn_supersedes_the_previous_accounting_scope() {
    let f = fixture().await;
    let scope = f.scope().await;
    f.accounting.revalidate_scope(&scope).await.unwrap();
    let c = f.db.connect().await;
    let seq: i64 = c
        .query_one(
            "SELECT coalesce(max(seq),0)+1 FROM thread_events WHERE thread_id=$1",
            &[&scope.scope().thread],
        )
        .await
        .unwrap()
        .get(0);
    let machine_seq: i64 = c
        .query_one(
            "UPDATE machine_event_counters SET seq=seq+1 WHERE machine_id=$1 RETURNING seq",
            &[&f.machine],
        )
        .await
        .unwrap()
        .get(0);
    c.execute("INSERT INTO thread_events(thread_id,seq,machine_id,machine_seq,actor_kind,actor_user,kind,payload) VALUES($1,$2,$3,$4,'user',$5,'user.message','{}')",
        &[&scope.scope().thread,&seq,&f.machine,&machine_seq,&f.person]).await.unwrap();
    assert!(
        f.accounting.revalidate_scope(&scope).await.is_err(),
        "an older run must not authorize a newer user turn"
    );
}

#[tokio::test]
async fn authority_expiring_while_waiting_for_budget_locks_cannot_allocate_a_call() {
    let f = fixture().await;
    f.limits(100, 100).await;
    let mut c = f.db.connect().await;
    c.execute("UPDATE provider_runtime_sessions SET expires_at=clock_timestamp()+interval '1 second' WHERE id=$1",&[&f.lease.scope().session]).await.unwrap();
    let scope = f.scope().await;
    let tx = c.transaction().await.unwrap();
    tx.query(
        "SELECT team_id FROM gateway_budgets WHERE team_id=$1 FOR UPDATE",
        &[&f.team],
    )
    .await
    .unwrap();
    let release = async {
        tokio::time::sleep(Duration::from_secs(2)).await;
        tx.commit().await.unwrap();
    };
    let (result, ()) = tokio::join!(
        f.accounting
            .reserve(&scope, Uuid::new_v4(), 10, Duration::from_secs(30)),
        release
    );
    assert!(
        result.is_err(),
        "admission must recheck time after a contended budget lock"
    );
    let count: i64 = c
        .query_one(
            "SELECT count(*) FROM model_calls WHERE purpose='gateway'",
            &[],
        )
        .await
        .unwrap()
        .get(0);
    assert_eq!(count, 0, "expired authority allocates no ledger attempt");
}

#[path = "gateway_accounting/evidence.rs"]
mod evidence;

#[path = "gateway_accounting/timing.rs"]
mod timing;

#[path = "gateway_accounting/audit.rs"]
mod audit;

#[path = "gateway_accounting/process_owner.rs"]
mod process_owner;
