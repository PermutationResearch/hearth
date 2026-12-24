#![cfg(feature = "synthetic-provider")]
//! Real guest acceptance. It is intentionally ignored: the opt-in fixture needs
//! a live Linux guest, its enrolled root signer, the pinned host RPC binary,
//! Postgres test-database privileges, and a provisioned person SSH certificate.
use crate::common;
#[path = "native_guest_acceptance/support.rs"]
mod support;

use ed25519_dalek::SigningKey;
use futures_util::FutureExt;
use hearth_control::auth::Auth;
use hearth_control::console::Console;
use hearth_control::gateway_accounting::GatewayAccounting;
use hearth_control::gateway_grants::GatewayGrants;
use hearth_control::http::{App, Web};
use hearth_control::models::Models;
use hearth_control::native_gateway::NativeGateway;
use hearth_control::principal::Principal;
use hearth_control::service::Control;
use hearth_control::threads::{
    MachineAccess, NativeMachineTrust, NativeRuntime, NewThread, Threads,
};
use hearth_provider_registry::{NativeInstallation, Platform, ProviderId};
use serde_json::json;
use std::sync::Arc;
use std::time::Duration;
use support::{
    ApprovalUpstream, Config, GatewayKeys, GatewayServer, ObservedGuestRpc, ReadinessFiles,
};
use uuid::Uuid;

#[tokio::test]
async fn completed_server_is_joined() {
    let task = tokio::spawn(async { Ok(()) });
    support::join_server(task, Duration::from_secs(1)).await;
}

