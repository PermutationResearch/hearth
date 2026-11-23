//! A team, a machine and a thread service whose "machine" is a local sshd,
//! with a scripted model and an outside `deploy` tool: the world the agent
//! tests share (thread_tools.rs, ahp.rs).

use std::collections::BTreeMap;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Duration;

use axum::http::StatusCode;
use hearth_control::models::{ModelConfig, ModelKind, Models};
use hearth_control::sshexec::AgentKey;
use hearth_control::threads::{SshOverride, Threads};
use hearth_control::tools::{Class, Extra, Replay, Spec, ToolSetup};
use hearth_testmodel::{Reply, ScriptedModel};
use serde_json::{Value, json};

use super::harness::Harness;
use super::sshd::TestSshd;

pub fn model(name: &str, server: &ScriptedModel) -> ModelConfig {
    model_of(name, server, ModelKind::OpenaiCompatible)
}

pub fn model_of(name: &str, server: &ScriptedModel, kind: ModelKind) -> ModelConfig {
    ModelConfig {
        name: name.into(),
        kind,
        base_url: server.base_url(),
        model: format!("{name}-v1"),
        key_file: None,
        input_usd_per_mtok: 3.0,
        output_usd_per_mtok: 15.0,
        cache_read_usd_per_mtok: 0.3,
        cache_write_usd_per_mtok: 3.75,
        context_window_tokens: Some(32_000),
        max_output_tokens: 1024,
        timeout_secs: 10,
        prompt_cache: None,
    }
}

pub struct World {
    pub h: Harness,
    pub sshd: TestSshd,
    pub chat: ScriptedModel,
    pub compressor: ScriptedModel,
    pub key: AgentKey,
    pub deploys: Arc<AtomicUsize>,
    pub lease: Duration,
    pub admin: String,
    pub alice: String,
    pub bob: String,
    pub carol: String,
}

/// One journal event and who wrote it.
#[derive(Debug)]
pub struct Written {
    pub kind: String,
    pub actor_kind: String,
    pub actor_user: Option<String>,
    pub payload: Value,
}

/// An outside tool standing for anything that leaves the machine.
pub fn deploy_tool(count: Arc<AtomicUsize>) -> Extra {
    Extra {
        spec: Spec {
            name: "deploy",
            description: "Deploy the project to an environment.",
            parameters: json!({
                "type": "object",
                "properties": {"env": {"type": "string"}},
                "required": ["env"]
            }),
            class: Class::Outside,
            changes: true,
            machine: false,
            replay: Replay::Never,
        },
        run: Arc::new(move |args: &Value| {
            count.fetch_add(1, Ordering::SeqCst);
            Ok(format!("deployed {}", args["env"].as_str().unwrap_or("?")))
        }),
    }
}

pub fn service(
    pool: deadpool_postgres::Pool,
    configs: &[ModelConfig],
    lease: Duration,
    key: &AgentKey,
    sshd: &TestSshd,
    deploys: &Arc<AtomicUsize>,
) -> Threads {
    Threads::new(
        pool,
        Models::from_config(configs, Some("chat"), Some("small")).unwrap(),
        lease,
    )
    .with_agent_key(key.clone())
    .with_ssh_override(SshOverride {
        addr: sshd.addr,
        user: sshd.user.clone(),
        host_key: sshd.host_key.clone(),
    })
    .with_extra_tool(deploy_tool(deploys.clone()))
    .with_worktree_root(sshd.dir.0.join("worktrees").display().to_string())
}

/// Team acme: alice (member) owns machine `dev`; bob is a member with a
/// viewer grant; carol is a team admin.
pub async fn world(chat: Vec<Reply>, lease: Duration) -> World {
    world_of(chat, lease, ModelKind::OpenaiCompatible).await
}

/// [`world`] with the thread model speaking `kind`'s wire format.
pub async fn world_of(chat: Vec<Reply>, lease: Duration, kind: ModelKind) -> World {
    world_with(chat, vec![], lease, kind).await
}

