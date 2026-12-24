//! Genuine native composition and owned cleanup for the opt-in workbench gate.
use super::common::TestDb;
use super::common::idp::FakeIdp;
use super::model::Model;
use crate::real_heartbox_evidence::Evidence;
use base64::Engine;
use base64::engine::general_purpose::STANDARD;
use hearth_control::auth::Auth;
use hearth_control::authz::TeamRole;
use hearth_control::config::GuestRoute;
use hearth_control::console::Console;
use hearth_control::fleet::heartbox::{HeartboxConfig, HeartboxHost};
use hearth_control::fleet::integration::Verification;
use hearth_control::heartbox::publication_io::PublicationHost;
use hearth_control::heartbox::publication_types::Project;
use hearth_control::heartbox::{Heartboxes, Settings};
use hearth_control::hostrpc::{HostRpc, SshHostRpc};
use hearth_control::http::{App, Web};
use hearth_control::models::{ModelConfig, ModelKind, Models};
use hearth_control::placement::Policy;
use hearth_control::principal::Principal;
use hearth_control::registry::{Host, Machine};
use hearth_control::service::{Control, HostEnrollment, NewMachine};
use hearth_control::sshca::SshCa;
use hearth_control::sshexec::{AgentKey, Output, SshTarget, group_script, quote};
use hearth_control::threads::{MachineAccess, NewThread, Threads};
use hearth_control::tools::ToolSetup;
use serde::Deserialize;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::fs::DirBuilder;
use std::os::unix::fs::DirBuilderExt;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;
use tokio::sync::watch;
use tokio::task::JoinHandle;
use uuid::Uuid;

