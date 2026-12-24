use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::sync::Arc;

use axum::serve::ListenerExt;
use hearth_control::auth::Auth;
use hearth_control::console::Console;
use hearth_control::http::{self, App, Web};
use hearth_control::oidc::Oidc;
use hearth_control::otel;
use tracing::Instrument;

use hearth_control::config::Config;
use hearth_control::hostrpc::{SshHostRpc, authorized_keys_line};
use hearth_control::principal::Principal;
use hearth_control::service::{Control, HostEnrollment};
use hearth_control::sshca::SshCa;
use hearth_control::{Error, Result, db, registry};

const HELP: &str = "\
hearth-control: the Hearth control plane (local admin commands)

These commands act as the local admin: whoever can run them as root on the
control plane host. Everything they do is written to the audit log.

USAGE
  hearth-control [--config <file>] <command>

COMMANDS
  migrate                     create or upgrade the database schema
  serve                       run the HTTP API (needs public_url and [oidc] in the config)
  key                         print the control plane's SSH public key (created on first use)
  audit verify [--anchor SEQ:HEX]
                              recompute the audit and journal hash chains; with an anchor
                              from a backup manifest, also prove nothing before it changed
  audit head                  print the audit chain head (SEQ:HEX) to keep outside the database
  audit checkpoint            record every thread's journal head in the audit chain
  host enroll <name> --ssh <user@address[:port]> --host-key-file <file>
              [--region local] [--arch aarch64|x86_64]
                              register a host and print the authorized_keys line to
                              install for its root user
  host list
  host check <name>           call the host over SSH, list its images, record its capacity
  host capacity [<name> [--vcpus N] [--mem-mib N] [--disk-gib N]]
                              show every host's capacity and allocation, or set one by hand
  host cordon <name>          place no new machines there (its machines keep running)
  host uncordon <name>
  team quota <slug> [--machines N|none] [--vcpus N|none] [--mem-mib N|none] [--disk-gib N|none]
                              show a team's quota and usage, or change the given limits
  team bill <slug> [--month YYYY-MM]
                              a team's usage and charges for a month (a statement, not an invoice)
  thread triage-week <team> --week YYYY-MM-DD
                              weekly deterministic post-turn signal counts (UTC)
  thread memory check <id>    compare a thread's memory with what its journal implies, and
                              each summary with its recorded digest (reads only)
  thread memory restore <id>  put back memory messages the journal implies and the log lost
  redaction                   list redaction rules, profiles and runs
  redaction publish <id>      publish a draft redaction profile (queues its run)
  redaction retire <id>       retire a published redaction profile
  eval digest                 print the code's configuration digest (prompts and built-in
                              tools), as docs/verification/evals/CONFIGURATION records it
  eval candidate              print the code's configuration as an eval candidate (prompts
                              and every built-in tool as a tool set), for `hearth eval run
                              --candidate` against a control plane on the code before a change

OPTIONS
  --config <file>             default /etc/hearth/control.toml (or $HEARTH_CONTROL_CONFIG)

TRACES
  `serve` exports OpenTelemetry traces over OTLP/HTTP when OTEL_EXPORTER_OTLP_ENDPOINT
  (or OTEL_EXPORTER_OTLP_TRACES_ENDPOINT, or OTEL_TRACES_EXPORTER=otlp) is set. The other
  standard OTEL_* variables apply; see docs/operations/tracing.md.

ENROLLING A HOST
  1. On the host, read its key:   cat /etc/ssh/ssh_host_ed25519_key.pub
  2. Here: hearth-control host enroll h1 --ssh root@10.0.0.5 --host-key-file h1.pub
  3. Append the printed line to the host's /root/.ssh/authorized_keys. The key
     can only run `hearth-host rpc`.
  4. hearth-control host check h1
";

#[tokio::main]
async fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    match run(args).await {
        Ok(()) => ExitCode::SUCCESS,
        Err(err) => {
            eprintln!("hearth-control: {err}");
            ExitCode::FAILURE
        }
    }
}

fn flag(args: &mut Vec<String>, name: &str) -> Result<Option<String>> {
    let Some(i) = args.iter().position(|a| a == name) else {
        return Ok(None);
    };
    if i + 1 >= args.len() {
        return Err(Error::Invalid(format!("{name} needs a value")));
    }
    let value = args.remove(i + 1);
    args.remove(i);
    Ok(Some(value))
}

fn no_more(args: &[String]) -> Result<()> {
    match args.first() {
        None => Ok(()),
        Some(extra) => Err(Error::Invalid(format!(
            "unexpected argument {extra:?} (see --help)"
        ))),
    }
}