/// [`world_of`] whose second configured model (`small`, also the
/// compressor) answers with `small`.
pub async fn world_with(
    chat: Vec<Reply>,
    small: Vec<Reply>,
    lease: Duration,
    kind: ModelKind,
) -> World {
    build(chat, small, lease, kind, false, None, Tuning::default()).await
}

/// [`world`] whose turns each start with a checkpoint of `dev`'s disk, the
/// newest `keep` of which are kept.
pub async fn world_checkpointed(chat: Vec<Reply>, lease: Duration, keep: usize) -> World {
    build(
        chat,
        vec![],
        lease,
        ModelKind::OpenaiCompatible,
        false,
        None,
        Tuning {
            checkpoints: Some(keep),
            ..Tuning::default()
        },
    )
    .await
}

/// [`world`] whose `bash` calls that change the machine run detached
/// (`[tools] detached_bash`).
pub async fn world_detached(chat: Vec<Reply>, lease: Duration) -> World {
    build(
        chat,
        vec![],
        lease,
        ModelKind::OpenaiCompatible,
        false,
        None,
        Tuning {
            detached: true,
            ..Tuning::default()
        },
    )
    .await
}

/// [`world`] whose threads are offered `html_render`, drawn by `renderer`.
pub async fn world_rendered(
    chat: Vec<Reply>,
    lease: Duration,
    renderer: hearth_control::renders::Renderer,
) -> World {
    build(
        chat,
        vec![],
        lease,
        ModelKind::OpenaiCompatible,
        false,
        None,
        Tuning {
            renderer: Some(renderer),
            ..Tuning::default()
        },
    )
    .await
}

/// Where [`world_previewed`] serves previews: `<token>.preview.localhost`.
pub const PREVIEW_DOMAIN: &str = "preview.localhost";

/// [`world`] whose threads are offered `expose_port`, with previews served
/// at `<token>.`[`PREVIEW_DOMAIN`].
pub async fn world_previewed(chat: Vec<Reply>, lease: Duration) -> World {
    build(
        chat,
        vec![],
        lease,
        ModelKind::OpenaiCompatible,
        false,
        None,
        Tuning {
            previews: Some(
                hearth_control::previews::Site::new(PREVIEW_DOMAIN, super::harness::ORIGIN)
                    .unwrap(),
            ),
            ..Tuning::default()
        },
    )
    .await
}

/// Where [`world_hosted`] publishes apps: `<name>.apps.localhost`.
pub const HOSTING_DOMAIN: &str = "apps.localhost";

/// [`world`] whose threads are offered `publish_port`.
pub async fn world_hosted(chat: Vec<Reply>, lease: Duration) -> World {
    build(
        chat,
        vec![],
        lease,
        ModelKind::OpenaiCompatible,
        false,
        None,
        Tuning {
            hosting: Some(
                hearth_control::hosting::HostingSite::new(HOSTING_DOMAIN, super::harness::ORIGIN)
                    .unwrap(),
            ),
            ..Tuning::default()
        },
    )
    .await
}

/// [`world_hosted`] whose apps may open `per_minute` new connections a minute.
pub async fn world_hosted_budgeted(
    chat: Vec<Reply>,
    lease: Duration,
    per_minute: std::num::NonZeroU32,
) -> World {
    build(
        chat,
        vec![],
        lease,
        ModelKind::OpenaiCompatible,
        false,
        None,
        Tuning {
            hosting: Some(
                hearth_control::hosting::HostingSite::new(HOSTING_DOMAIN, super::harness::ORIGIN)
                    .unwrap()
                    .with_new_connections_per_minute(per_minute),
            ),
            ..Tuning::default()
        },
    )
    .await
}

