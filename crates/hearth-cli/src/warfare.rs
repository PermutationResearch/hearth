//! Warfare synchronizes device public keys. The native helper alone can sign.
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::session::{Session, config_dir, private_dir, write_private};
use crate::{Result, done, positional, print_json, take_flag, take_switch};

const API: &str = "/api/v1/me/warfare/keys";

#[derive(Deserialize, Serialize)]
struct LocalKey {
    public_key: String,
}

pub struct Identity {
    pub public_key: String,
    pub public_file: PathBuf,
    pub socket: PathBuf,
}

fn directory() -> Result<PathBuf> {
    Ok(config_dir()?.join("warfare"))
}

fn helper() -> Result<PathBuf> {
    if !cfg!(target_os = "macos") {
        return Err("Warfare signing requires a Mac with a Secure Enclave".into());
    }
    let path = std::env::current_exe()
        .map_err(|e| e.to_string())?
        .with_file_name("hearth-warfare");
    if !path.is_file() {
        return Err(format!(
            "Warfare helper missing: {}. Build scripts/build-warfare.sh and install hearth-warfare beside hearth",
            path.display()
        ));
    }
    Ok(path)
}

fn native_key(command: &str) -> Result<LocalKey> {
    let out = Command::new(helper()?)
        .arg(command)
        .output()
        .map_err(|e| format!("Warfare: {e}"))?;
    if !out.status.success() {
        return Err(format!(
            "Warfare {command}: {}",
            String::from_utf8_lossy(&out.stderr).trim()
        ));
    }
    let key: LocalKey =
        serde_json::from_slice(&out.stdout).map_err(|e| format!("Warfare helper reply: {e}"))?;
    key_material(&key.public_key)?;
    Ok(key)
}

fn key_material(line: &str) -> Result<&str> {
    let mut fields = line.split_whitespace();
    if line.chars().any(char::is_control) || fields.next() != Some("ecdsa-sha2-nistp256") {
        return Err("Warfare expects a single P-256 OpenSSH public key".into());
    }
    fields
        .next()
        .ok_or_else(|| "missing public-key material".into())
}

/// An existing opt-in is never silently replaced by a disk private key. A copied
/// local manifest cannot make another Mac use the original Mac's key.
pub fn identity() -> Result<Option<Identity>> {
    let dir = directory()?;
    let text = match std::fs::read(dir.join("local.json")) {
        Ok(text) => text,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(format!("Warfare local identity: {e}")),
    };
    let expected: LocalKey =
        serde_json::from_slice(&text).map_err(|e| format!("Warfare local identity: {e}"))?;
    let actual = native_key("public-key")?;
    if key_material(&expected.public_key)? != key_material(&actual.public_key)? {
        return Err("Warfare identity belongs to another key or Mac; run `hearth warfare init --device <name>` on this Mac".into());
    }
    let public_file = dir.join("device.pub");
    let public_text = format!("{}\n", actual.public_key);
    if std::fs::read_to_string(&public_file).ok().as_deref() != Some(&public_text) {
        write_private(&public_file, &public_text)?;
    }
    let socket = dir.join("agent.sock");
    ensure_agent(&socket)?;
    Ok(Some(Identity {
        public_key: actual.public_key,
        public_file,
        socket,
    }))
}

fn ensure_agent(socket: &Path) -> Result<()> {
    use std::os::unix::net::UnixStream;
    if UnixStream::connect(socket).is_ok() {
        return Ok(());
    }
    let dir = socket.parent().ok_or("agent socket has no parent")?;
    private_dir(dir)?;
    // The native helper validates ownership/permissions and refuses an existing
    // socket. Concurrent starts can converge on the first process to bind it.
    let log = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(dir.join("agent.log"))
        .map_err(|e| format!("Warfare agent log: {e}"))?;
    let mut child = Command::new(helper()?)
        .args(["agent", "--socket"])
        .arg(socket)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(log)
        .spawn()
        .map_err(|e| format!("Warfare agent: {e}"))?;
    for _ in 0..50 {
        if UnixStream::connect(socket).is_ok() {
            // Reap when this CLI lives on; exec/exit otherwise reparents it.
            std::thread::spawn(move || {
                let _ = child.wait();
            });
            return Ok(());
        }
        if child.try_wait().map_err(|e| e.to_string())?.is_some() {
            // Another CLI may have won the bind race.
            if UnixStream::connect(socket).is_ok() {
                return Ok(());
            }
            return Err(format!(
                "Warfare agent did not start; see {}. If the socket is stale, remove it only after confirming no agent is running",
                dir.join("agent.log").display()
            ));
        }
        std::thread::sleep(std::time::Duration::from_millis(20));
    }
    let _ = child.kill();
    let _ = child.wait();
    Err("Warfare agent startup timed out".into())
}