async fn run(mut args: Vec<String>) -> Result<()> {
    if args.is_empty() || args.iter().any(|a| a == "--help" || a == "-h") {
        print!("{HELP}");
        return Ok(());
    }
    // Needs no config or database: what the code's prompts and tools digest
    // to (docs/verification/evals/CONFIGURATION, eval harness phase 3).
    if args == ["eval", "digest"] {
        println!("{}", hearth_control::threads::code_configuration_digest());
        return Ok(());
    }
    if args == ["eval", "candidate"] {
        let candidate = hearth_control::threads::code_candidate();
        println!("{}", serde_json::to_string_pretty(&candidate)?);
        return Ok(());
    }
    let config_path = flag(&mut args, "--config")?
        .or_else(|| std::env::var("HEARTH_CONTROL_CONFIG").ok())
        .unwrap_or_else(|| "/etc/hearth/control.toml".into());
    let config = Config::load(Path::new(&config_path))?;
    let command: Vec<String> = args.drain(..args.len().min(2)).collect();
    let words: Vec<&str> = command.iter().map(String::as_str).collect();

    match words.as_slice() {
        ["migrate"] => {
            no_more(&args)?;
            let url = config
                .owner_database_url
                .as_deref()
                .unwrap_or(&config.database_url);
            let (mut client, connection) =
                tokio_postgres::connect(url, tokio_postgres::NoTls).await?;
            tokio::spawn(connection);
            let ran = db::migrate(&mut client).await?;
            if ran.is_empty() {
                println!("schema is up to date");
            } else {
                println!("applied migrations {ran:?}");
            }
        }
        ["serve"] => {
            no_more(&args)?;
            // Before the pools: they read queries only when traces are on.
            let telemetry = hearth_control::otel::init()?;
            let served = serve(&config).await;
            if let Some(telemetry) = telemetry {
                telemetry.shutdown().await;
            }
            served?;
        }
        ["key"] => {
            no_more(&args)?;
            println!("{}", control_public_key(&config)?);
        }
        ["host", rest @ ..] => host_command(&config, rest, args).await?,
        ["team", rest @ ..] => team_command(&config, rest, args).await?,
        ["audit", rest @ ..] => audit_command(&config, rest, args).await?,
        ["thread", rest @ ..] => thread_command(&config, rest, args).await?,
        ["redaction", rest @ ..] => redaction_command(&config, rest, args).await?,
        _ => {
            return Err(Error::Invalid(format!(
                "unknown command {:?} (see --help)",
                command.join(" ")
            )));
        }
    }
    Ok(())
}

/// `audit verify [--anchor SEQ:HEX]`, `audit head`, `audit checkpoint`: the
/// tamper evidence of migration 27 (see `hearth_control::integrity`).
async fn audit_command(config: &Config, words: &[&str], mut args: Vec<String>) -> Result<()> {
    let pool = db::pool_as(&config.database_url, 1, config.database_role.as_deref())?;
    let client = pool.get().await?;
    match words {
        ["verify"] => {
            let anchor = flag(&mut args, "--anchor")?
                .map(|a| a.parse::<hearth_control::integrity::Anchor>())
                .transpose()?;
            no_more(&args)?;
            let report = hearth_control::integrity::verify(&*client, anchor).await?;
            println!(
                "audit rows {}, head {}; threads {}, events {}; checkpoints {}; boards {}, posts {}",
                report.audit_rows,
                report
                    .audit_head
                    .map(|(seq, hash)| format!("{seq}:{}", hearth_control::integrity::hex(&hash)))
                    .unwrap_or_else(|| "empty".into()),
                report.threads,
                report.thread_events,
                report.checkpoints,
                report.boards,
                report.board_posts,
            );
            for problem in &report.problems {
                eprintln!("BROKEN: {problem}");
            }
            if !report.ok() {
                return Err(Error::Invalid(format!(
                    "{} integrity problems",
                    report.problems.len()
                )));
            }
            println!("both chains verified");
        }
        ["head"] => {
            no_more(&args)?;
            println!("{}", hearth_control::integrity::head(&*client).await?);
        }
        ["checkpoint"] => {
            no_more(&args)?;
            println!("{}", hearth_control::integrity::checkpoint(&*client).await?);
        }
        _ => {
            return Err(Error::Invalid(
                "audit takes verify [--anchor SEQ:HEX], head or checkpoint".into(),
            ));
        }
    }
    Ok(())
}

/// `thread memory check|restore <id>`: a thread's memory against its journal
/// `redaction`: list rules, profiles and runs; `redaction publish <id>`;
/// `redaction retire <id>`. Acts as the local admin over the owner schema.
async fn redaction_command(config: &Config, words: &[&str], mut args: Vec<String>) -> Result<()> {
    let pool = db::pool(&config.database_url, 1)?;
    let mut client = pool.get().await?;
    let admin = Principal::LocalAdmin;
    match words {
        [] => {
            no_more(&args)?;
            let overview = hearth_control::redaction::admin::overview(&*client, &admin).await?;
            println!("{}", serde_json::to_string_pretty(&overview)?);
        }
        ["publish"] | ["retire"] => {
            let id: uuid::Uuid = (!args.is_empty())
                .then(|| args.remove(0))
                .ok_or_else(|| Error::Invalid("missing profile id".into()))?
                .parse()
                .map_err(|_| Error::Invalid("the profile id is not a UUID".into()))?;
            no_more(&args)?;
            let profile = if words[0] == "publish" {
                hearth_control::redaction::admin::publish(&mut client, &admin, id).await?
            } else {
                hearth_control::redaction::admin::retire(&mut client, &admin, id).await?
            };
            println!("{}", serde_json::to_string_pretty(&profile)?);
        }
        _ => {
            return Err(Error::Invalid(
                "unknown redaction command (see --help)".into(),
            ));
        }
    }
    Ok(())
}