/// [`world`] that takes pull request comments for repository 5, as `hearth-bot`.
pub async fn world_commented(chat: Vec<Reply>, lease: Duration, secret: &[u8]) -> World {
    build(
        chat,
        vec![],
        lease,
        ModelKind::OpenaiCompatible,
        false,
        None,
        Tuning {
            comment_trigger: Some((
                hearth_control::config::GithubCommentTrigger {
                    team: "acme".into(),
                    repository_id: 5,
                    bot_login: "hearth-bot".into(),
                    secret_file: "/unused".into(),
                },
                secret.to_vec(),
            )),
            ..Tuning::default()
        },
    )
    .await
}

/// [`world`] whose operator configured an integration factory
/// (`[tools] integration_factory`), so threads are offered `integration_run`.
pub async fn world_integrated(chat: Vec<Reply>, lease: Duration) -> World {
    build(
        chat,
        vec![],
        lease,
        ModelKind::OpenaiCompatible,
        false,
        None,
        Tuning {
            integration_factory: Some("node /operator/factory.mjs".into()),
            ..Tuning::default()
        },
    )
    .await
}

/// [`world`] whose operator configured a desktop driver
/// (`[tools] desktop_driver`): the owner's threads are offered the desktop
/// tools, which run `driver` on the machine.
pub async fn world_desktop(chat: Vec<Reply>, lease: Duration, driver: &str) -> World {
    build(
        chat,
        vec![],
        lease,
        ModelKind::OpenaiCompatible,
        false,
        None,
        Tuning {
            desktop_driver: Some(driver.to_owned()),
            ..Tuning::default()
        },
    )
    .await
}

/// [`world`] whose code tools are configured with the scripted servers:
/// `fixtures/fake_lsp.py` for `.txt` files and `fixtures/fake_dap.py` as the
/// debug adapter. Both live outside the working directory, under
/// [`FIXTURES`] in the sshd's directory.
pub async fn world_tooled(chat: Vec<Reply>, lease: Duration) -> World {
    build(
        chat,
        vec![],
        lease,
        ModelKind::OpenaiCompatible,
        true,
        None,
        Tuning::default(),
    )
    .await
}

/// [`world`] whose `chat` model is configured with a `window`-token
/// context window.
pub async fn world_windowed(chat: Vec<Reply>, lease: Duration, window: u64) -> World {
    build(
        chat,
        vec![],
        lease,
        ModelKind::OpenaiCompatible,
        false,
        None,
        Tuning {
            window: Some(window),
            ..Tuning::default()
        },
    )
    .await
}

/// A real OpenAI-compatible server for [`world_real`]: its base URL (with
/// `/v1`) and the provider model names behind `chat` and `small`.
pub struct RealModels<'a> {
    pub base_url: &'a str,
    pub chat: &'a str,
    pub small: &'a str,
}

/// [`world_tooled`] whose `chat` and `small` models are a real server, for
/// opt-in probes; the scripted servers stay unused.
pub async fn world_real(real: RealModels<'_>, lease: Duration) -> World {
    build(
        vec![],
        vec![],
        lease,
        ModelKind::OpenaiCompatible,
        true,
        Some(real),
        Tuning::default(),
    )
    .await
}

fn real_model(name: &str, base_url: &str, model: &str) -> ModelConfig {
    ModelConfig {
        name: name.into(),
        kind: ModelKind::OpenaiCompatible,
        base_url: base_url.into(),
        model: model.into(),
        key_file: None,
        input_usd_per_mtok: 0.0,
        output_usd_per_mtok: 0.0,
        cache_read_usd_per_mtok: 0.0,
        cache_write_usd_per_mtok: 0.0,
        context_window_tokens: Some(32_000),
        max_output_tokens: 1024,
        timeout_secs: 600,
        prompt_cache: None,
    }
}