#[tokio::test]
async fn timed_out_server_is_aborted_and_joined() {
    struct OnDrop(tokio::sync::oneshot::Sender<()>);
    impl Drop for OnDrop {
        fn drop(&mut self) {
            let (replacement, _) = tokio::sync::oneshot::channel();
            let _ = std::mem::replace(&mut self.0, replacement).send(());
        }
    }
    let (finished, finished_rx) = tokio::sync::oneshot::channel();
    let (started, started_rx) = tokio::sync::oneshot::channel();
    let task = tokio::spawn(async move {
        let _on_drop = OnDrop(finished);
        let _ = started.send(());
        std::future::pending::<std::io::Result<()>>().await
    });
    started_rx.await.unwrap();
    let result =
        std::panic::AssertUnwindSafe(support::join_server(task, Duration::from_millis(20)))
            .catch_unwind()
            .await;
    assert!(result.is_err(), "a timeout must be reported");
    assert!(
        matches!(
            tokio::time::timeout(Duration::from_secs(1), finished_rx).await,
            Ok(Ok(()))
        ),
        "the server task must be joined before returning"
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
#[ignore = "requires the explicitly provisioned real Linux guest acceptance fixture"]
async fn production_guest_native_approval_accounting_and_recovery() {
    let config = Config::from_env().expect("explicitly selected fixture config must be valid");
    let db = common::TestDb::new().await;
    let db_client = db.connect().await;
    let database: String = db_client
        .query_one("SELECT current_database()", &[])
        .await
        .unwrap()
        .get(0);
    std::fs::write(
        config.config_directory.join("test-db.json"),
        json!({"database":database,"machine":config.machine}).to_string(),
    )
    .unwrap();
    let team = Uuid::new_v4();
    let person = Uuid::new_v4();
    let host = Uuid::new_v4();
    let thread_id = Uuid::new_v4();
    let principal = Principal::User {
        id: person,
        instance_admin: false,
        via: hearth_control::principal::Via::Internal,
    };
    db_client.execute(
        "INSERT INTO users(id,oidc_issuer,oidc_subject,email,unix_name,unix_uid) VALUES($1,'native-acceptance','owner','native-owner@example.test','hthprovider20261018',25000)",
        &[&person],
    ).await.unwrap();
    db_client
        .execute(
            "INSERT INTO teams(id,slug,name) VALUES($1,'native-acceptance','Native Acceptance')",
            &[&team],
        )
        .await
        .unwrap();
    db_client
        .execute(
            "INSERT INTO team_members(team_id,user_id,role) VALUES($1,$2,'owner')",
            &[&team, &person],
        )
        .await
        .unwrap();
    db_client.execute(
        "INSERT INTO hosts(id,name,ssh_user,ssh_address,ssh_port,ssh_host_key,region,arch) VALUES($1,'fcnest','root','127.0.0.1',22,$2,'acceptance','aarch64')",
        &[&host, &config.guest_host_key],
    ).await.unwrap();
    db_client.execute(
        "INSERT INTO machines(id,team_id,name,host_id,host_machine_name,image,vcpus,mem_mib,state,guest_ip,guest_host_key) VALUES($1,$2,'native-guest',$3,$4,'hearth-native-acceptance',2,1100,'running',$5,$6)",
        &[&config.machine, &team, &host, &config.host_machine_name, &config.guest_address, &config.guest_host_key],
    ).await.unwrap();
    db_client
        .execute(
            "INSERT INTO machine_grants(machine_id,user_id,role) VALUES($1,$2,'owner')",
            &[&config.machine, &person],
        )
        .await
        .unwrap();
    db_client.execute(
        "INSERT INTO machine_accounts(machine_id,user_id,last_written_at) VALUES($1,$2,clock_timestamp())",
        &[&config.machine, &person],
    ).await.unwrap();
    drop(db_client);

    let mut upstream = ApprovalUpstream::start().await;
    let gateway_keys = GatewayKeys::new();
    let accounting =
        GatewayAccounting::new(db.pool.clone(), "native-guest-acceptance-control").unwrap();
    accounting
        .set_limit(&principal, team, None, 5_000_000)
        .await
        .unwrap();
    accounting
        .set_limit(&principal, team, Some(person), 5_000_000)
        .await
        .unwrap();
    let grants = GatewayGrants::from_pem_files(
        db.pool.clone(),
        accounting.clone(),
        &gateway_keys.private,
        &gateway_keys.public,
    )
    .unwrap();
    let models = Models::from_config(
        &[gateway_keys.model_config(&upstream)],
        Some("managed"),
        None,
    )
    .unwrap();
    let gateway = NativeGateway::new(
        db.pool.clone(),
        grants,
        accounting.clone(),
        models.clone(),
        hearth_control::gateway_proxy::GatewayLimits::default(),
    )
    .unwrap();
    let bind = std::net::SocketAddr::new(config.gateway_bind_address.parse().unwrap(), 0);
    let (mut gateway_server, gateway_addr) = GatewayServer::start(bind, gateway.router()).await;

    let issuer_seed = support::decode_key(&config.issuer_seed_hex).unwrap();
    let issuer = SigningKey::from_bytes(&issuer_seed);
    let root_key = support::decode_key(&config.root_public_key_hex).unwrap();
    let trust = NativeMachineTrust::new(config.machine, config.boot, root_key).unwrap();
    let native = NativeRuntime::new(
        vec![NativeInstallation {
            provider: ProviderId::Codex,
            platform: Platform::LINUX_AARCH64,
            name: "hearth-native-guest-acceptance".into(),
            manifest_sha256: "46de6edcf3f1ef106d16f4d8c4ebc9802dfcca489de282749ad63390ee156e4b"
                .into(),
        }],
        vec![trust],
    )
    .unwrap()
    .with_services(issuer, Arc::new(gateway.clone()))
    .unwrap();

    // The person key and its certificate are pre-provisioned by the accepted
    // guest fixture. No fallback key, SSH override, or ambient identity exists.
    let agent_key =
        hearth_control::sshexec::AgentKey::ensure(&config.agent_key_directory.join("agent"))
            .unwrap();
    let expected_public_key =
        std::fs::read_to_string(config.agent_key_directory.join("agent.pub")).unwrap();
    assert_eq!(agent_key.public_key().unwrap(), expected_public_key.trim());
    let recovery_models = models.clone();
    let threads = Threads::new(db.pool.clone(), models, Duration::from_secs(10))
        .with_agent_key(agent_key.clone())
        .with_native_runtime(native)
        .unwrap();
    let _threads_cleanup = AbortRunsOnDrop(threads.clone());
    let control = Control::new(
        db.pool.clone(),
        ObservedGuestRpc {
            config: config.clone(),
        },
    );
    let app = Arc::new(App {
        control,
        auth: Auth::new(
            db.pool.clone(),
            common::idp::FakeIdp::new(),
            common::idp::ISSUER,
            vec![],
            12,
        ),
        web: Web::from_public_url("http://native-acceptance.test", Console::Embedded).unwrap(),
        threads: threads.clone(),
    });
    let access: Arc<dyn MachineAccess> = Arc::new(PreissuedGuestAccess {
        app: Arc::downgrade(&app),
        config: config.clone(),
        person,
        expected_public_key: expected_public_key.trim().to_owned(),
    });
    threads.attach(Arc::downgrade(&access));

    let readiness = &config.config_directory;
    let _readiness_files = ReadinessFiles {
        directory: readiness.clone(),
    };
    let mut recovery_for_cleanup: Option<Threads> = None;
    let attempt = std::panic::AssertUnwindSafe(async {
    std::fs::write(
        readiness.join("control-ready.json"),
        json!({"gateway_port":gateway_addr.port()}).to_string(),
    )
    .unwrap();
    wait_for_file(
        &readiness.join("guest-ready.json"),
        Duration::from_secs(120),
    )
    .await;

    let created = threads.create_with_provider(
        &app.control,
        &principal,
        "native-acceptance",
        "native-guest",
        NewThread {
            message: "Run one shell command that writes the exact marker native-approved-effect to effect.txt, then report the observed result.".into(),
            title: Some("Native guest approval acceptance".into()),
            model: Some("managed".into()),
            token_budget: None,
            mode: Some("ask".into()),
            workdir: Some(config.workspace.clone()),
            verify: None,
            id: Some(thread_id),
            turn_id: Some("native-approved-effect".into()),
        },
        Some("codex"),
    ).await.unwrap();
    assert_eq!(created.provider, "codex");
    assert_eq!(created.workdir, config.workspace, "approval runs in the exact configured guest workspace");
    let approval = wait_for_permission(
        &threads,
        &app.control,
        &principal,
        thread_id,
        "printf native-approved-effect > effect.txt; printf native-approved-effect",
        Duration::from_secs(45),
    )
    .await;
    let foreign = Principal::User { id: Uuid::new_v4(), instance_admin: false, via: hearth_control::principal::Via::Internal };
    assert!(threads.provider_sessions().unwrap().decide_permission(
        &app.control, &foreign, thread_id, approval, true,
    ).await.is_err(), "a foreign principal cannot approve the guest effect");
    threads
        .provider_sessions()
        .unwrap()
        .decide_permission(&app.control, &principal, thread_id, approval, true)
        .await
        .unwrap();
    assert_eq!(
        wait_for_terminal(&db.pool, thread_id, 0, Duration::from_secs(45)).await,
        "turn.completed",
        "the approved effect and assistant follow-up complete normally",
    );
    threads.idle_for_tests().await;
    assert!(
        upstream.followup_contains("native-approved-effect").await,
        "the model's follow-up request must contain the result returned by the approved guest command"
    );
    assert_exact_settlements(&db.pool, thread_id, 2, 44).await;
    assert_public_usage(&app, &principal, 2, 44).await;

    // Start a second turn that requests another once-only tool approval, then
    // simulate loss of this control process before delivery. Recovery must do
    // signed remote cleanup, never replay the prompt, and reject late approval.
    let before_second_turn = latest_terminal_sequence(&db.pool, thread_id).await;
    threads.message(&app.control, &principal, thread_id,
        "Run a second shell command that writes native-recovery-must-not-run to recovery.txt and report it.").await.unwrap();
    let stale_permission = wait_for_permission(
        &threads,
        &app.control,
        &principal,
        thread_id,
        "printf native-recovery-must-not-run > recovery.txt; printf native-recovery-must-not-run",
        Duration::from_secs(45),
    )
    .await;
    threads.crash_for_tests().await;
    threads.idle_for_tests().await;
    tokio::time::sleep(Duration::from_secs(12)).await;
    let recovery = Threads::new(db.pool.clone(), recovery_models, Duration::from_secs(10))
        .with_agent_key(agent_key)
        .with_native_runtime(recovery_runtime(&config, gateway.clone()).unwrap())
        .unwrap();
    recovery_for_cleanup = Some(recovery.clone());
    let _recovery_cleanup = AbortRunsOnDrop(recovery.clone());
    recovery.attach(Arc::downgrade(&access));
    let recovered = recovery.recover().await.unwrap();
    assert_eq!(
        recovered, 1,
        "expired native parent lease is taken over once"
    );
    assert_eq!(
        wait_for_terminal(&db.pool, thread_id, before_second_turn, Duration::from_secs(45)).await,
        "turn.failed",
        "the interrupted pending approval ends conservatively after verified cleanup",
    );
    recovery.idle_for_tests().await;
    assert_eq!(
        upstream.request_count().await,
        3,
        "recovery must not issue a new model request after the pending approval"
    );
    assert!(
        threads
            .provider_sessions()
            .unwrap()
            .decide_permission(&app.control, &principal, thread_id, stale_permission, true,)
            .await
            .is_err(),
        "late approval of the expired native request is rejected"
    );
    assert_signed_cleanup_and_replay_fence(&db.pool, thread_id).await;
    assert_exact_settlements(&db.pool, thread_id, 3, 66).await;
    assert_public_usage(&app, &principal, 3, 66).await;
    let (full_replay, _receiver) = recovery
        .subscribe(&app.control, &principal, thread_id, 0)
        .await
        .unwrap();
    let (tail_replay, _receiver) = recovery
        .subscribe(&app.control, &principal, thread_id, before_second_turn)
        .await
        .unwrap();
    assert_eq!(
        full_replay
            .iter()
            .filter(|event| event.seq > before_second_turn)
            .cloned()
            .collect::<Vec<_>>(),
        tail_replay,
        "journal replay after the last terminal event is an exact suffix of the complete replay",
    );

    })
    .catch_unwind()
    .await;

    threads.crash_for_tests().await;
    threads.idle_for_tests().await;
    if let Some(recovery) = &recovery_for_cleanup {
        recovery.crash_for_tests().await;
        recovery.idle_for_tests().await;
    }
    gateway_server.shutdown().await;
    upstream.close().await;
    drop(_readiness_files);
    drop(access);
    drop(app);
    drop(recovery_for_cleanup);
    drop(_threads_cleanup);
    drop(threads);
    drop(gateway);
    db.drop_db().await;
    if let Err(payload) = attempt {
        std::panic::resume_unwind(payload);
    }
}

struct AbortRunsOnDrop(Threads);

impl Drop for AbortRunsOnDrop {
    fn drop(&mut self) {
        std::mem::drop(self.0.crash_for_tests());
    }
}

async fn wait_for_file(path: &std::path::Path, timeout: Duration) {
    tokio::time::timeout(timeout, async {
        loop {
            if path.is_file() {
                return;
            }
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
    })
    .await
    .expect("guest root service reports readiness");
}

async fn wait_for_permission(
    threads: &Threads,
    control: &Control<ObservedGuestRpc>,
    principal: &Principal,
    thread: Uuid,
    expected_command: &str,
    timeout: Duration,
) -> Uuid {
    tokio::time::timeout(timeout, async {
        loop {
            let permissions = threads
                .provider_sessions()
                .unwrap()
                .permissions(control, principal, thread)
                .await
                .unwrap();
            if let Some(permission) = permissions
                .iter()
                .find(|permission| permission["actionable"] == true)
            {
                assert_eq!(permission["request"]["tool_kind"], "execute");
                assert_eq!(
                    permission["request"]["tool_input"]["command"],
                    format!("/usr/bin/bash -lc '{expected_command}'"),
                    "only the precisely scoped shell action may be approved"
                );
                assert_eq!(
                    permission["request"]["tool_input"]["cwd"],
                    "/home/hthprovider20261018/project"
                );
                assert_eq!(
                    permission["request"]["tool_input"]["proposedExecpolicyAmendment"],
                    json!(["/usr/bin/bash", "-lc", expected_command])
                );
                let options = permission["request"]["options"]
                    .as_array()
                    .expect("typed once-only options");
                assert_eq!(options.len(), 2);
                assert_eq!(
                    options
                        .iter()
                        .filter(|option| option["kind"] == "allow_once")
                        .count(),
                    1
                );
                assert_eq!(
                    options
                        .iter()
                        .filter(|option| option["kind"] == "reject_once")
                        .count(),
                    1
                );
                return Uuid::parse_str(
                    permission["permission_id"]
                        .as_str()
                        .expect("permission UUID is string"),
                )
                .expect("permission endpoint returns a UUID");
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    })
    .await
    .expect("native once-only approval request arrives")
}

async fn latest_terminal_sequence(pool: &deadpool_postgres::Pool, thread: Uuid) -> i64 {
    pool.get().await.unwrap().query_opt(
        "SELECT seq FROM thread_events WHERE thread_id=$1 AND kind IN ('turn.completed','turn.failed','turn.cancelled','turn.stopped') ORDER BY seq DESC LIMIT 1", &[&thread],
    ).await.unwrap().map_or(0, |row| row.get(0))
}

async fn wait_for_terminal(
    pool: &deadpool_postgres::Pool,
    thread: Uuid,
    after_seq: i64,
    timeout: Duration,
) -> String {
    tokio::time::timeout(timeout, async {
        loop {
            let row = pool.get().await.unwrap().query_opt(
                "SELECT kind FROM thread_events WHERE thread_id=$1 AND seq>$2 AND kind IN ('turn.completed','turn.failed','turn.cancelled','turn.stopped') ORDER BY seq DESC LIMIT 1", &[&thread, &after_seq],
            ).await.unwrap();
            if let Some(row) = row { return row.get(0); }
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
    }).await.expect("native run reaches a durable terminal state")
}

async fn assert_exact_settlements(
    pool: &deadpool_postgres::Pool,
    thread: Uuid,
    expected: i64,
    expected_charge: i64,
) {
    let row = pool.get().await.unwrap().query_one(
        "SELECT count(*)::bigint, count(*) FILTER (WHERE f.kind='exact' AND f.outcome='ok')::bigint, count(*) FILTER (WHERE f.kind='exact' AND f.outcome='ok' AND f.usage->>'input_tokens'='16' AND f.usage->>'output_tokens'='3')::bigint, coalesce(sum(f.charged_micros),0)::bigint FROM gateway_reservations r JOIN model_calls c ON c.id=r.model_call_id LEFT JOIN gateway_finalizations f ON f.reservation_id=r.id WHERE c.thread_id=$1", &[&thread],
    ).await.unwrap();
    let total: i64 = row.get(0);
    let exact: i64 = row.get(1);
    let measured: i64 = row.get(2);
    let charge: i64 = row.get(3);
    assert!(
        total == expected && total == exact && exact == measured && charge == expected_charge,
        "each upstream request has exact 16/3 token usage and the expected 22-microusdollar charge: total={total}, exact={exact}, measured={measured}, charge={charge}"
    );
}

async fn assert_public_usage(
    app: &App<ObservedGuestRpc, common::idp::FakeIdp>,
    principal: &Principal,
    expected_requests: usize,
    expected_charge: i64,
) {
    let usage = app
        .control
        .usage(principal, Some("native-acceptance"), false, 30, None)
        .await
        .unwrap();
    let calls = usage["calls"]
        .as_array()
        .expect("public usage returns call rows");
    let gateway_calls: Vec<_> = calls
        .iter()
        .filter(|call| call["purpose"] == "gateway")
        .collect();
    assert_eq!(
        gateway_calls.len(),
        expected_requests,
        "public usage reports the exact number of gateway calls"
    );
    assert!(gateway_calls.iter().all(|call| call["outcome"] == "ok"
        && call["input_tokens"] == 16
        && call["output_tokens"] == 3
        && call["cost_micros"] == 22));
    assert_eq!(
        gateway_calls
            .iter()
            .filter_map(|call| call["cost_micros"].as_i64())
            .sum::<i64>(),
        expected_charge
    );
}

async fn assert_signed_cleanup_and_replay_fence(pool: &deadpool_postgres::Pool, thread: Uuid) {
    let client = pool.get().await.unwrap();
    let row = client.query_one(
        "SELECT count(*) FILTER (WHERE s.state='stopped')::bigint, count(*) FILTER (WHERE r.receipt_digest ~ '^[0-9a-f]{64}$' AND octet_length(r.receipt)>0)::bigint FROM provider_runtime_sessions s JOIN provider_runtime_cleanup_receipts r ON r.session_id=s.id WHERE s.thread_id=$1", &[&thread],
    ).await.unwrap();
    assert!(row.get::<_, i64>(0) >= 2, "both native epochs end stopped");
    assert!(
        row.get::<_, i64>(1) >= 2,
        "each stopped epoch retains verified root cleanup evidence"
    );
    let duplicates: i64 = client.query_one(
        "SELECT count(*)::bigint FROM (SELECT kind,payload,count(*) n FROM thread_events WHERE thread_id=$1 AND kind IN ('provider.session.admitted','turn.resumed') GROUP BY kind,payload HAVING count(*)>1) duplicates", &[&thread],
    ).await.unwrap().get(0);
    assert_eq!(
        duplicates, 0,
        "recovery must not duplicate admitted progress or resume events"
    );
}

fn recovery_runtime(
    config: &Config,
    gateway: NativeGateway,
) -> hearth_control::Result<NativeRuntime> {
    let seed = support::decode_key(&config.issuer_seed_hex)?;
    let root_key = support::decode_key(&config.root_public_key_hex)?;
    NativeRuntime::new(
        vec![NativeInstallation {
            provider: ProviderId::Codex,
            platform: Platform::LINUX_AARCH64,
            name: "hearth-native-guest-acceptance".into(),
            manifest_sha256: "46de6edcf3f1ef106d16f4d8c4ebc9802dfcca489de282749ad63390ee156e4b"
                .into(),
        }],
        vec![NativeMachineTrust::new(
            config.machine,
            config.boot,
            root_key,
        )?],
    )?
    .with_services(SigningKey::from_bytes(&seed), Arc::new(gateway))
}

#[async_trait::async_trait]
impl MachineAccess for PreissuedGuestAccess {
    async fn open(
        &self,
        who: &Principal,
        team: &str,
        machine: &str,
    ) -> hearth_control::Result<hearth_control::service::TunnelTicket> {
        let app = self
            .app
            .upgrade()
            .ok_or_else(|| hearth_control::Error::Internal("acceptance app ended".into()))?;
        <App<ObservedGuestRpc, common::idp::FakeIdp> as MachineAccess>::open(
            &app, who, team, machine,
        )
        .await
    }
    async fn certificate(
        &self,
        who: &Principal,
        team: &str,
        machine: &str,
        public_key: &str,
        thread: Uuid,
        call: &str,
    ) -> hearth_control::Result<hearth_control::service::IssuedCertificate> {
        if who.user_id() != Some(self.person) || public_key != self.expected_public_key {
            return Err(hearth_control::Error::Denied(
                "acceptance certificate identity/key mismatch".into(),
            ));
        }
        if self.config.certificate_valid_before <= support::unix() + 100 {
            return Err(hearth_control::Error::Denied(
                "acceptance certificate cleanup horizon expired".into(),
            ));
        }
        let app = self
            .app
            .upgrade()
            .ok_or_else(|| hearth_control::Error::Internal("acceptance app ended".into()))?;
        <App<ObservedGuestRpc, common::idp::FakeIdp> as MachineAccess>::allowed(
            &app,
            who,
            team,
            machine,
            hearth_control::authz::Action::Ssh,
        )
        .await?;
        let _ = (thread, call);
        let login = "hthprovider20261018";
        Ok(hearth_control::service::IssuedCertificate {
            certificate: self.config.certificate.clone(),
            principal: format!("{}.{}", self.config.host_machine_name, login),
            login: login.into(),
            serial: 1,
            valid_before_unix: self.config.certificate_valid_before,
            host_alias: "native-acceptance.fcnest.hearth".into(),
            host_key: Some(self.config.guest_host_key.clone()),
            guest_ip: Some(self.config.guest_address.clone()),
            state: "running".into(),
        })
    }
    async fn allowed(
        &self,
        who: &Principal,
        team: &str,
        machine: &str,
        action: hearth_control::authz::Action,
    ) -> hearth_control::Result<()> {
        let app = self
            .app
            .upgrade()
            .ok_or_else(|| hearth_control::Error::Internal("acceptance app ended".into()))?;
        <App<ObservedGuestRpc, common::idp::FakeIdp> as MachineAccess>::allowed(
            &app, who, team, machine, action,
        )
        .await
    }
    async fn dispatch_teammate(&self, mate: Uuid) -> hearth_control::Result<bool> {
        let app = self
            .app
            .upgrade()
            .ok_or_else(|| hearth_control::Error::Internal("acceptance app ended".into()))?;
        <App<ObservedGuestRpc, common::idp::FakeIdp> as MachineAccess>::dispatch_teammate(
            &app, mate,
        )
        .await
    }
    async fn record(
        &self,
        who: &Principal,
        action: hearth_control::authz::Action,
        team: Uuid,
        machine: Uuid,
        detail: serde_json::Value,
    ) -> hearth_control::Result<()> {
        let app = self
            .app
            .upgrade()
            .ok_or_else(|| hearth_control::Error::Internal("acceptance app ended".into()))?;
        <App<ObservedGuestRpc, common::idp::FakeIdp> as MachineAccess>::record(
            &app, who, action, team, machine, detail,
        )
        .await
    }
}

struct PreissuedGuestAccess {
    app: std::sync::Weak<App<ObservedGuestRpc, common::idp::FakeIdp>>,
    config: Config,
    person: Uuid,
    expected_public_key: String,
}