/// (docs/operations/thread-memory.md).
async fn thread_command(config: &Config, words: &[&str], mut args: Vec<String>) -> Result<()> {
    if words == ["triage-week"] {
        let week = flag(&mut args, "--week")?
            .ok_or_else(|| Error::Invalid("triage-week needs --week YYYY-MM-DD".into()))?;
        let team = if args.is_empty() {
            return Err(Error::Invalid("missing team slug".into()));
        } else {
            args.remove(0)
        };
        no_more(&args)?;
        let pool = db::pool_as(&config.database_url, 1, config.database_role.as_deref())?;
        let report = hearth_control::thread_triage::weekly_report(&pool, &team, &week).await?;
        println!("{}", serde_json::to_string_pretty(&report)?);
        return Ok(());
    }
    let ["memory"] = words else {
        return Err(Error::Invalid("unknown thread command (see --help)".into()));
    };
    let mut next = |what: &str| {
        (!args.is_empty())
            .then(|| args.remove(0))
            .ok_or_else(|| Error::Invalid(format!("missing {what}")))
    };
    let verb = next("check or restore")?;
    let id: uuid::Uuid = next("thread id")?
        .parse()
        .map_err(|_| Error::Invalid("the thread id is not a UUID".into()))?;
    no_more(&args)?;
    let control = admin_control(config)?;
    // Neither command calls a model or holds a run.
    let threads = hearth_control::threads::Threads::new(
        db::pool_as(&config.database_url, 2, config.database_role.as_deref())?,
        hearth_control::models::Models::default(),
        std::time::Duration::from_secs(config.thread_lease_secs.max(3)),
    );
    match verb.as_str() {
        "check" => {
            let check = threads.check_memory(id).await?;
            println!(
                "{}",
                serde_json::to_string_pretty(&check).unwrap_or_default()
            );
            if let Some(reason) = &check.skipped {
                return Err(Error::Conflict(format!(
                    "thread {id} was not checked: {reason}"
                )));
            }
            if !check.ok() {
                return Err(Error::Conflict(format!(
                    "thread {id}'s memory does not match its journal"
                )));
            }
        }
        "restore" => {
            let restored = threads
                .restore_memory(&control, &Principal::LocalAdmin, id)
                .await?;
            println!("restored {restored} memory messages of thread {id}");
        }
        _ => {
            return Err(Error::Invalid(
                "thread memory takes check or restore".into(),
            ));
        }
    }
    Ok(())
}

fn admin_control(config: &Config) -> Result<Control<SshHostRpc>> {
    Ok(Control::new(
        db::pool(&config.database_url, 4)?,
        SshHostRpc {
            key: config.control_key(),
            known_hosts_dir: config.known_hosts_dir(),
            timeout: config.rpc_timeout(),
        },
    )
    .with_placement(config.placement.clone())
    .with_billing(config.billing.clone())
    .with_wallet_proof(config.wallet_proof.clone())
    .with_payments(config.payments.clone()))
}

/// `--flag N` or `--flag none`; absent leaves the current value.
fn limit_flag(args: &mut Vec<String>, name: &str) -> Result<Option<Option<i64>>> {
    match flag(args, name)? {
        None => Ok(None),
        Some(v) if v == "none" => Ok(Some(None)),
        Some(v) => v
            .parse::<i64>()
            .map(|n| Some(Some(n)))
            .map_err(|_| Error::Invalid(format!("{name} takes a number or none"))),
    }
}

fn positive_flag(args: &mut Vec<String>, name: &str) -> Result<Option<i32>> {
    flag(args, name)?
        .map(|v| {
            v.parse::<i32>()
                .ok()
                .filter(|n| *n > 0)
                .ok_or_else(|| Error::Invalid(format!("{name} takes a positive number")))
        })
        .transpose()
}

/// `team quota <slug> [--machines N|none] [--vcpus N|none] [--mem-mib N|none]
/// [--disk-gib N|none]`: show, or change the given limits.
async fn team_command(config: &Config, words: &[&str], mut args: Vec<String>) -> Result<()> {
    let control = admin_control(config)?;
    let admin = Principal::LocalAdmin;
    match words {
        ["quota"] => {
            let slug = (!args.is_empty())
                .then(|| args.remove(0))
                .ok_or_else(|| Error::Invalid("missing team".into()))?;
            let changes = [
                limit_flag(&mut args, "--machines")?,
                limit_flag(&mut args, "--vcpus")?,
                limit_flag(&mut args, "--mem-mib")?,
                limit_flag(&mut args, "--disk-gib")?,
            ];
            no_more(&args)?;
            let current = control.team_quota(&admin, &slug).await?;
            let report = if changes.iter().all(Option::is_none) {
                current
            } else {
                let mut quota: hearth_control::placement::Quota =
                    serde_json::from_value(current["quota"].clone())
                        .map_err(|e| Error::Internal(format!("quota: {e}")))?;
                let [machines, vcpus, mem, disk] = changes;
                if let Some(v) = machines {
                    quota.max_machines = v;
                }
                if let Some(v) = vcpus {
                    quota.max_vcpus = v;
                }
                if let Some(v) = mem {
                    quota.max_mem_mib = v;
                }
                if let Some(v) = disk {
                    quota.max_disk_gib = v;
                }
                control.set_team_quota(&admin, &slug, quota).await?
            };
            println!(
                "{}",
                serde_json::to_string_pretty(&report).unwrap_or_default()
            );
        }
        ["bill"] => {
            let slug = (!args.is_empty())
                .then(|| args.remove(0))
                .ok_or_else(|| Error::Invalid("missing team".into()))?;
            let month = match flag(&mut args, "--month")? {
                Some(m) => m.parse()?,
                None => jiff::Timestamp::now()
                    .strftime("%Y-%m")
                    .to_string()
                    .parse()?,
            };
            no_more(&args)?;
            let statement = control.team_statement(&admin, &slug, month).await?;
            println!(
                "{}",
                serde_json::to_string_pretty(&statement).unwrap_or_default()
            );
        }
        _ => return Err(Error::Invalid("unknown team command (see --help)".into())),
    }
    Ok(())
}