/// Smaller settings some worlds change: the `chat` model's context window,
/// how many turn checkpoints each machine keeps, detached bash, the page
/// renderer, previews, the integration factory and the desktop driver.
#[derive(Default)]
struct Tuning {
    window: Option<u64>,
    checkpoints: Option<usize>,
    detached: bool,
    renderer: Option<hearth_control::renders::Renderer>,
    previews: Option<hearth_control::previews::Site>,
    hosting: Option<hearth_control::hosting::HostingSite>,
    comment_trigger: Option<(hearth_control::config::GithubCommentTrigger, Vec<u8>)>,
    integration_factory: Option<String>,
    desktop_driver: Option<String>,
    research: Option<hearth_control::research::Research>,
    comparison: bool,
    owned_snp: Option<hearth_control::owned_snp::Routes>,
    sentinel: Option<hearth_control::sentinel::Sentinel>,
    chatgpt_plan: Option<hearth_control::chatgpt_plan::Plans>,
    extra_models: Vec<ModelConfig>,
    live_key: Option<std::path::PathBuf>,
}

pub async fn world_chatgpt_plan(plans: hearth_control::chatgpt_plan::Plans) -> World {
    build(
        vec![],
        vec![],
        Duration::from_secs(30),
        ModelKind::OpenaiCompatible,
        false,
        None,
        Tuning {
            comparison: true,
            chatgpt_plan: Some(plans),
            ..Tuning::default()
        },
    )
    .await
}

pub async fn world_live_plan(
    plans: hearth_control::chatgpt_plan::Plans,
    sentinel: hearth_control::sentinel::Sentinel,
    models: Vec<ModelConfig>,
) -> World {
    build(
        vec![
            Reply::tool(
                "plan-call",
                "compare_model_perspectives",
                json!({
                    "question":"Give a benefit and limitation of locally stored research notes",
                    "context":"Synthetic note: the research is stored locally.",
                    "providers":["plan-a","plan-b"], "inspect":true,
                    "reputationSubject":"tool:research:synthetic-test:v1"
                }),
            )
            .with_usage(hearth_testmodel::Usage {
                input_tokens: 10,
                output_tokens: 5,
                ..Default::default()
            }),
            Reply::text("Comparison complete.").with_usage(hearth_testmodel::Usage {
                input_tokens: 10,
                output_tokens: 5,
                ..Default::default()
            }),
        ],
        vec![],
        Duration::from_secs(180),
        ModelKind::OpenaiCompatible,
        false,
        None,
        Tuning {
            comparison: true,
            sentinel: Some(sentinel),
            chatgpt_plan: Some(plans),
            extra_models: models,
            ..Tuning::default()
        },
    )
    .await
}

/// [`world`] whose threads are offered the research tools, run against
/// `research` (`[research]`).
pub async fn world_researched(
    chat: Vec<Reply>,
    lease: Duration,
    research: hearth_control::research::Research,
) -> World {
    build(
        chat,
        vec![],
        lease,
        ModelKind::OpenaiCompatible,
        false,
        None,
        Tuning {
            research: Some(research),
            ..Tuning::default()
        },
    )
    .await
}

pub async fn world_owned_snp(
    chat: Vec<Reply>,
    small: Vec<Reply>,
    routes: hearth_control::owned_snp::Routes,
) -> World {
    build(
        chat,
        small,
        Duration::from_secs(30),
        ModelKind::OpenaiCompatible,
        false,
        None,
        Tuning {
            comparison: true,
            owned_snp: Some(routes),
            ..Tuning::default()
        },
    )
    .await
}

pub async fn world_researched_with_models(
    chat: Vec<Reply>,
    small: Vec<Reply>,
    lease: Duration,
    research: hearth_control::research::Research,
    sentinel: Option<hearth_control::sentinel::Sentinel>,
) -> World {
    build(
        chat,
        small,
        lease,
        ModelKind::OpenaiCompatible,
        false,
        None,
        Tuning {
            research: Some(research),
            comparison: true,
            sentinel,
            ..Tuning::default()
        },
    )
    .await
}