pub type RealApp = App<SshHostRpc, FakeIdp>;
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Configuration {
    pub rpc_key: PathBuf,
    host: HostConfiguration,
    pub heartbox: HeartboxConfig,
    person: Person,
    state_root: PathBuf,
    evidence_root: PathBuf,
    #[serde(default = "timeout")]
    pub timeout_secs: u64,
    #[serde(default = "rpc_timeout")]
    rpc_timeout_secs: u64,
    #[serde(default)]
    placement: Policy,
    pub integration: Option<Integration>,
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct HostConfiguration {
    name: String,
    ssh_user: String,
    ssh_address: String,
    ssh_port: u16,
    ssh_host_key: String,
    region: String,
    arch: String,
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Person {
    login: String,
    uid: u32,
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Integration {
    pub factory_command: String,
    pub guest: HeartboxConfig,
}
fn timeout() -> u64 {
    1200
}
fn rpc_timeout() -> u64 {
    180
}
impl Configuration {
    fn validate(&self, browser: bool) {
        assert!(
            self.rpc_key.is_absolute() && self.rpc_key.is_file(),
            "genuine host RPC key must exist"
        );
        for path in [&self.state_root, &self.evidence_root] {
            assert!(
                path.is_absolute() && path.is_dir(),
                "private state/evidence parent must exist"
            );
        }
        assert!((300..=2400).contains(&self.timeout_secs));
        assert!((30..=300).contains(&self.rpc_timeout_secs));
        assert!((2000..=59999).contains(&self.person.uid));
        assert!(!hearth_control::people::RESERVED.contains(&self.person.login.as_str()));
        assert!(
            self.person.login.len() <= 32
                && self
                    .person
                    .login
                    .bytes()
                    .next()
                    .is_some_and(|b| b.is_ascii_lowercase() || b == b'_')
        );
        assert!(
            self.person
                .login
                .bytes()
                .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'_' || b == b'-')
        );
        self.heartbox.validate().unwrap();
        self.placement.validate().unwrap();
        if browser {
            let browser=self.integration.as_ref().expect("browser gate requires explicit integration factory command and prepared native guest config");
            browser.guest.validate().unwrap();
            assert!(
                browser.guest.mem_mib >= 768,
                "browser native gate requires explicitly provisioned >=768MiB guest"
            );
            assert!(
                !browser.factory_command.trim().is_empty()
                    && !browser.factory_command.contains('\0')
            );
        }
    }
    fn rpc(&self, state: &std::path::Path) -> SshHostRpc {
        SshHostRpc {
            key: self.rpc_key.clone(),
            known_hosts_dir: state.join("known_hosts"),
            timeout: Duration::from_secs(self.rpc_timeout_secs),
        }
    }
    fn enrollment(&self) -> HostEnrollment {
        HostEnrollment {
            name: self.host.name.clone(),
            ssh_user: self.host.ssh_user.clone(),
            ssh_address: self.host.ssh_address.clone(),
            ssh_port: self.host.ssh_port,
            ssh_host_key: self.host.ssh_host_key.clone(),
            region: self.host.region.clone(),
            arch: self.host.arch.clone(),
        }
    }
}
pub struct GuestProcess {
    cancel: watch::Sender<bool>,
    join: JoinHandle<Output>,
}
pub struct Lab {
    pub config: Configuration,
    pub db: TestDb,
    pub state: PathBuf,
    pub evidence: Evidence,
    pub model: Model,
    pub key: AgentKey,
    pub who: Principal,
    pub team: String,
    pub root: String,
    pub repository: String,
    pub base: String,
    pub bundle: Vec<u8>,
    pub host: Option<Host>,
    pub canonical: Option<Machine>,
    application: Option<Arc<RealApp>>,
    pub sessions: Vec<Uuid>,
    processes: Vec<GuestProcess>,
}
impl Lab {
    pub async fn new(browser: bool) -> Self {
        let path = std::env::var("HEARTH_REAL_WORKBENCH_CONFIG")
            .or_else(|_| std::env::var("HEARTH_REAL_HEARTBOX_CONFIG"))
            .expect("set explicit private native workbench config");
        let config: Configuration =
            serde_json::from_slice(&std::fs::read(&path).expect("read private native config"))
                .expect("valid native workbench config");
        config.validate(browser);
        let tag = Uuid::new_v4();
        let state = config.state_root.join(format!("workbench-{tag}"));
        DirBuilder::new().mode(0o700).create(&state).unwrap();
        let mut evidence = Evidence::new(
            &config.evidence_root,
            json!({"config_path":path,"state":state,"kind":if browser{"browser"}else{"standalone-specs"},"host":config.host.name,"login":config.person.login,"uid":config.person.uid,"guest_route":"host-vsock","integration_factory_configured":config.integration.is_some(),"scope":"real native lifecycle/UID/SSH/vsock and private PostgreSQL; local deterministic model only"}),
        );
        let mut db = TestDb::new().await;
        evidence.checkpoint(
            "postgres_preserved",
            json!({"database":db.preserve_for_recovery()}),
        );
        let key = AgentKey::ensure(&state.join("agent_ed25519")).unwrap();
        let model = Model::start().await;
        let who = Principal::User {
            id: Uuid::new_v4(),
            instance_admin: false,
            via: hearth_control::principal::Via::Internal,
        };
        let team = format!("wb-{}", tag.simple());
        let root = format!(
            "{}/.native-workbench/{tag}",
            hearth_control::people::home(&config.person.login)
        );
        let repository = format!("{root}/repository");
        Self {
            config,
            db,
            state,
            evidence,
            model,
            key,
            who,
            team,
            root,
            repository,
            base: String::new(),
            bundle: vec![],
            host: None,
            canonical: None,
            application: None,
            sessions: vec![],
            processes: vec![],
        }
    }
    pub fn app(&self) -> Arc<RealApp> {
        self.application
            .as_ref()
            .expect("native app composed")
            .clone()
    }
    pub fn runtime(&self) -> Arc<Heartboxes> {
        self.app().control.heartboxes().unwrap().clone()
    }
    pub async fn prepare(&mut self, browser: bool) {
        let control = Control::new(self.db.pool.clone(), self.config.rpc(&self.state))
            .with_ssh_ca(SshCa::ensure(&self.state.join("user_ca")).unwrap())
            .with_guest_route(GuestRoute::Host)
            .with_placement(self.config.placement.clone());
        let host = control
            .enroll_host(&Principal::LocalAdmin, &self.config.enrollment())
            .await
            .expect("enroll pinned genuine host");
        let inventory = control
            .check_host(&Principal::LocalAdmin, &host.name)
            .await
            .expect("genuine host image/capacity probe");
        let guest = if browser {
            &self.config.integration.as_ref().unwrap().guest
        } else {
            &self.config.heartbox
        };
        assert!(
            inventory["images"]
                .as_array()
                .unwrap()
                .iter()
                .any(|i| i["name"] == guest.image && i["artifact"].is_null()),
            "prepared public image must exist"
        );
        self.evidence.checkpoint("host_qualified", inventory);
        self.host = Some(host);
        self.db.connect().await.execute("INSERT INTO users(id,oidc_issuer,oidc_subject,email,email_verified,display_name,unix_name,unix_uid) VALUES($1,'native-workbench',$2,'native-workbench@example.invalid',true,'Native Workbench',$3,$4)",&[&self.who.user_id().unwrap(),&Uuid::new_v4().to_string(),&self.config.person.login,&(self.config.person.uid as i32)]).await.unwrap();
        control
            .create_team(&Principal::LocalAdmin, &self.team, "Native workbench gate")
            .await
            .unwrap();
        control
            .add_member(
                &Principal::LocalAdmin,
                &self.team,
                self.who.user_id().unwrap(),
                TeamRole::Owner,
            )
            .await
            .unwrap();
        let machine = control
            .create_machine(
                &self.who,
                &self.team,
                &NewMachine {
                    name: "canonical".into(),
                    image: guest.image.clone(),
                    vcpus: guest.vcpus,
                    mem_mib: guest.mem_mib,
                    disk_gib: guest.disk_gib,
                    region: guest.region.clone(),
                },
            )
            .await
            .expect("create exact fresh canonical guest");
        self.canonical = Some(machine.clone());
        self.evidence.checkpoint(
            "canonical_created",
            json!({"machine":machine,"team":self.team,"person":self.who.user_id()}),
        );
        control
            .start_machine(&self.who, &self.team, &machine.name)
            .await
            .expect("boot genuine canonical guest and reconcile admitted person");
        let setup = format!(
            r#"test "$(id -u)" = {uid}
test "$(id -un)" = {login}
ROOT={root}; test ! -e "$ROOT"; mkdir -m 700 -p "$ROOT/repository" "$ROOT/artifacts"
git -C "$ROOT/repository" init --template= -b main >/dev/null
git -C "$ROOT/repository" config user.name 'Native Workbench'
git -C "$ROOT/repository" config user.email 'native-workbench@example.invalid'
printf 'base\n' >"$ROOT/repository/base.txt"
printf 'seed\n' >"$ROOT/repository/selected.txt"
git -C "$ROOT/repository" add base.txt selected.txt
git -C "$ROOT/repository" commit -m 'native workbench seed' >/dev/null
git -C "$ROOT/repository" bundle create "$ROOT/seed.bundle" HEAD
python3 -I -c 'import base64,json,subprocess,sys; print(json.dumps({{"base":subprocess.check_output(["git","-C",sys.argv[1],"rev-parse","HEAD"]).decode().strip(),"bundle":base64.b64encode(open(sys.argv[2],"rb").read()).decode()}}))' "$ROOT/repository" "$ROOT/seed.bundle""#,
            uid = self.config.person.uid,
            login = quote(&self.config.person.login),
            root = quote(&self.root)
        );
        let (_signal, mut cancel) = watch::channel(false);
        let output = guest_run(
            &control,
            &self.key,
            &self.who,
            &self.team,
            &machine.name,
            &setup,
            90,
            &mut cancel,
        )
        .await;
        complete(&output);
        let seed: Value = serde_json::from_slice(&output.stdout).expect("native seed JSON");
        self.base = seed["base"].as_str().unwrap().into();
        self.bundle = STANDARD.decode(seed["bundle"].as_str().unwrap()).unwrap();
        let project = Project {
            name: "native".into(),
            machine: machine.id,
            repository: self.repository.clone(),
            target_ref: "refs/heads/main".into(),
            artifact_root: format!("{}/artifacts", self.root),
            verification: Verification {
                script: "test \"$(cat base.txt)\" = base\ntest -f selected.txt\ngit diff --check"
                    .into(),
                timeout_secs: 120,
            },
        };
        let cfg = &self.config.heartbox;
        let settings = Settings {
            image: cfg.image.clone(),
            vcpus: cfg.vcpus,
            mem_mib: cfg.mem_mib,
            disk_gib: cfg.disk_gib,
            region: cfg.region.clone(),
            max_sessions: 2,
            max_timeout_secs: 300,
            projects: vec![project],
        };
        let control = control.with_heartboxes(Some(settings)).unwrap();
        let model = ModelConfig {
            name: "chat".into(),
            kind: ModelKind::OpenaiCompatible,
            base_url: self.model.base_url(),
            model: "native-workbench".into(),
            key_file: None,
            input_usd_per_mtok: 0.0,
            output_usd_per_mtok: 0.0,
            cache_read_usd_per_mtok: 0.0,
            cache_write_usd_per_mtok: 0.0,
            context_window_tokens: Some(64000),
            max_output_tokens: 1024,
            timeout_secs: 120,
            prompt_cache: None,
        };
        let threads = Threads::new(
            self.db.pool.clone(),
            Models::from_config(&[model], Some("chat"), None).unwrap(),
            Duration::from_secs(60),
        )
        .with_agent_key(self.key.clone())
        .with_background_compaction(false)
        .with_worktree_root(format!("{}/worktrees", self.root))
        .with_tool_setup(ToolSetup {
            integration_factory: self
                .config
                .integration
                .as_ref()
                .map(|i| i.factory_command.clone()),
            ..ToolSetup::default()
        });
        let app = Arc::new(App {
            control,
            auth: Auth::new(
                self.db.pool.clone(),
                FakeIdp::new(),
                super::common::idp::ISSUER,
                vec![],
                12,
            ),
            web: Web::from_public_url("http://127.0.0.1", Console::Embedded).unwrap(),
            threads,
        });
        let access: Arc<dyn MachineAccess> = app.clone();
        app.threads.attach(Arc::downgrade(&access));
        let native: Arc<dyn HeartboxHost> = app.clone();
        app.control
            .heartboxes()
            .unwrap()
            .attach(Arc::downgrade(&native))
            .unwrap();
        let publisher: Arc<dyn PublicationHost> = app.clone();
        app.control
            .heartboxes()
            .unwrap()
            .publications
            .attach(Arc::downgrade(&publisher))
            .unwrap();
        self.application = Some(app);
        self.evidence.checkpoint("native_composed",json!({"base":self.base,"seed_bundle_sha256":format!("{:x}",Sha256::digest(&self.bundle)),"repository":self.repository,"canonical":machine.id}));
    }
    pub async fn command(&self, script: &str) -> Vec<u8> {
        let app = self.app();
        let (_signal, mut cancel) = watch::channel(false);
        let output = guest_run(
            &app.control,
            &self.key,
            &self.who,
            &self.team,
            &self.canonical.as_ref().unwrap().name,
            script,
            120,
            &mut cancel,
        )
        .await;
        complete(&output);
        output.stdout
    }
    pub async fn start_process(&mut self, script: String) {
        let app = self.app();
        let key = self.key.clone();
        let who = self.who.clone();
        let team = self.team.clone();
        let machine = self.canonical.as_ref().unwrap().name.clone();
        let (cancel, mut flag) = watch::channel(false);
        let join = tokio::spawn(async move {
            guest_run(
                &app.control,
                &key,
                &who,
                &team,
                &machine,
                &script,
                600,
                &mut flag,
            )
            .await
        });
        self.processes.push(GuestProcess { cancel, join });
    }
    pub async fn thread(&self, message: &str) -> Uuid {
        let app = self.app();
        app.threads
            .create(
                &app.control,
                &self.who,
                &self.team,
                &self.canonical.as_ref().unwrap().name,
                NewThread {
                    message: message.into(),
                    title: Some("Native workbench gate".into()),
                    model: Some("chat".into()),
                    token_budget: None,
                    mode: Some("auto".into()),
                    workdir: Some(self.repository.clone()),
                    verify: None,
                    id: None,
                    turn_id: None,
                },
            )
            .await
            .unwrap()
            .id
    }
    pub async fn wait_thread(&self, id: Uuid, state: &str) {
        let app = self.app();
        tokio::time::timeout(Duration::from_secs(120), async {
            loop {
                let thread = app.threads.show(&app.control, &self.who, id).await.unwrap();
                if thread.state == state {
                    return;
                }
                assert_ne!(
                    thread.state, "failed",
                    "native thread failed before {state}"
                );
                tokio::time::sleep(Duration::from_millis(100)).await;
            }
        })
        .await
        .expect("native thread did not reach required state");
    }
    pub async fn close(&mut self) -> bool {
        let mut clean = true;
        if let Some(app) = &self.application {
            app.threads.crash_for_tests().await;
            if let Some(runtime) = app.control.heartboxes()
                && let Err(e) = runtime.shutdown().await
            {
                self.evidence
                    .checkpoint("runtime_shutdown_error", json!({"error":e.to_string()}));
                clean = false;
            }
        }
        for process in self.processes.drain(..) {
            let _ = process.cancel.send(true);
            let mut join = process.join;
            match tokio::time::timeout(Duration::from_secs(30), &mut join).await {
                Ok(Ok(output)) => {
                    clean &= output.cleanup_confirmed && !output.timed_out;
                }
                Ok(Err(_)) => clean = false,
                Err(_) => {
                    join.abort();
                    let _ = join.await;
                    clean = false;
                }
            }
        }
        let control = Control::new(self.db.pool.clone(), self.config.rpc(&self.state));
        for session in &self.sessions {
            if let Some(app) = &self.application
                && app
                    .control
                    .heartboxes()
                    .unwrap()
                    .store
                    .get(&self.who, *session)
                    .await
                    .is_ok_and(|s| s.state == "destroyed")
            {
                continue;
            }
            let name = format!("hb-{}", session.simple());
            match control.stop_machine(&self.who, &self.team, &name).await {
                Ok(machine) => self
                    .evidence
                    .checkpoint(&format!("retained-{session}"), json!({"machine":machine})),
                Err(hearth_control::Error::NotFound(_)) => {}
                Err(e) => {
                    self.evidence.checkpoint(
                        &format!("retained-{session}"),
                        json!({"error":e.to_string()}),
                    );
                    clean = false;
                }
            }
        }
        if let Some(machine) = &self.canonical {
            match control
                .stop_machine(&self.who, &self.team, &machine.name)
                .await
            {
                Ok(stopped) => {
                    clean &= stopped.state == "stopped";
                    self.evidence
                        .checkpoint("canonical_retained", json!({"machine":stopped}));
                }
                Err(e) => {
                    self.evidence
                        .checkpoint("canonical_stop_error", json!({"error":e.to_string()}));
                    clean = false;
                }
            }
        }
        self.model.close().await;
        clean
    }
    pub async fn absent(&self, resource: Uuid) {
        let app = self.app();
        let machine = hearth_control::service::host_machine_name(resource);
        let registry =
            hearth_control::registry::machine_by_id(&*self.db.pool.get().await.unwrap(), resource)
                .await
                .unwrap();
        assert!(registry.is_none(), "native resource registry remains");
        let presence = app
            .control
            .rpc()
            .call(
                self.host.as_ref().unwrap(),
                &json!({"op":"resource_presence","name":machine}),
            )
            .await
            .unwrap();
        assert_eq!(
            presence, false,
            "exact native resources remain after deletion"
        );
    }
}
pub fn complete(output: &Output) {
    assert_eq!(
        output.status,
        Some(0),
        "native guest command: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert!(
        !output.completion_uncertain() && output.dropped == 0,
        "native command evidence incomplete"
    );
}
#[allow(clippy::too_many_arguments)]
pub async fn guest_run(
    control: &Control<SshHostRpc>,
    key: &AgentKey,
    who: &Principal,
    team: &str,
    machine: &str,
    script: &str,
    timeout: u64,
    cancel: &mut watch::Receiver<bool>,
) -> Output {
    let tunnel = control
        .open_tunnel(who, team, machine)
        .await
        .expect("real guest/vsock tunnel");
    let certificate = control
        .issue_agent_certificate(
            who,
            team,
            machine,
            &key.public_key().unwrap(),
            Uuid::nil(),
            "native-workbench",
        )
        .await;
    let certificate = match certificate {
        Ok(c) => c,
        Err(error) => {
            tunnel.close().await;
            panic!("genuine person certificate: {error}");
        }
    };
    let target = SshTarget {
        addr: tunnel.guest_addr,
        user: certificate.login,
        host_key: certificate.host_key.expect("pinned guest host key"),
        certificate: certificate.certificate,
    };
    let script = format!(
        "set -euo pipefail\nPATH=/run/current-system/sw/bin:/usr/local/bin:/usr/bin:/bin; export PATH\n{script}"
    );
    let command = group_script(
        "/",
        &format!("exec bash --noprofile --norc -c {}", quote(&script)),
    );
    let result = key
        .run(
            &target,
            &command,
            None,
            Duration::from_secs(timeout),
            cancel,
        )
        .await;
    tunnel.close().await;
    result.expect("genuine native command transport reply")
}