async fn host_command(config: &Config, words: &[&str], mut args: Vec<String>) -> Result<()> {
    let control = admin_control(config)?;
    let admin = Principal::LocalAdmin;
    match words {
        ["enroll"] => {
            let name = if args.is_empty() {
                None
            } else {
                Some(args.remove(0))
            }
            .ok_or_else(|| Error::Invalid("missing host name".into()))?;
            let ssh =
                flag(&mut args, "--ssh")?.ok_or_else(|| Error::Invalid("missing --ssh".into()))?;
            let key_file = flag(&mut args, "--host-key-file")?
                .ok_or_else(|| Error::Invalid("missing --host-key-file".into()))?;
            let region = flag(&mut args, "--region")?.unwrap_or_else(|| "local".into());
            let arch = flag(&mut args, "--arch")?.unwrap_or_else(|| std::env::consts::ARCH.into());
            no_more(&args)?;
            let (ssh_user, ssh_address, ssh_port) = parse_ssh_target(&ssh)?;
            let ssh_host_key = std::fs::read_to_string(&key_file)
                .map_err(|e| Error::Invalid(format!("cannot read {key_file}: {e}")))?;
            let host = control
                .enroll_host(
                    &admin,
                    &HostEnrollment {
                        name,
                        ssh_user,
                        ssh_address,
                        ssh_port,
                        ssh_host_key,
                        region,
                        arch,
                    },
                )
                .await?;
            println!("enrolled host {} ({})", host.name, host.id);
            println!(
                "Append this line to {}'s /root/.ssh/authorized_keys:",
                host.name
            );
            println!(
                "{}",
                authorized_keys_line(&control_public_key(config)?, &config.hearth_host_bin)
            );
        }
        ["list"] => {
            no_more(&args)?;
            let client = db::pool(&config.database_url, 1)?.get().await?;
            println!(
                "{:<16} {:<28} {:<10} {:<8} ID",
                "NAME", "SSH", "REGION", "ARCH"
            );
            for h in registry::hosts(&*client).await? {
                let ssh = format!("{}@{}:{}", h.ssh_user, h.ssh_address, h.ssh_port);
                println!(
                    "{:<16} {:<28} {:<10} {:<8} {}",
                    h.name, ssh, h.region, h.arch, h.id
                );
            }
        }
        ["check"] => {
            let name = if args.is_empty() {
                None
            } else {
                Some(args.remove(0))
            }
            .ok_or_else(|| Error::Invalid("missing host name".into()))?;
            no_more(&args)?;
            let report = control.check_host(&admin, &name).await?;
            println!("host {name} answered; images: {}", report["images"]);
            println!("capacity: {}", report["capacity"]);
        }
        ["capacity"] => {
            if args.is_empty() {
                for host in control.host_capacities(&admin).await? {
                    println!("{host}");
                }
            } else {
                let name = args.remove(0);
                let vcpus = positive_flag(&mut args, "--vcpus")?;
                let mem = positive_flag(&mut args, "--mem-mib")?;
                let disk = positive_flag(&mut args, "--disk-gib")?;
                no_more(&args)?;
                if vcpus.is_none() && mem.is_none() && disk.is_none() {
                    return Err(Error::Invalid(
                        "host capacity <name> takes --vcpus, --mem-mib or --disk-gib".into(),
                    ));
                }
                println!(
                    "{}",
                    control
                        .set_host_capacity(&admin, &name, vcpus, mem, disk)
                        .await?
                );
            }
        }
        [verb @ ("cordon" | "uncordon")] => {
            let name = (!args.is_empty())
                .then(|| args.remove(0))
                .ok_or_else(|| Error::Invalid("missing host name".into()))?;
            no_more(&args)?;
            let capacity = control
                .set_host_schedulable(&admin, &name, *verb == "uncordon")
                .await?;
            println!("{capacity}");
        }
        _ => return Err(Error::Invalid("unknown host command (see --help)".into())),
    }
    Ok(())
}