pub async fn world_researched_with_external_models(
    chat: Vec<Reply>,
    lease: Duration,
    research: hearth_control::research::Research,
    extra_models: Vec<ModelConfig>,
    sentinel: Option<hearth_control::sentinel::Sentinel>,
) -> World {
    build(
        chat,
        vec![],
        lease,
        ModelKind::OpenaiCompatible,
        false,
        None,
        Tuning {
            research: Some(research),
            comparison: true,
            sentinel,
            extra_models,
            ..Tuning::default()
        },
    )
    .await
}

pub async fn world_live_comparison(
    base_url: &str,
    key: std::path::PathBuf,
    sentinel: hearth_control::sentinel::Sentinel,
) -> World {
    let real = RealModels {
        base_url,
        chat: "codex_a",
        small: "codex_b",
    };
    build(
        vec![],
        vec![],
        Duration::from_secs(180),
        ModelKind::OpenaiCompatible,
        false,
        Some(real),
        Tuning {
            comparison: true,
            sentinel: Some(sentinel),
            live_key: Some(key),
            ..Tuning::default()
        },
    )
    .await
}

/// Where [`world_tooled`] puts the scripted servers, under the sshd's
/// directory.
pub const FIXTURES: &str = "fixtures";

async fn build(
    chat: Vec<Reply>,
    small: Vec<Reply>,
    lease: Duration,
    kind: ModelKind,
    tooled: bool,
    real: Option<RealModels<'_>>,
    tuning: Tuning,
) -> World {
    let Tuning {
        window,
        checkpoints,
        detached,
        renderer,
        previews,
        hosting,
        comment_trigger,
        integration_factory,
        desktop_driver,
        research,
        comparison,
        owned_snp,
        sentinel,
        chatgpt_plan,
        extra_models,
        live_key,
    } = tuning;
    let chat = ScriptedModel::start(chat).await.unwrap();
    let compressor = ScriptedModel::start(small).await.unwrap();
    let configs = match &real {
        Some(r) => vec![
            real_model("chat", r.base_url, r.chat),
            real_model("small", r.base_url, r.small),
        ],
        None => vec![model_of("chat", &chat, kind), model("small", &compressor)],
    };
    let mut configs = configs;
    configs.extend(extra_models);
    if let Some(key) = live_key {
        for model in &mut configs {
            model.key_file = Some(key.clone());
            model.input_usd_per_mtok = 1.0;
            model.output_usd_per_mtok = 1.0;
            model.cache_read_usd_per_mtok = 1.0;
            model.cache_write_usd_per_mtok = 1.0;
            model.context_window_tokens = Some(1_000_000);
            model.timeout_secs = 150;
        }
    }
    if let Some(window) = window {
        configs[0].context_window_tokens = Some(window);
    }
    let deploys = Arc::new(AtomicUsize::new(0));
    let mut parts = None;
    let h = {
        let deploys = deploys.clone();
        let parts = &mut parts;
        Harness::with_threads_and_keys(move |pool, keys| {
            let sshd = TestSshd::start(&keys.join("user_ca.pub"));
            let key = AgentKey::ensure(&sshd.dir.0.join("agent_ed25519")).unwrap();
            let mut threads = service(pool, &configs, lease, &key, &sshd, &deploys);
            let mut setup = None;
            if tooled {
                let fixtures = sshd.dir.0.join(FIXTURES);
                std::fs::create_dir_all(&fixtures).unwrap();
                std::fs::write(
                    fixtures.join("fake_lsp.py"),
                    include_str!("../fixtures/fake_lsp.py"),
                )
                .unwrap();
                std::fs::write(
                    fixtures.join("fake_dap.py"),
                    include_str!("../fixtures/fake_dap.py"),
                )
                .unwrap();
                setup = Some(ToolSetup {
                    lsp: BTreeMap::from([(
                        "txt".to_owned(),
                        format!("python3 {}/fake_lsp.py", fixtures.display()),
                    )]),
                    debug_adapter: Some(format!("python3 {}/fake_dap.py", fixtures.display())),
                    ..ToolSetup::default()
                });
            }
            if detached {
                setup.get_or_insert_with(ToolSetup::default).detached_bash = true;
            }
            if let Some(factory) = integration_factory {
                setup
                    .get_or_insert_with(ToolSetup::default)
                    .integration_factory = Some(factory);
            }
            if let Some(driver) = desktop_driver {
                setup.get_or_insert_with(ToolSetup::default).desktop_driver = Some(driver);
            }
            if let Some(setup) = setup {
                threads = threads.with_tool_setup(setup);
            }
            if let Some(keep) = checkpoints {
                threads = threads.with_checkpoints(keep).unwrap();
            }
            if let Some(renderer) = renderer {
                threads = threads.with_renderer(renderer);
            }
            if let Some(site) = previews {
                threads = threads.with_previews(site);
            }
            if let Some(site) = hosting {
                threads = threads.with_hosting(site);
            }
            if let Some((settings, secret)) = comment_trigger {
                threads = threads.with_comment_trigger(settings, secret);
            }
            if let Some(research) = research {
                threads = threads.with_research(research);
            }
            if comparison {
                threads = threads.with_comparison(sentinel);
            }
            if let Some(routes) = owned_snp {
                threads = threads.with_owned_snp(routes).unwrap();
            }
            if let Some(plans) = chatgpt_plan {
                threads = threads.with_chatgpt_plan(plans);
            }
            *parts = Some((sshd, key));
            threads
        })
        .await
    };
    let (sshd, key) = parts.unwrap();
    let admin = h.login("root-admin").await;
    let alice = h.login("alice").await;
    let bob = h.login("bob").await;
    let carol = h.login("carol").await;
    let w = World {
        h,
        sshd,
        chat,
        compressor,
        key,
        deploys,
        lease,
        admin,
        alice,
        bob,
        carol,
    };
    let admin = w.admin.clone();
    let (status, body) = w
        .call(
            &admin,
            "POST",
            "/api/v1/teams",
            Some(json!({"slug": "acme", "name": "Acme"})),
        )
        .await;
    assert_eq!(status, StatusCode::CREATED, "{body}");
    for (email, role) in [
        ("alice@example.test", "member"),
        ("bob@example.test", "member"),
        ("carol@example.test", "admin"),
    ] {
        let (status, body) = w
            .call(
                &admin,
                "POST",
                "/api/v1/teams/acme/members",
                Some(json!({"email": email, "role": role})),
            )
            .await;
        assert!(status.is_success(), "{email}: {status} {body}");
    }
    let (status, m) = w
        .call(
            &w.alice,
            "POST",
            "/api/v1/teams/acme/machines",
            Some(json!({"name": "dev", "image": "ubuntu"})),
        )
        .await;
    assert_eq!(status, StatusCode::CREATED, "{m}");
    w.grant("bob", "viewer").await;
    let client = w.h.db.connect().await;
    let principal: String = client
        .query_one(
            "SELECT host_machine_name FROM machines WHERE name = 'dev'",
            &[],
        )
        .await
        .unwrap()
        .get(0);
    w.sshd.allow(&principal);
    // Machines made later (a trial copy) are reached through the same server.
    w.h.app.control.rpc().on_made(w.sshd.allower());
    w
}