pub async fn run(mut args: Vec<String>) -> Result<()> {
    let command = positional(
        &mut args,
        "warfare command (init, list, sync, revoke, agent)",
    )?;
    match command.as_str() {
        "init" => {
            let device_name = take_flag(&mut args, "--device")?.ok_or("missing --device <name>")?;
            done(&args)?;
            if device_name.trim().is_empty()
                || device_name.chars().count() > 100
                || device_name.chars().any(char::is_control)
            {
                return Err(
                    "device name must be 1–100 characters without control characters".into(),
                );
            }
            let session = Session::load()?;
            let key = native_key("init")?;
            let record = session
                .request(
                    reqwest::Method::POST,
                    API,
                    Some(json!({"device_name": device_name, "public_key": key.public_key})),
                )
                .await?;
            write_private(
                &directory()?.join("local.json"),
                &serde_json::to_string(&key).map_err(|e| e.to_string())?,
            )?;
            // Generate the same config used by plain ssh/scp/Remote-SSH.
            let message = crate::sshcmd::config(false).await?;
            outln!(
                "Warfare registered {} ({})\n{message}",
                record["device_name"],
                record["fingerprint"]
            );
            outln!(
                "Private key stays on this Mac. Run init independently on each Mac, then warfare sync."
            );
            Ok(())
        }
        "agent" => {
            done(&args)?;
            use std::os::unix::process::CommandExt;
            let socket = directory()?.join("agent.sock");
            private_dir(socket.parent().ok_or("agent socket has no parent")?)?;
            Err(format!(
                "Warfare agent: {}",
                Command::new(helper()?)
                    .args(["agent", "--socket"])
                    .arg(socket)
                    .exec()
            ))
        }
        "list" => {
            done(&args)?;
            let keys = Session::load()?
                .request(reqwest::Method::GET, API, None)
                .await?;
            print_json(&keys);
            Ok(())
        }
        "sync" => {
            let github = take_switch(&mut args, "--github");
            done(&args)?;
            let keys = Session::load()?
                .request(reqwest::Method::GET, API, None)
                .await?;
            let rows = keys
                .as_array()
                .ok_or("Warfare registry did not return a key list")?;
            let mut active = Vec::new();
            for row in rows {
                let public = row["public_key"]
                    .as_str()
                    .ok_or("registry key missing public_key")?;
                key_material(public)?;
                if row["revoked_at_unix"].is_null() {
                    active.push(public);
                }
            }
            let dir = directory()?;
            write_private(
                &dir.join("keys.json"),
                &serde_json::to_string_pretty(&keys).map_err(|e| e.to_string())?,
            )?;
            write_private(
                &dir.join("public_keys"),
                &format!(
                    "{}{}",
                    active.join("\n"),
                    if active.is_empty() { "" } else { "\n" }
                ),
            )?;
            if github {
                sync_github(rows)?;
            }
            outln!(
                "Synced {} active public keys to {}. Private keys remain on their Macs.",
                active.len(),
                dir.join("public_keys").display()
            );
            Ok(())
        }
        "revoke" => {
            let id = positional(&mut args, "device key id")?;
            done(&args)?;
            // Encode as one path component rather than accepting caller paths.
            let path = format!("{API}/{}", crate::seg(&id));
            Session::load()?
                .request(reqwest::Method::DELETE, &path, None)
                .await?;
            outln!(
                "Revoked {id} for future Hearth certificates. Issued certificates last up to five minutes; open SSH sessions remain open. Run warfare sync --github to reconcile GitHub keys managed by Warfare."
            );
            Ok(())
        }
        _ => Err(format!("unknown warfare command {command:?}")),
    }
}

fn gh(method: &str, endpoint: &str, body: Option<Value>) -> Result<Value> {
    use std::io::Write;
    let mut command = Command::new("gh");
    command.args(["api", "--method", method, endpoint]);
    if body.is_some() {
        command.args(["--input", "-"]);
    }
    let mut child = command
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|e| format!("GitHub sync needs the signed-in gh CLI: {e}"))?;
    if let Some(body) = body {
        child
            .stdin
            .take()
            .ok_or("gh stdin unavailable")?
            .write_all(body.to_string().as_bytes())
            .map_err(|e| e.to_string())?;
    } else {
        drop(child.stdin.take());
    }
    let out = child.wait_with_output().map_err(|e| e.to_string())?;
    if !out.status.success() {
        return Err(format!(
            "GitHub sync: {}",
            String::from_utf8_lossy(&out.stderr).trim()
        ));
    }
    if out.stdout.is_empty() {
        return Ok(Value::Null);
    }
    serde_json::from_slice(&out.stdout).map_err(|e| format!("GitHub reply: {e}"))
}

fn sync_github(keys: &[Value]) -> Result<()> {
    // Paginate so existing keys beyond the first page are also deduplicated.
    let mut existing = Vec::new();
    for page in 1.. {
        let response = gh("GET", &format!("user/keys?per_page=100&page={page}"), None)?;
        let rows = response
            .as_array()
            .ok_or("GitHub did not return a key list")?;
        existing.extend(rows.iter().cloned());
        if rows.len() < 100 {
            break;
        }
    }
    for key in keys {
        let public = key["public_key"]
            .as_str()
            .ok_or("registry public_key missing")?;
        let material = key_material(public)?;
        // A stable exact title marks keys this integration owns. Never delete
        // keys registered independently, even if their material is identical.
        let title = format!(
            "Hearth Warfare {}",
            key["id"].as_str().ok_or("registry id missing")?
        );
        let matching: Vec<_> = existing
            .iter()
            .filter(|row| row["key"].as_str().and_then(|s| key_material(s).ok()) == Some(material))
            .collect();
        if key["revoked_at_unix"].is_null() {
            if matching.is_empty() {
                gh(
                    "POST",
                    "user/keys",
                    Some(json!({"title": title, "key": public})),
                )?;
            }
        } else {
            for row in matching {
                if row["title"].as_str() == Some(title.as_str()) {
                    let id = row["id"].as_u64().ok_or("GitHub key id missing")?;
                    gh("DELETE", &format!("user/keys/{id}"), None)?;
                }
            }
        }
    }
    Ok(())
}