async fn serve(config: &Config) -> Result<()> {
    if let Some(payments) = &config.payments {
        payments.validate()?;
    }
    let (public_url, oidc_config) = config.check_serving()?;
    if let Some(pact) = &config.pact {
        let public =
            url::Url::parse(public_url).map_err(|_| Error::Invalid("invalid public_url".into()))?;
        if pact.issuer != public.origin().ascii_serialization() {
            return Err(Error::Invalid(
                "PACT issuer must equal the public_url origin serving /.well-known/jwks.json"
                    .into(),
            ));
        }
    }
    let secret = std::fs::read_to_string(&oidc_config.client_secret_file).map_err(|e| {
        Error::Invalid(format!(
            "cannot read {}: {e}",
            oidc_config.client_secret_file.display()
        ))
    })?;
    let callback = format!("{}/auth/callback", public_url.trim_end_matches('/'));
    let oidc = Oidc::new(
        &oidc_config.issuer,
        &oidc_config.client_id,
        secret.trim(),
        &callback,
    )?;
    // Fail at startup, not at the first sign-in, if the provider is unreachable.
    oidc.discovery().await?;

    let pool = db::pool_as(&config.database_url, 16, config.database_role.as_deref())?;
    db::check_current(&**pool.get().await?).await?;
    let ca = SshCa::ensure(&config.user_ca_key())?;
    // Every instance must sign with the installation's CA.
    hearth_control::instances::check_identity(&*pool.get().await?, ca.public_key()).await?;
    let control = Control::new(
        pool.clone(),
        SshHostRpc {
            key: config.control_key(),
            known_hosts_dir: config.known_hosts_dir(),
            timeout: config.rpc_timeout(),
        },
    )
    .with_ssh_ca(ca)
    .with_placement(config.placement.clone())
    .with_guest_route(config.guest_route)
    .with_billing(config.billing.clone())
    .with_wallet_proof(config.wallet_proof.clone())
    .with_payments(config.payments.clone())
    .with_pact(
        config
            .pact
            .as_ref()
            .map(|pact| {
                hearth_control::pact::Gateway::from_config(
                    pool.clone(),
                    pact,
                    &config.state_dir.join("pact_es256.pem"),
                )
            })
            .transpose()?,
    )
    .with_usage_interval(std::time::Duration::from_secs(
        config.usage_sample_secs.max(5),
    ));
    let control = control
        .with_heartboxes(config.heartbox.clone())?
        .with_upstream(config.upstream.clone(), config.state_dir.clone())?;
    if config.evaluation_only
        && (config.models.len() != 1
            || config.default_model.as_deref() != config.models.first().map(|m| m.name.as_str())
            || config.compressor_model.as_deref() != config.default_model.as_deref())
    {
        return Err(Error::Invalid(
            "evaluation_only requires one explicit model route, selected as both default_model and compressor_model".into(),
        ));
    }
    let models = hearth_control::models::Models::from_config(
        &config.models,
        config.default_model.as_deref(),
        config.compressor_model.as_deref(),
    )?;
    let models = if config.evaluation_only {
        models.require_evaluation_grants(pool.clone())?
    } else {
        models
    };
    let lease = std::time::Duration::from_secs(config.thread_lease_secs.max(3));
    // The agent's own key: each tool call gets a five-minute certificate for
    // it, so the agent reaches machines the way people do.
    let agent_key =
        hearth_control::sshexec::AgentKey::ensure(&config.state_dir.join("agent_ed25519"))?;
    let fleet_runtime = config
        .fleet
        .clone()
        .map(|settings| {
            hearth_control::fleet::runtime::FleetRuntime::new(pool.clone(), settings).map(Arc::new)
        })
        .transpose()?;
    let threads = hearth_control::threads::Threads::new(pool.clone(), models, lease)
        .with_agent_key(agent_key)
        .with_routine_min_interval(std::time::Duration::from_secs(
            config.routine_min_interval_secs,
        ))
        .with_background_compaction(config.background_compaction)
        .with_tool_setup(config.tools.clone())
        .with_assumed_disk_gib(config.placement.assumed_disk_gib);
    let threads = match &fleet_runtime {
        Some(runtime) => threads.with_fleet_tools(runtime.clone()),
        None => threads,
    };
    let threads = match config.github_issue_trigger.clone() {
        Some(settings) => threads.with_github_issue_trigger(
            hearth_control::github_issue_trigger::Trigger::load(settings)?,
        ),
        None => threads,
    };
    let threads = match config.checkpoints {
        Some(checkpoints) => threads.with_checkpoints(checkpoints.keep)?,
        None => threads,
    };
    let threads = match &config.render {
        Some(render) => threads.with_renderer(hearth_control::renders::Renderer {
            socket: render.socket.clone(),
            timeout: std::time::Duration::from_secs(render.timeout_secs),
        }),
        None => threads,
    };
    let threads = match &config.preview {
        Some(preview) => threads.with_previews(hearth_control::previews::Site::new(
            &preview.domain,
            public_url,
        )?),
        None => threads,
    };
    let threads = match config.github_comment_trigger.clone() {
        Some(settings) => {
            let mut secret = std::fs::read(&settings.secret_file).map_err(|e| {
                hearth_control::Error::Invalid(format!("the GitHub comment secret: {e}"))
            })?;
            if secret.ends_with(b"\n") {
                secret.pop();
            }
            if secret.len() < 16 || secret.len() > 1024 {
                return Err(hearth_control::Error::Invalid(
                    "the GitHub comment secret must be 16 to 1024 bytes".into(),
                ));
            }
            threads.with_comment_trigger(settings, secret)
        }
        None => threads,
    };
    let threads = match &config.hosting {
        Some(hosting) => threads.with_hosting(
            hearth_control::hosting::HostingSite::new(&hosting.domain, public_url)?
                .with_new_connections_per_minute(hosting.new_connections_per_minute),
        ),
        None => threads,
    };
    let threads = match &config.research {
        Some(research) => {
            threads.with_research(hearth_control::research::Research::from_config(research)?)
        }
        None => threads,
    };
    let threads = match &config.comparison {
        Some(comparison) => {
            let sentinel = comparison
                .sentinel
                .as_ref()
                .map(|s| {
                    hearth_control::sentinel::Sentinel::from_file(
                        &s.url,
                        &s.key_file,
                        std::time::Duration::from_secs(s.timeout_secs),
                    )
                })
                .transpose()?;
            let threads = threads.with_comparison(sentinel);
            let threads = if let Some(plan) = &comparison.chatgpt_plan {
                for route in &plan.routes {
                    let model =
                        config
                            .models
                            .iter()
                            .find(|m| &m.name == route)
                            .ok_or_else(|| {
                                Error::Invalid(format!(
                                    "ChatGPT plan route {route} is not configured"
                                ))
                            })?;
                    if model.kind != hearth_control::models::ModelKind::OpenaiResponses
                        || model.base_url.trim_end_matches('/') != "https://api.openai.com/v1"
                        || model.key_file.is_some()
                    {
                        return Err(Error::Invalid(format!(
                            "ChatGPT plan route {route} must use OpenAI Responses without a shared key"
                        )));
                    }
                }
                let store = hearth_control::chatgpt_plan_store::PlanStore::open(&plan.store_dir)?;
                threads.with_chatgpt_plan(hearth_control::chatgpt_plan::Plans::new(
                    store,
                    plan.account_slot,
                    plan.host_id,
                    plan.routes.clone(),
                )?)
            } else {
                threads
            };
            if let Some(owned) = &comparison.owned_snp {
                threads.with_owned_snp(hearth_control::owned_snp::Routes::from_config(owned)?)?
            } else {
                threads
            }
        }
        None => threads,
    };
    let auth = Auth::new(
        pool.clone(),
        oidc,
        &oidc_config.issuer,
        config.instance_admins.clone(),
        config.session_hours,
    );
    let console = match &config.console_dir {
        Some(dir) => Console::Dir(dir.clone()),
        None => Console::Embedded,
    }
    .with_wallet_provider(config.console_wallet_provider);
    let mut web = Web::from_public_url(public_url, console)?;
    if let Some(path) = &config.metrics_token_file {
        let token = std::fs::read_to_string(path)
            .map_err(|e| Error::Invalid(format!("metrics_token_file {}: {e}", path.display())))?
            .trim()
            .to_owned();
        if token.len() < 32 {
            return Err(Error::Invalid(format!(
                "metrics_token_file {}: use at least 32 characters",
                path.display()
            )));
        }
        web.metrics_token = Some(token);
    }
    let app = Arc::new(App {
        control,
        auth,
        web,
        threads,
    });
    if let Some(runtime) = &fleet_runtime {
        let native: Arc<dyn hearth_control::fleet::heartbox::HeartboxHost> = app.clone();
        runtime.client.attach(Arc::downgrade(&native))?;
    }
    if let Some(runtime) = app.control.heartboxes() {
        let native: Arc<dyn hearth_control::fleet::heartbox::HeartboxHost> = app.clone();
        runtime.attach(Arc::downgrade(&native))?;
        let canonical: Arc<dyn hearth_control::heartbox::publication_io::PublicationHost> =
            app.clone();
        runtime.publications.attach(Arc::downgrade(&canonical))?;
    }
    let access: Arc<dyn hearth_control::threads::MachineAccess> = app.clone();
    app.threads.attach(Arc::downgrade(&access));
    let mut loops = Vec::new();
    // Viewers here see runs on other instances (migration 29).
    let mut relay =
        hearth_control::threads::bus::spawn(app.threads.clone(), config.database_url.clone());
    if tokio::time::timeout(std::time::Duration::from_secs(10), relay.ready())
        .await
        .is_err()
    {
        eprintln!("hearth-control: thread event relay is not listening yet; retrying");
    }
    let instance = app.threads.instance().to_string();
    let beats = pool.clone();
    loops.push(tokio::spawn(async move {
        let host = std::fs::read_to_string("/etc/hostname")
            .map(|h| h.trim().to_string())
            .unwrap_or_default();
        loop {
            let beat = async {
                if let Ok(client) = beats.get().await
                    && let Err(e) =
                        hearth_control::instances::heartbeat(&*client, &instance, &host).await
                {
                    eprintln!("hearth-control: instance heartbeat: {e}");
                }
            };
            beat.instrument(otel::tick("heartbeat")).await;
            tokio::time::sleep(std::time::Duration::from_secs(15)).await;
        }
    }));
    // Post-turn observations never run as part of a thread transaction.
    let triage_pool = db::pool_as(&config.database_url, 2, config.database_role.as_deref())?;
    loops.push(tokio::spawn(async move {
        loop {
            let delay = match hearth_control::thread_triage::scan_batch(&triage_pool).await {
                Ok(batch) if batch.events > 0 => {
                    if batch.terminals > 0 {
                        println!(
                            "thread triage scanned {} terminal event(s), {} unpaired",
                            batch.terminals, batch.unpaired
                        );
                    }
                    std::time::Duration::from_secs(1)
                }
                Ok(_) => std::time::Duration::from_secs(30),
                Err(error) => {
                    eprintln!("hearth-control: thread triage: {error}");
                    std::time::Duration::from_secs(30)
                }
            };
            tokio::time::sleep(delay).await;
        }
    }));
    // Runs whose control plane stopped resume once their lease expires.
    let recovery = app.threads.clone();
    loops.push(tokio::spawn(async move {
        loop {
            match recovery.recover().instrument(otel::tick("recovery")).await {
                Ok(n) if n > 0 => println!("resumed {n} thread run(s)"),
                Ok(_) => {}
                Err(e) => eprintln!("hearth-control: thread recovery: {e}"),
            }
            tokio::time::sleep(lease / 2).await;
        }
    }));
    // Billing: what every machine holds, once a minute (a minute counts once
    // whichever instances sample it).
    let meter = app.clone();
    loops.push(tokio::spawn(async move {
        loop {
            if let Err(e) = meter
                .control
                .meter_usage()
                .instrument(otel::tick("metering"))
                .await
            {
                eprintln!("hearth-control: usage metering: {e}");
            }
            tokio::time::sleep(std::time::Duration::from_secs(60)).await;
        }
    }));
    // Live usage: what each host's machines use now (instances share hosts).
    let sampler = app.clone();
    let sample_every = std::time::Duration::from_secs(config.usage_sample_secs.max(5));
    loops.push(tokio::spawn(async move {
        loop {
            match sampler
                .control
                .sample_usage()
                .instrument(otel::tick("usage sampling"))
                .await
            {
                Ok(sampled) => {
                    for (host, error) in sampled.failed {
                        eprintln!("hearth-control: usage of host {host}: {error}");
                    }
                    for (host, error) in sampled.egress_failed {
                        eprintln!("hearth-control: egress log of host {host}: {error}");
                    }
                }
                Err(e) => eprintln!("hearth-control: usage sampling: {e}"),
            }
            tokio::time::sleep(sample_every).await;
        }
    }));
    let every = std::time::Duration::from_secs(config.idle_sweep_secs.max(1));
    let creation_sweeper = app.clone();
    loops.push(tokio::spawn(async move {
        loop {
            tokio::time::sleep(every).await;
            if let Err(e) = creation_sweeper.control.reconcile_creating_machines().await {
                eprintln!("hearth-control: creation reconciliation: {e}");
            }
        }
    }));
    let power_sweeper = app.clone();
    loops.push(tokio::spawn(async move {
        loop {
            tokio::time::sleep(every).await;
            if let Err(e) = power_sweeper.control.reconcile_running_machines().await {
                eprintln!("hearth-control: machine reconciliation: {e}");
            }
        }
    }));
    let idle_sweeper = app.clone();
    loops.push(tokio::spawn(async move {
        loop {
            tokio::time::sleep(every).await;
            match idle_sweeper
                .control
                .idle_sweep()
                .instrument(otel::tick("idle sweep"))
                .await
            {
                Ok(stopped) if !stopped.is_empty() => {
                    println!("idle sweep stopped {} machine(s)", stopped.len())
                }
                Ok(_) => {}
                Err(e) => eprintln!("hearth-control: idle sweep: {e}"),
            }
        }
    }));
    // The watchdog, when configured: cheap journal queries once a minute.
    if let Some(settings) = config.watchdog.clone() {
        let watching = app.clone();
        loops.push(tokio::spawn(async move {
            loop {
                tokio::time::sleep(std::time::Duration::from_secs(60)).await;
                if let Err(e) = watching
                    .threads
                    .watchdog_pass(&watching.control, &settings)
                    .await
                {
                    eprintln!("hearth-control: watchdog: {e}");
                }
            }
        }));
    }
    // The GitHub Actions runner: one loop per scale set, when configured.
    if let Some(settings) = config.github_actions.clone() {
        for set in hearth_control::ci::scale_sets(&settings) {
            let app = app.clone();
            let pool = pool.clone();
            loops.push(tokio::spawn(async move {
                hearth_control::ci::serve(set, app, pool).await;
            }));
        }
    }
    // Routines (T-D16): each due one starts a thread as the person it runs as;
    // then each free teammate takes its next ask.
    let routines = app.clone();
    let tick = std::time::Duration::from_secs(config.routine_tick_secs.max(1));
    loops.push(tokio::spawn(async move {
        loop {
            tokio::time::sleep(tick).await;
            match routines
                .threads
                .fire_due_routines(&routines.control, jiff::Timestamp::now())
                .instrument(otel::tick("routines"))
                .await
            {
                Ok(n) if n > 0 => println!("routines started {n} thread(s)"),
                Ok(_) => {}
                Err(e) => eprintln!("hearth-control: routines: {e}"),
            }
            // Teammates' inboxes (TM-D5): the next ask of each free teammate.
            match routines
                .threads
                .dispatch_teammates(&routines.control)
                .instrument(otel::tick("teammates"))
                .await
            {
                Ok(n) if n > 0 => println!("teammates started {n} thread(s)"),
                Ok(_) => {}
                Err(e) => eprintln!("hearth-control: teammates: {e}"),
            }
        }
    }));
    // Loops (docs/plans/loops.md): on the routines' tick, but in a task of
    // their own, so a slow exit check never holds a routine up.
    let looping = app.clone();
    loops.push(tokio::spawn(async move {
        loop {
            tokio::time::sleep(tick).await;
            match looping
                .threads
                .advance_loops(&looping.control)
                .instrument(otel::tick("loops"))
                .await
            {
                Ok(n) if n > 0 => println!("loops moved {n} time(s)"),
                Ok(_) => {}
                Err(e) => eprintln!("hearth-control: loops: {e}"),
            }
        }
    }));
    // Goal runs (docs/plans/boards-and-goal-waves.md): like loops, in a task
    // of their own on the routines' tick.
    let waving = app.clone();
    loops.push(tokio::spawn(async move {
        loop {
            tokio::time::sleep(tick).await;
            match waving
                .threads
                .advance_goal_runs(&waving.control)
                .instrument(otel::tick("goal_runs"))
                .await
            {
                Ok(n) if n > 0 => println!("goal runs moved {n} time(s)"),
                Ok(_) => {}
                Err(e) => eprintln!("hearth-control: goal runs: {e}"),
            }
        }
    }));
    // Eval runs (docs/plans/eval-harness.md): each tick records a batch of
    // results; a busy run goes on at once, an idle tick waits.
    let evaluating = app.clone();
    loops.push(tokio::spawn(async move {
        loop {
            match evaluating
                .threads
                .advance_evals(&evaluating.control)
                .instrument(otel::tick("evals"))
                .await
            {
                Ok(0) => tokio::time::sleep(tick).await,
                Ok(n) => println!("evals recorded {n} result(s)"),
                Err(e) => {
                    eprintln!("hearth-control: evals: {e}");
                    tokio::time::sleep(tick).await;
                }
            }
        }
    }));
    // Historical redaction (slice 4): workers take shards of runs, and a
    // sweep scans the threads they left for later.
    let redaction = std::sync::Arc::new(hearth_control::redaction::runs::Runner::new(
        pool.clone(),
        format!("{}:redaction", app.threads.instance()),
        config.redaction.clone(),
    ));
    if config.redaction.workers > 0 {
        let poll = std::time::Duration::from_secs(config.redaction.poll_secs);
        for _ in 0..config.redaction.workers {
            let worker = redaction.clone();
            loops.push(tokio::spawn(async move {
                loop {
                    match worker.tick().instrument(otel::tick("redaction")).await {
                        Ok(hearth_control::redaction::runs::Tick::Idle) => {
                            tokio::time::sleep(poll).await
                        }
                        Ok(_) => {}
                        Err(e) => {
                            eprintln!("hearth-control: redaction: {e}");
                            tokio::time::sleep(poll).await;
                        }
                    }
                }
            }));
        }
        let sweeper = redaction.clone();
        let every = std::time::Duration::from_secs(config.redaction.sweep_secs);
        loops.push(tokio::spawn(async move {
            loop {
                tokio::time::sleep(every).await;
                if let Err(e) = sweeper
                    .sweep()
                    .instrument(otel::tick("redaction sweep"))
                    .await
                {
                    eprintln!("hearth-control: redaction sweep: {e}");
                }
            }
        }));
    }
    // Terminal output, tunnels and event streams are many small writes; see
    // `without_delay`.
    let listener = tokio::net::TcpListener::bind(config.listen)
        .await?
        .tap_io(|browser| hearth_control::without_delay(browser));
    println!(
        "hearth-control listening on {} as {public_url} (instance {})",
        config.listen,
        app.threads.instance()
    );
    let fleet_supervisor = Arc::new(tokio::sync::Mutex::new(match fleet_runtime {
        Some(runtime) => Some(hearth_control::fleet::supervisor::FleetSupervisor::start(
            runtime,
            app.threads.clone(),
        )?),
        None => None,
    }));
    // Upstream sync (docs/plans/upstream-sync.md): joined after the server.
    let upstream_supervisor = app.control.upstream().cloned().map(|upstream| {
        hearth_control::upstream::supervisor::UpstreamSupervisor::start(
            upstream,
            app.threads.clone(),
        )
    });
    let heartboxes = app.control.heartboxes().cloned();
    let shutdown_heartboxes = heartboxes.clone();
    let shutdown_fleet = fleet_supervisor.clone();
    let loop_aborters: Vec<_> = loops.iter().map(|task| task.abort_handle()).collect();
    // On SIGTERM or Ctrl-C: start nothing new, hand this instance's runs to
    // the others, then let open requests finish for up to DRAIN.
    const DRAIN: std::time::Duration = std::time::Duration::from_secs(10);
    let (stopping_tx, mut stopping) = tokio::sync::watch::channel(false);
    let threads = app.threads.clone();
    let shutdown = async move {
        shutdown_signal().await;
        if let Some(runtime) = &shutdown_heartboxes {
            runtime.request_stop();
        }
        for task in &loop_aborters {
            task.abort();
        }
        if let Some(supervisor) = shutdown_fleet.lock().await.as_ref() {
            supervisor.request_stop();
        }
        let _ = stopping_tx.send(true);
    };
    let server = axum::serve(listener, http::router(app)).with_graceful_shutdown(shutdown);
    let result = tokio::select! {
        result = std::future::IntoFuture::into_future(server) => {
            result.map_err(|e| Error::Internal(format!("server: {e}")))
        }
        _ = async {
            let _ = stopping.wait_for(|s| *s).await;
            tokio::time::sleep(DRAIN).await;
        } => {
            println!("connections still open after {} s; stopping", DRAIN.as_secs());
            Ok(())
        }
    };
    if let Some(runtime) = heartboxes
        && let Err(error) = runtime.shutdown().await
    {
        eprintln!("hearth-control: Heartbox shutdown: {error}");
    }
    if let Some(supervisor) = upstream_supervisor
        && let Err(error) = supervisor.shutdown().await
    {
        eprintln!("hearth-control: upstream sync shutdown: {error}");
    }
    // Also join if the HTTP server exits before the signal future completes.
    if let Some(supervisor) = fleet_supervisor.lock().await.take()
        && let Err(error) = supervisor.shutdown().await
    {
        eprintln!("hearth-control: fleet shutdown: {error}");
    }
    for task in loops {
        task.abort();
        let _ = task.await;
    }
    match redaction.release().await {
        Ok(n) if n > 0 => println!("marked {n} interrupted redaction batch(es) uncertain"),
        Ok(_) => {}
        Err(e) => eprintln!("hearth-control: releasing redaction shards: {e}"),
    }
    match threads.release_leases().await {
        Ok(n) if n > 0 => println!("handed {n} running thread(s) to other instances"),
        Ok(_) => {}
        Err(e) => eprintln!("hearth-control: releasing thread leases: {e}"),
    }
    if let Some(payments) = &config.payments
        && let Err(error) = payments.shutdown().await
    {
        eprintln!("hearth-control: payment helper shutdown: {error}");
    }
    if let Some(verifier) = &config.wallet_proof
        && let Err(error) = verifier.shutdown().await
    {
        eprintln!("hearth-control: wallet verifier shutdown: {error}");
    }
    relay.stop().await;
    result
}