impl World {
    pub async fn call(
        &self,
        token: &str,
        method: &str,
        uri: &str,
        body: Option<Value>,
    ) -> (StatusCode, Value) {
        let (status, value, _) = self.h.call(method, uri, Some(token), body).await;
        (status, value)
    }

    pub async fn grant(&self, who: &str, role: &str) {
        let (status, body) = self
            .call(
                &self.alice,
                "PUT",
                &format!("/api/v1/teams/acme/machines/dev/grants/{who}@example.test"),
                Some(json!({"role": role})),
            )
            .await;
        assert!(status.is_success(), "grant {who} {role}: {status} {body}");
    }

    /// Start a thread as `token` in the test workdir; extra fields merge in.
    pub async fn start_as(&self, token: &str, message: &str, extra: Value) -> String {
        // These tests drive tools without approving each one, so they start
        // in auto unless `extra` says otherwise. A person's thread starts in
        // ask (`a_thread_started_without_a_mode_asks_before_a_change`).
        let mut body = json!({
            "message": message,
            "workdir": self.sshd.work().display().to_string(),
            "mode": "auto",
        });
        body.as_object_mut()
            .unwrap()
            .extend(extra.as_object().unwrap().clone());
        let (status, thread) = self
            .call(
                token,
                "POST",
                "/api/v1/teams/acme/machines/dev/threads",
                Some(body),
            )
            .await;
        assert_eq!(status, StatusCode::CREATED, "{thread}");
        thread["id"].as_str().unwrap().to_owned()
    }

