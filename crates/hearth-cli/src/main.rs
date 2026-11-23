//! `hearth`: sign in to a Hearth control plane and manage machines.

// First, so its print macros are in scope in every module below.
#[macro_use]
mod output;

mod apps;
mod attach;
mod chatgpt;
mod evals;
mod fleet;
mod heartbox;
mod login;
mod providers;
mod routines;
mod rules;
mod session;
mod sshcmd;
mod tasks;
mod teammates;
mod threads;
mod warfare;
mod watch;

use std::process::ExitCode;

use serde_json::{Value, json};

use crate::session::Session;

const HELP: &str = "\
hearth: sign in to a Hearth control plane and manage machines

USAGE
  hearth <command> [args]

SIGN-IN
  login --server <url> [--no-browser]   sign in through your organisation's identity
                                        provider; prints a link if no browser opens
  logout                                end this session on the server and forget it here
  whoami                                who you are and which teams you are in
  chatgpt connect [--no-browser]        connect your ChatGPT plan for comparisons
  chatgpt status|disconnect             view or remove your plan connection

APPS
  app new <name> --team <team> --thread <id>  create a journal-bound app and ingest grant

TEAMS
  team list
  team create <slug> <name>             instance admins only; you become the owner
  team add <team> <email> [--role member|admin|owner]
                                        the person must have signed in once
  team audit <team> [--limit 100]       team admins only

MACHINES (named <team>/<machine>)
  machine list <team>
  (create, stop, resize, clone and delete need the console; a CLI token can only start)
  machine create <team>/<name> --image <image> [--vcpus 2] [--mem-mib 1024] [--disk-gib N]
  machine show <team>/<name>
  machine start <team>/<name>           boots it and waits for SSH
  machine stop <team>/<name>
  machine resize <team>/<name> [--vcpus N] [--mem-mib N] [--disk-gib N]   stopped only
  machine clone <team>/<name> <new-name>                                   stopped only
  machine delete <team>/<name>
  machine share <team>/<name> <email> --role viewer|editor|owner
  machine unshare <team>/<name> <email>
  machine accounts <team>/<name>        account status, including required re-provisioning
  machine reprovision-accounts <team>/<name>
                                        owner-only; requires a stopped machine; rewrites
                                        unprivileged accounts and starts the guest

PROVIDERS (availability on a machine, as the signed-in person)
  provider list <team>/<machine>