async fn shutdown_signal() {
    let terminate = async {
        match tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate()) {
            Ok(mut term) => {
                term.recv().await;
            }
            Err(_) => std::future::pending::<()>().await,
        }
    };
    tokio::select! {
        _ = terminate => {}
        _ = tokio::signal::ctrl_c() => {}
    }
}

/// `user@address[:port]`.
fn parse_ssh_target(target: &str) -> Result<(String, String, u16)> {
    let (user, rest) = target
        .split_once('@')
        .ok_or_else(|| Error::Invalid(format!("--ssh {target:?} must be user@address[:port]")))?;
    let (address, port) = match rest.rsplit_once(':') {
        Some((a, p)) if !a.contains(':') => (
            a.to_string(),
            p.parse()
                .map_err(|_| Error::Invalid(format!("bad port in {target:?}")))?,
        ),
        _ => (rest.to_string(), 22),
    };
    Ok((user.to_string(), address, port))
}

/// The control plane's SSH public key, generating the key pair on first use.
fn control_public_key(config: &Config) -> Result<String> {
    let key: PathBuf = config.control_key();
    let public = key.with_extension("pub");
    if !public.exists() {
        std::fs::create_dir_all(&config.state_dir)?;
        let status = std::process::Command::new("ssh-keygen")
            .args([
                "-q",
                "-t",
                "ed25519",
                "-N",
                "",
                "-C",
                "hearth-control",
                "-f",
            ])
            .arg(&key)
            .status()?;
        if !status.success() {
            return Err(Error::Internal(format!("ssh-keygen failed ({status})")));
        }
    }
    Ok(std::fs::read_to_string(public)?.trim().to_string())
}