    pub async fn start(&self, message: &str, extra: Value) -> String {
        self.start_as(&self.alice.clone(), message, extra).await
    }

    pub async fn settled(&self, id: &str) -> Value {
        self.h.app.threads.idle_for_tests().await;
        self.thread(id).await
    }

    pub async fn thread(&self, id: &str) -> Value {
        self.call(&self.alice, "GET", &format!("/api/v1/threads/{id}"), None)
            .await
            .1
    }

    pub async fn events(&self, id: &str) -> Vec<(String, Value)> {
        let client = self.h.db.connect().await;
        client
            .query(
                "SELECT kind, payload FROM thread_events WHERE thread_id = $1::text::uuid ORDER BY seq",
                &[&id],
            )
            .await
            .unwrap()
            .iter()
            .map(|r| (r.get(0), r.get(1)))
            .collect()
    }

    /// The thread's journal with who wrote each event.
    pub async fn written(&self, id: &str) -> Vec<Written> {
        let client = self.h.db.connect().await;
        client
            .query(
                "SELECT kind, actor_kind, actor_user::text, payload FROM thread_events
                  WHERE thread_id = $1::text::uuid ORDER BY seq",
                &[&id],
            )
            .await
            .unwrap()
            .iter()
            .map(|r| Written {
                kind: r.get(0),
                actor_kind: r.get(1),
                actor_user: r.get(2),
                payload: r.get(3),
            })
            .collect()
    }

    pub async fn kinds(&self, id: &str) -> Vec<String> {
        self.events(id).await.into_iter().map(|(k, _)| k).collect()
    }

    /// With `HEARTH_APPROVAL_JOURNALS` set to a directory, write the thread's
    /// journal there as `<name>.json`, for the approval trace check
    /// (`scripts/approval-conform.sh`, `docs/formal/traces/harness/`). Rows keep
    /// their seq, kind and writer; payloads keep only the fields the check reads,
    /// never outputs or texts. Without the variable it does nothing.
    pub async fn export_journal(&self, id: &str, name: &str) {
        const KEPT: [&str; 19] = [
            "call_id",
            "tool",
            "arguments",
            "class",
            "mode",
            "rule",
            "repeats_uncertain",
            "replay",
            "admitted_by",
            "attempt",
            "state",
            "denied",
            "reconciliation_required",
            "session",
            "found",
            "error",
            "reason",
            "requires_workspace_migration",
            "requires_verify_review",
        ];
        let Some(dir) = std::env::var_os("HEARTH_APPROVAL_JOURNALS") else {
            return;
        };
        let client = self.h.db.connect().await;
        let rows: Vec<Value> = client
            .query(
                "SELECT seq, kind, actor_kind, payload FROM thread_events
                  WHERE thread_id = $1::text::uuid ORDER BY seq",
                &[&id],
            )
            .await
            .unwrap()
            .iter()
            .map(|r| {
                let kind: String = r.get(1);
                let payload: Value = r.get(3);
                let kept = if kind == "assistant.message" {
                    let calls: Vec<Value> = payload["tool_calls"]
                        .as_array()
                        .into_iter()
                        .flatten()
                        .map(|c| json!({"id": c["id"], "name": c["name"], "arguments": c["arguments"]}))
                        .collect();
                    json!({"tool_calls": calls})
                } else {
                    let fields: serde_json::Map<String, Value> = KEPT
                        .iter()
                        .filter(|key| !payload[**key].is_null())
                        .map(|key| ((*key).to_owned(), payload[*key].clone()))
                        .collect();
                    Value::Object(fields)
                };
                json!({"seq": r.get::<_, i64>(0), "kind": kind, "actor_kind": r.get::<_, String>(2), "payload": kept})
            })
            .collect();
        let path = std::path::Path::new(&dir).join(format!("{name}.json"));
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(&path, serde_json::to_string_pretty(&rows).unwrap() + "\n").unwrap();
    }

