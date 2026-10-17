use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::sync::Arc;

use hearth_control::auth::Auth;
use hearth_control::console::Console;
use hearth_control::http::{self, App, Web};
use hearth_control::oidc::Oidc;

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
  host enroll <name> --ssh <user@address[:port]> --host-key-file <file>
              [--region local] [--arch aarch64|x86_64]
                              register a host and print the authorized_keys line to
                              install for its root user
  host list
  host check <name>           call the host over SSH and list its images

OPTIONS
  --config <file>             default /etc/hearth/control.toml (or $HEARTH_CONTROL_CONFIG)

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
    let config_path = flag(&mut args, "--config")?
        .or_else(|| std::env::var("HEARTH_CONTROL_CONFIG").ok())
        .unwrap_or_else(|| "/etc/hearth/control.toml".into());
    let config = Config::load(Path::new(&config_path))?;
    let command: Vec<String> = args.drain(..args.len().min(2)).collect();
    let words: Vec<&str> = command.iter().map(String::as_str).collect();

    match words.as_slice() {
        ["migrate"] => {
            no_more(&args)?;
            let (mut client, connection) =
                tokio_postgres::connect(&config.database_url, tokio_postgres::NoTls).await?;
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
            serve(&config).await?;
        }
        ["key"] => {
            no_more(&args)?;
            println!("{}", control_public_key(&config)?);
        }
        ["host", rest @ ..] => host_command(&config, rest, args).await?,
        _ => {
            return Err(Error::Invalid(format!(
                "unknown command {:?} (see --help)",
                command.join(" ")
            )));
        }
    }
    Ok(())
}

async fn host_command(config: &Config, words: &[&str], mut args: Vec<String>) -> Result<()> {
    let control = Control::new(
        db::pool(&config.database_url, 4)?,
        SshHostRpc {
            key: config.control_key(),
            known_hosts_dir: config.known_hosts_dir(),
            timeout: config.rpc_timeout(),
        },
    );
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
            for h in registry::hosts(&**client).await? {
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
            let images = control.check_host(&admin, &name).await?;
            println!("host {name} answered; images: {images}");
        }
        _ => return Err(Error::Invalid("unknown host command (see --help)".into())),
    }
    Ok(())
}

async fn serve(config: &Config) -> Result<()> {
    let (public_url, oidc_config) = config.check_serving()?;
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

    let pool = db::pool(&config.database_url, 16)?;
    db::check_current(&**pool.get().await?).await?;
    let ca = SshCa::ensure(&config.user_ca_key())?;
    let control = Control::new(
        pool.clone(),
        SshHostRpc {
            key: config.control_key(),
            known_hosts_dir: config.known_hosts_dir(),
            timeout: config.rpc_timeout(),
        },
    )
    .with_ssh_ca(ca);
    let models = hearth_control::models::Models::from_config(
        &config.models,
        config.default_model.as_deref(),
        config.compressor_model.as_deref(),
    )?;
    let lease = std::time::Duration::from_secs(config.thread_lease_secs.max(3));
    // The agent's own key: each tool call gets a five-minute certificate for
    // it, so the agent reaches machines the way people do.
    let agent_key =
        hearth_control::sshexec::AgentKey::ensure(&config.state_dir.join("agent_ed25519"))?;
    let threads = hearth_control::threads::Threads::new(pool.clone(), models, lease)
        .with_agent_key(agent_key)
        .with_routine_min_interval(std::time::Duration::from_secs(
            config.routine_min_interval_secs,
        ));
    let auth = Auth::new(
        pool,
        oidc,
        &oidc_config.issuer,
        config.instance_admins.clone(),
        config.session_hours,
    );
    let console = match &config.console_dir {
        Some(dir) => Console::Dir(dir.clone()),
        None => Console::Embedded,
    };
    let web = Web::from_public_url(public_url, console)?;
    let app = Arc::new(App {
        control,
        auth,
        web,
        threads,
    });
    let access: Arc<dyn hearth_control::threads::MachineAccess> = app.clone();
    app.threads.attach(Arc::downgrade(&access));
    // Runs whose control plane stopped resume once their lease expires.
    let recovery = app.threads.clone();
    tokio::spawn(async move {
        loop {
            match recovery.recover().await {
                Ok(n) if n > 0 => println!("resumed {n} thread run(s)"),
                Ok(_) => {}
                Err(e) => eprintln!("hearth-control: thread recovery: {e}"),
            }
            tokio::time::sleep(lease / 2).await;
        }
    });
    let sweeper = app.clone();
    let every = std::time::Duration::from_secs(config.idle_sweep_secs.max(1));
    tokio::spawn(async move {
        loop {
            tokio::time::sleep(every).await;
            match sweeper.control.idle_sweep().await {
                Ok(stopped) if !stopped.is_empty() => {
                    println!("idle sweep stopped {} machine(s)", stopped.len())
                }
                Ok(_) => {}
                Err(e) => eprintln!("hearth-control: idle sweep: {e}"),
            }
        }
    });
    // Routines (T-D16): each due one starts a thread as the person it runs as;
    // then each free teammate takes its next ask.
    let routines = app.clone();
    let tick = std::time::Duration::from_secs(config.routine_tick_secs.max(1));
    tokio::spawn(async move {
        loop {
            tokio::time::sleep(tick).await;
            match routines
                .threads
                .fire_due_routines(&routines.control, jiff::Timestamp::now())
                .await
            {
                Ok(n) if n > 0 => println!("routines started {n} thread(s)"),
                Ok(_) => {}
                Err(e) => eprintln!("hearth-control: routines: {e}"),
            }
            // Teammates' inboxes (TM-D5): the next ask of each free teammate.
            match routines.threads.dispatch_teammates(&routines.control).await {
                Ok(n) if n > 0 => println!("teammates started {n} thread(s)"),
                Ok(_) => {}
                Err(e) => eprintln!("hearth-control: teammates: {e}"),
            }
        }
    });
    let listener = tokio::net::TcpListener::bind(config.listen).await?;
    println!(
        "hearth-control listening on {} as {public_url}",
        config.listen
    );
    axum::serve(listener, http::router(app))
        .await
        .map_err(|e| Error::Internal(format!("server: {e}")))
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