THREADS (the machine's agent; a thread is named by its id)
  thread new <team>/<machine> '<task>' [--mode auto|ask] [--workdir DIR] [--verify CMD]
             [--provider ID] [--model NAME] [--budget TOKENS] [--title T] [--attach]
                                        start the agent; prints the thread id. In `ask`
                                        (the default) every change but a task update waits
                                        for a person; in
                                        `auto` work inside the machine runs and anything
                                        that leaves it waits. --verify is a command that
                                        must pass before the agent is done. --provider selects
                                        its runtime; --model selects a managed model route.
                                        A provider change requires a new thread.
  thread list <team>/<machine>
  thread show <id>
  watch <id> [--after SEQ]              print journal events and follow until interrupted
  thread attach <id> [--follow]         print the thread and follow its turn (--follow: keep
                                        following later turns)
  thread send <id> '<message>' [--attach]
  thread calls <id>                     tool calls, with the ids approve and deny take
  thread approve <id> <call> [--attach]  prints a link: a person approves in a browser
  thread deny <id> <call> [--attach]     works from the CLI: it only reduces authority
  thread mode <id> auto|ask              auto needs the console
  thread budget <id> <tokens>|none
  thread cancel <id>

TASKS (a machine's task graph; a task is ready when nothing it waits on is open)
  task list <team>[/<machine>] [--ready | --all] [--json]
                                        a team's list covers every machine you hold a role on,
                                        with tasks closed in the last 7 days; --all (one
                                        machine only) shows every closed task
  task show <team>/<machine> <id> [--json]
                                        detail, what it waits on, its claim and its history
  task add <team>/<machine> '<title>' [--detail TEXT] [--blocked-by 3,4] [--parent 2]
  task close <team>/<machine> <id> done|dropped '<note>'
                                        the note says what verified it, or why it was dropped;
                                        a closed task stays closed
  task release <team>/<machine> <id>    let go of a stopped or stuck thread's claim
  task start <team>/<machine> <id> [--mode ask|auto] [--message TEXT] [--attach]
                                        start a thread that holds the task from its first
                                        moment; prints the thread id

HEARTBOXES (standalone disposable workspaces; operator-prepared clean images)
  heartbox create <team> --repo PATH [--id UUID] [--json]
  heartbox list [--json]
  heartbox exec <id> [--id UUID] [--timeout SECONDS] -- <argv...>
  heartbox status <id> [--command UUID] [--json]
  heartbox cancel <id> <operation>
  heartbox output <id> <operation> [--stream stdout|stderr] [--offset 0] [--limit 65536]
  heartbox read <id> <relative-path> [--id UUID]
  heartbox write <id> <relative-path> --file LOCAL_PATH [--id UUID]
  heartbox diff|collect <id> [--id UUID]
  heartbox artifact <id> <artifact> --output NEW_PATH
  heartbox review <session> --path FILE [--path FILE] [--id REVIEW]
  heartbox review <session> --review REVIEW
  heartbox export <session> <review> --output DEST [--id EXPORT] [--replace]
                                        --path FILE exports its after-image; --side before selects the seed
  heartbox undo-export <export>
  heartbox import <session> <review> --project NAME [--id PUBLICATION]
  heartbox undo <session> <publication> [--id REVERSE]
  heartbox publication|cancel-publication|reconcile <session> <publication>
  heartbox destroy <id> [--discard-uncollected-changes]
  heartbox mcp                         compact JSONL stdio tools using this login
                                        effects print IDs before waiting; --wait-secs N
                                        bounds the client wait, not server work

FLEETS (disposable workers; Hearth verifies and merges proposals sequentially)
  fleet list <thread-uuid> [--json]
  fleet show <fleet-uuid> [--json]
  fleet create <thread-uuid> --repo /absolute/repo --target refs/heads/main --verify SCRIPT
               [--parallel 2] [--attempts 2] [--timeout 3600]
  fleet enqueue <fleet-uuid> <task-number> --paths src/file,other/directory
  fleet complete <fleet-uuid>          seal a fully integrated fleet against further enqueues
  fleet cancel <fleet-uuid>            request cancellation; cleanup remains separately observed
  fleet retain <fleet-uuid> <attempt-uuid> --resource ID --hours N
               --discard-uncollected-changes
                                        authorize deletion after 1..168 hours; diagnostic records remain

RULES (a team's approval rules, on top of each thread's mode; deny beats ask beats allow)
  rules list <team> [--json]            any member; shows why a call waited or was refused
  rules add <team> deny|ask|allow <tool> [--command 'git push'] --reason '<why>'
                                        team admins; --command (bash only) matches commands
                                        that begin with these words. deny refuses in every
                                        mode, ask holds even in auto, allow skips the wait in
                                        ask; an outside tool always waits. A rule guards
                                        against mistakes: a script, a variable or another
                                        interpreter can still run what it names
  rules remove <team> <id>              team admins; stops applying at each thread's next call

ROUTINES (scheduled prompts; each firing starts a fresh thread)
  routine list <team>/<machine>
  routine add <team>/<machine> <name> '<schedule>' '<task>' [--zone TZ] [--mode auto|ask]
              [--workdir DIR] [--verify CMD] [--provider ID] [--model NAME] [--budget TOKENS] [--teammate H]
                                        the schedule is cron (minute hour day month weekday,
                                        e.g. '0 9 * * 1-5') or @hourly/@daily/@weekly, in
                                        --zone (default UTC); firings run as you
  routine edit <id> [--schedule S] [--message M] [--zone TZ] [--name N] [--mode ...]
               [--provider ID] [--model NAME]
                                        changing what it does makes it run as you
  routine pause <id>
  routine resume <id>                   resuming makes it run as you
  routine run <id> [--attach]           fire it now, as you
  routine firings <id>                  when it fired, what happened, and the threads
  routine rm <id>

INBOX (what needs you: approvals, failures, finished asks, paused routines)
  inbox [--all]                         unread notifications (--all: read ones too)
  inbox read [ID...]                    mark these read, or all of them

TEAMMATES (named agents: a home machine, a brief, an inbox; each thread acts as whoever asked)
  teammate list <team>
  teammate add <team>/<machine> <handle> --brief '<what it is for>' [--name N] [--mode auto|ask]
              [--workdir DIR] [--verify CMD] [--provider ID] [--model NAME] [--budget TOKENS]
                                        the machine becomes its home (one teammate per machine)
  teammate show <team> <handle>         its status, inbox and recent work
  teammate edit <team> <handle> [--brief B] [--name N] [--mode ...]
                [--provider ID] [--model NAME]
  teammate ask <team> <handle> '<message>' [--title T] [--attach]
                                        starts now if it is free; otherwise waits its turn
  teammate cancel <team> <handle> <ask> take back an ask that has not started
  teammate rm <team> <handle>           its machine, threads and history stay

EVALS (cases rebuilt from your team's threads; a run compares a candidate with the baseline)
  eval suites <team>
  eval suite <team> <name>              create an empty suite
  eval cases <team> <suite>             its dev cases you may view; held-out ones are counted
  eval add <team> <suite> <case.json>   its tested replies must prove its grader
  eval rm <team> <suite> <case>
  eval run <team> <suite> --mode improve|hold|trim --budget TOKENS [--candidate FILE.json]
           [--model NAME] [--repeats 3] [--wait]
                                        --wait follows it and exits 1 unless it passes; trim
                                        holds the pass rate and needs smaller tools
  eval show <team> <suite> <run>
  eval verdict <team> <suite> --candidate DIGEST --model NAME [--grading DIGEST] [--save FILE]
                                        the passing run that still holds, if any; --save
                                        writes it as JSON, the record a prompt change commits;
                                        --grading for a candidate with grade_as
  eval recheck <team> <suite> [--dry-run]
                                        run again each verdict a model change left stale

SSH (short-lived certificates; nothing to copy onto machines)
  ssh <team>/<name> [-- command...]     ssh in as yourself with a fresh 5-minute certificate
  config ssh [--install]                write an ssh config so plain `ssh <name>.<team>.hearth`,
                                        scp and VS Code Remote-SSH work; --install adds an
                                        Include line to the top of ~/.ssh/config (backup kept)
  cert <name>.<team>.hearth             fetch a certificate (ssh config `Match exec` hook)
  proxy <name>.<team>.hearth            ssh ProxyCommand used by the above

WARFARE (one Secure Enclave key per Mac; sync public keys across devices)
  warfare init --device <name>         create this Mac's key, register it, and enable it for SSH
  warfare list                         list your devices and revoked keys
  warfare sync [--github]               cache public keys; --github reconciles keys using gh
  warfare revoke <id>                   stop new Hearth certificates for this device key
  warfare agent                        run the native SSH agent in the foreground

The session is kept in $XDG_CONFIG_HOME/hearth/session.json (or
~/.config/hearth/session.json), readable only by you. Exit status is 0 on
success and 1 on any error, with the reason on stderr.
";

#[tokio::main(flavor = "current_thread")]
async fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    match run(args).await {
        Ok(()) => ExitCode::SUCCESS,
        Err(err) => {
            errln!("hearth: {err}");
            ExitCode::FAILURE
        }
    }
}

pub type Result<T> = std::result::Result<T, String>;

pub(crate) fn take_flag(args: &mut Vec<String>, name: &str) -> Result<Option<String>> {
    let Some(i) = args.iter().position(|a| a == name) else {
        return Ok(None);
    };
    if i + 1 >= args.len() {
        return Err(format!("{name} needs a value"));
    }
    let value = args.remove(i + 1);
    args.remove(i);
    Ok(Some(value))
}

pub(crate) fn take_switch(args: &mut Vec<String>, name: &str) -> bool {
    match args.iter().position(|a| a == name) {
        Some(i) => {
            args.remove(i);
            true
        }
        None => false,
    }
}

pub(crate) fn take_num(args: &mut Vec<String>, name: &str) -> Result<Option<u64>> {
    take_flag(args, name)?
        .map(|v| {
            v.parse()
                .map_err(|_| format!("{name} expects a number, got {v:?}"))
        })
        .transpose()
}

pub(crate) fn positional(args: &mut Vec<String>, what: &str) -> Result<String> {
    if args.is_empty() || args[0].starts_with("--") {
        return Err(format!("missing {what} (see hearth --help)"));
    }
    Ok(args.remove(0))
}

pub(crate) fn done(args: &[String]) -> Result<()> {
    match args.first() {
        None => Ok(()),
        Some(extra) => Err(format!("unexpected argument {extra:?} (see hearth --help)")),
    }
}

/// `team/machine`.
pub(crate) fn machine_ref(value: &str) -> Result<(String, String)> {
    match value.split_once('/') {
        Some((team, name)) if !team.is_empty() && !name.is_empty() && !name.contains('/') => {
            Ok((team.to_string(), name.to_string()))
        }
        _ => Err(format!("{value:?} is not <team>/<machine>")),
    }
}

async fn run(mut args: Vec<String>) -> Result<()> {
    if args.is_empty()
        || args
            .iter()
            .take_while(|a| a.as_str() != "--")
            .any(|a| a == "--help" || a == "-h")
    {
        out!("{HELP}");
        return Ok(());
    }
    let group = args.remove(0);
    match group.as_str() {
        "chatgpt" => {
            let action = positional(&mut args, "<connect|status|disconnect>")?;
            match action.as_str() {
                "connect" => {
                    let no_browser = take_switch(&mut args, "--no-browser");
                    done(&args)?;
                    chatgpt::connect(&Session::load()?, no_browser).await
                }
                "status" | "disconnect" => {
                    done(&args)?;
                    let method = if action == "status" {
                        reqwest::Method::GET
                    } else {
                        reqwest::Method::DELETE
                    };
                    let result = Session::load()?
                        .request(method, "/api/v1/me/chatgpt-plan", None)
                        .await?;
                    print_json(&result);
                    Ok(())
                }
                _ => Err("expected chatgpt connect, status, or disconnect".into()),
            }
        }
        "login" => {
            let server = take_flag(&mut args, "--server")?.ok_or("missing --server <url>")?;
            let no_browser = take_switch(&mut args, "--no-browser");
            done(&args)?;
            let session = login::login(&server, no_browser).await?;
            session.save()?;
            outln!(
                "Signed in as {} until {}.",
                session.email.as_deref().unwrap_or("(no email)"),
                session.expires_at_unix
            );
            Ok(())
        }
        "logout" => {
            done(&args)?;
            let session = Session::load()?;
            let result = session
                .request(reqwest::Method::POST, "/auth/logout", None)
                .await;
            Session::forget()?;
            result.map(|_| outln!("Signed out."))
        }
        "whoami" => {
            done(&args)?;
            let me = Session::load()?
                .request(reqwest::Method::GET, "/api/v1/me", None)
                .await?;
            print_json(&me);
            Ok(())
        }
        "ssh" => {
            let target = positional(&mut args, "<team>/<machine>")?;
            let command = match args.iter().position(|a| a == "--") {
                Some(i) => args.split_off(i).into_iter().skip(1).collect(),
                None => std::mem::take(&mut args),
            };
            done(&args)?;
            sshcmd::ssh(&target, &command).await
        }
        "cert" => {
            let target = positional(&mut args, "<machine>.<team>.hearth")?;
            done(&args)?;
            sshcmd::cert(&target).await
        }
        "proxy" => {
            let target = positional(&mut args, "<machine>.<team>.hearth")?;
            done(&args)?;
            sshcmd::proxy(&target).await
        }
        "config" => {
            let what = positional(&mut args, "what to configure (ssh)")?;
            let install = take_switch(&mut args, "--install");
            done(&args)?;
            if what != "ssh" {
                return Err(format!("unknown config target {what:?}; only `ssh`"));
            }
            outln!("{}", sshcmd::config(install).await?);
            Ok(())
        }
        "team" => team(args).await,
        "machine" => machine(args).await,
        "app" => apps::app(args).await,
        "thread" => threads::thread(args).await,
        "watch" => watch::watch(args).await,
        "provider" => providers::provider(args).await,
        "warfare" => warfare::run(args).await,
        "routine" => routines::routine(args).await,
        "task" => tasks::task(args).await,
        "fleet" => fleet::fleet(args).await,
        "heartbox" => heartbox::run(args).await,
        "teammate" => teammates::teammate(args).await,
        "rules" => rules::rules(args).await,
        "eval" => evals::eval(args).await,
        "inbox" => inbox(args).await,
        other => Err(format!("unknown command {other:?} (see hearth --help)")),
    }
}

/// `hearth inbox [--all]`, `hearth inbox read [ID...]`: notifications.
async fn inbox(mut args: Vec<String>) -> Result<()> {
    let session = Session::load()?;
    if args.first().map(String::as_str) == Some("read") {
        args.remove(0);
        let ids: Vec<i64> = args
            .iter()
            .map(|a| {
                a.parse()
                    .map_err(|_| format!("{a:?} is not a notification id"))
            })
            .collect::<Result<_>>()?;
        let body = if ids.is_empty() {
            serde_json::json!({})
        } else {
            serde_json::json!({"ids": ids})
        };
        let r = session
            .request(
                reqwest::Method::POST,
                "/api/v1/me/notifications/read",
                Some(body),
            )
            .await?;
        outln!("marked {} read", r["read"]);
        return Ok(());
    }
    let all = take_switch(&mut args, "--all");
    done(&args)?;
    let r = session
        .request(
            reqwest::Method::GET,
            &format!(
                "/api/v1/me/notifications{}",
                if all { "?all=true" } else { "" }
            ),
            None,
        )
        .await?;
    outln!("{} unread", r["unread"]);
    for n in r["items"].as_array().into_iter().flatten() {
        outln!(
            "{:>6} {:<14} {}{}",
            n["id"],
            s(n, "kind"),
            s(n, "title"),
            if n["read_at_unix"].is_null() {
                ""
            } else {
                " (read)"
            }
        );
        if let Some(thread) = n["thread"].as_str() {
            outln!("       thread {thread}");
        }
    }
    Ok(())
}

async fn team(mut args: Vec<String>) -> Result<()> {
    let session = Session::load()?;
    let command = positional(&mut args, "team command")?;
    match command.as_str() {
        "list" => {
            done(&args)?;
            let teams = session
                .request(reqwest::Method::GET, "/api/v1/teams", None)
                .await?;
            outln!("{:<24} {:<8} NAME", "TEAM", "ROLE");
            for t in teams.as_array().into_iter().flatten() {
                outln!("{:<24} {:<8} {}", s(t, "slug"), s(t, "role"), s(t, "name"));
            }
            Ok(())
        }
        "create" => {
            let slug = positional(&mut args, "team slug")?;
            let name = positional(&mut args, "team name")?;
            done(&args)?;
            let team = session
                .request(
                    reqwest::Method::POST,
                    "/api/v1/teams",
                    Some(json!({"slug": slug, "name": name})),
                )
                .await?;
            outln!("created team {}", s(&team, "slug"));
            Ok(())
        }
        "add" => {
            let team = positional(&mut args, "team")?;
            let email = positional(&mut args, "email")?;
            let role = take_flag(&mut args, "--role")?.unwrap_or_else(|| "member".into());
            done(&args)?;
            session
                .request(
                    reqwest::Method::POST,
                    &format!("/api/v1/teams/{}/members", seg(&team)),
                    Some(json!({"email": email, "role": role})),
                )
                .await?;
            outln!("{email} is now {role} of {team}");
            Ok(())
        }
        "audit" => {
            let team = positional(&mut args, "team")?;
            let limit = take_num(&mut args, "--limit")?.unwrap_or(100);
            done(&args)?;
            let rows = session
                .request(
                    reqwest::Method::GET,
                    &format!("/api/v1/teams/{}/audit?limit={limit}", seg(&team)),
                    None,
                )
                .await?;
            for r in rows["rows"].as_array().into_iter().flatten() {
                outln!(
                    "{:>12}  {:<8} {:<26} {:<16} {:<16} {}",
                    r["at_unix"],
                    s(r, "outcome"),
                    r["actor_email"]
                        .as_str()
                        .unwrap_or(r["actor_kind"].as_str().unwrap_or("")),
                    s(r, "action"),
                    r["machine"].as_str().unwrap_or("-"),
                    r["detail"]
                );
            }
            Ok(())
        }
        other => Err(format!("unknown team command {other:?}")),
    }
}

async fn machine(mut args: Vec<String>) -> Result<()> {
    let session = Session::load()?;
    let command = positional(&mut args, "machine command")?;
    if command == "list" {
        let team = positional(&mut args, "team")?;
        done(&args)?;
        let machines = session
            .request(
                reqwest::Method::GET,
                &format!("/api/v1/teams/{}/machines", seg(&team)),
                None,
            )
            .await?;
        outln!(
            "{:<20} {:<9} {:<15} {:>4} {:>7} {:>6}  IMAGE",
            "NAME",
            "STATE",
            "ADDRESS",
            "CPU",
            "MEM",
            "DISK"
        );
        for m in machines.as_array().into_iter().flatten() {
            outln!(
                "{:<20} {:<9} {:<15} {:>4} {:>5}Mi {:>4}Gi  {}",
                s(m, "name"),
                s(m, "state"),
                m["guest_ip"].as_str().unwrap_or("-"),
                m["vcpus"],
                m["mem_mib"],
                m["disk_gib"],
                s(m, "image")
            );
        }
        return Ok(());
    }

    let (team, name) = machine_ref(&positional(&mut args, "<team>/<machine>")?)?;
    let base = format!("/api/v1/teams/{}/machines", seg(&team));
    let this = format!("{base}/{}", seg(&name));
    let reply = match command.as_str() {
        "create" => {
            let image = take_flag(&mut args, "--image")?.ok_or("missing --image")?;
            let mut body = json!({"name": name, "image": image});
            for (flag, key) in [
                ("--vcpus", "vcpus"),
                ("--mem-mib", "mem_mib"),
                ("--disk-gib", "disk_gib"),
            ] {
                if let Some(v) = take_num(&mut args, flag)? {
                    body[key] = json!(v);
                }
            }
            done(&args)?;
            session
                .request(reqwest::Method::POST, &base, Some(body))
                .await?
        }
        "show" => {
            done(&args)?;
            session.request(reqwest::Method::GET, &this, None).await?
        }
        "start" | "stop" => {
            done(&args)?;
            session
                .request(reqwest::Method::POST, &format!("{this}/{command}"), None)
                .await?
        }
        "resize" => {
            let mut body = json!({});
            for (flag, key) in [
                ("--vcpus", "vcpus"),
                ("--mem-mib", "mem_mib"),
                ("--disk-gib", "disk_gib"),
            ] {
                if let Some(v) = take_num(&mut args, flag)? {
                    body[key] = json!(v);
                }
            }
            done(&args)?;
            session
                .request(reqwest::Method::POST, &format!("{this}/resize"), Some(body))
                .await?
        }
        "clone" => {
            let new_name = positional(&mut args, "new machine name")?;
            done(&args)?;
            session
                .request(
                    reqwest::Method::POST,
                    &format!("{this}/clone"),
                    Some(json!({"name": new_name})),
                )
                .await?
        }
        "delete" => {
            done(&args)?;
            session
                .request(reqwest::Method::DELETE, &this, None)
                .await?;
            outln!("deleted {team}/{name}");
            return Ok(());
        }
        "share" => {
            let email = positional(&mut args, "email")?;
            let role =
                take_flag(&mut args, "--role")?.ok_or("missing --role viewer|editor|owner")?;
            done(&args)?;
            session
                .request(
                    reqwest::Method::PUT,
                    &format!("{this}/grants/{}", seg(&email)),
                    Some(json!({"role": role})),
                )
                .await?;
            outln!("{email} is now {role} of {team}/{name}");
            return Ok(());
        }
        "unshare" => {
            let email = positional(&mut args, "email")?;
            done(&args)?;
            session
                .request(
                    reqwest::Method::DELETE,
                    &format!("{this}/grants/{}", seg(&email)),
                    None,
                )
                .await?;
            outln!("{email} no longer has access to {team}/{name}");
            return Ok(());
        }
        "accounts" => {
            done(&args)?;
            session
                .request(reqwest::Method::GET, &format!("{this}/accounts"), None)
                .await?
        }
        "reprovision-accounts" => {
            done(&args)?;
            session
                .request(
                    reqwest::Method::POST,
                    &format!("{this}/accounts/reprovision"),
                    None,
                )
                .await?
        }
        other => return Err(format!("unknown machine command {other:?}")),
    };
    print_json(&reply);
    Ok(())
}

/// A string field, or empty.
pub(crate) fn s<'a>(value: &'a Value, key: &str) -> &'a str {
    value.get(key).and_then(Value::as_str).unwrap_or("")
}

/// One URL path segment, percent-encoded.
pub(crate) fn seg(value: &str) -> String {
    url::form_urlencoded::byte_serialize(value.as_bytes())
        .collect::<String>()
        .replace('+', "%20")
}

pub(crate) fn print_json(value: &Value) {
    println!("{}", output::json(value));
}