    pub async fn calls(&self, id: &str) -> Vec<Value> {
        self.call(
            &self.alice,
            "GET",
            &format!("/api/v1/threads/{id}/tool-calls"),
            None,
        )
        .await
        .1
        .as_array()
        .unwrap()
        .clone()
    }

    pub async fn call_state(&self, id: &str, call: &str) -> String {
        self.calls(id)
            .await
            .iter()
            .find(|c| c["call_id"] == call)
            .unwrap_or_else(|| panic!("no call {call}"))["state"]
            .as_str()
            .unwrap()
            .to_owned()
    }

    pub async fn decide(&self, token: &str, id: &str, call: &str, verb: &str) -> StatusCode {
        self.call(
            token,
            "POST",
            &format!("/api/v1/threads/{id}/tool-calls/{call}/{verb}"),
            None,
        )
        .await
        .0
    }

    /// Add an approval rule to `team` as `token`; a `bash` rule's `command`
    /// is its words, space-separated. Returns the rule's id.
    pub async fn add_rule(
        &self,
        token: &str,
        team: &str,
        decision: &str,
        tool: &str,
        command: Option<&str>,
        reason: &str,
    ) -> i64 {
        let mut body = json!({"decision": decision, "tool": tool, "reason": reason});
        if let Some(command) = command {
            body["command"] = json!(command.split(' ').collect::<Vec<_>>());
        }
        let (status, listing) = self
            .call(
                token,
                "POST",
                &format!("/api/v1/teams/{team}/approval-rules"),
                Some(body),
            )
            .await;
        assert_eq!(status, StatusCode::CREATED, "{listing}");
        listing["rules"].as_array().unwrap().last().unwrap()["id"]
            .as_i64()
            .unwrap()
    }

    pub async fn results(&self, id: &str) -> Vec<Value> {
        self.events(id)
            .await
            .into_iter()
            .filter(|(k, _)| k == "tool.result")
            .map(|(_, p)| p)
            .collect()
    }

    pub async fn papercuts(&self, all: bool) -> Vec<Value> {
        let (status, body) = self
            .call(
                &self.alice,
                "GET",
                &format!("/api/v1/teams/acme/papercuts?all={all}"),
                None,
            )
            .await;
        assert_eq!(status, StatusCode::OK, "{body}");
        body.as_array().unwrap().clone()
    }

    pub async fn papercut(&self, kind: &str) -> Option<Value> {
        self.papercuts(true)
            .await
            .into_iter()
            .find(|p| p["kind"] == kind)
    }

    pub async fn wait_for(&self, id: &str, kind: &str) {
        for _ in 0..500 {
            if self.kinds(id).await.iter().any(|k| k == kind) {
                return;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        panic!("no {kind} in {:?}", self.kinds(id).await);
    }
}
