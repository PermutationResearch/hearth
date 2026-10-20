use std::fs::OpenOptions;
use std::io::Write;
use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt};
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};

use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::Result;

/// What `hearth login` leaves behind: the server and a bearer token.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Session {
    pub server: String,
    pub token: String,
    pub expires_at_unix: i64,
    pub email: Option<String>,
}

/// `$XDG_CONFIG_HOME/hearth` or `~/.config/hearth`.
pub fn config_dir() -> Result<PathBuf> {
    let base = std::env::var_os("XDG_CONFIG_HOME")
        .map(PathBuf::from)
        .or_else(|| std::env::var_os("HOME").map(|h| PathBuf::from(h).join(".config")))
        .ok_or("neither XDG_CONFIG_HOME nor HOME is set")?;
    Ok(base.join("hearth"))
}

fn path() -> Result<PathBuf> {
    Ok(config_dir()?.join("session.json"))
}

/// Create `dir` (and parents) with mode 0700.
pub fn private_dir(dir: &std::path::Path) -> Result<()> {
    std::fs::DirBuilder::new()
        .recursive(true)
        .mode(0o700)
        .create(dir)
        .map_err(|e| format!("{}: {e}", dir.display()))
}

/// Replace `path` with `contents`, written 0600 through a temp file.
pub fn write_private(path: &std::path::Path, contents: &str) -> Result<()> {
    static NEXT: AtomicU64 = AtomicU64::new(0);
    let dir = path.parent().expect("path has a parent");
    private_dir(dir)?;
    let tmp = dir.join(format!(
        ".{}.{}.{}.{}.tmp",
        path.file_name().unwrap_or_default().to_string_lossy(),
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_err(|e| e.to_string())?
            .as_nanos(),
        NEXT.fetch_add(1, Ordering::Relaxed),
    ));
    let mut file = OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(&tmp)
        .map_err(|e| format!("{}: {e}", tmp.display()))?;
    let result = file
        .write_all(contents.as_bytes())
        .map_err(|e| e.to_string())
        .and_then(|()| std::fs::rename(&tmp, path).map_err(|e| format!("{}: {e}", path.display())));
    if result.is_err() {
        let _ = std::fs::remove_file(&tmp);
    }
    result
}

pub fn client() -> Result<reqwest::Client> {
    // reqwest is built without a default crypto provider; use ring.
    let _ = rustls::crypto::ring::default_provider().install_default();
    reqwest::Client::builder()
        .user_agent(concat!("hearth/", env!("CARGO_PKG_VERSION")))
        .timeout(std::time::Duration::from_secs(300))
        .build()
        .map_err(|e| format!("http client: {e}"))
}

impl Session {
    pub fn load() -> Result<Session> {
        let path = path()?;
        let text = std::fs::read_to_string(&path)
            .map_err(|_| "not signed in: run `hearth login --server <url>`".to_string())?;
        serde_json::from_str(&text).map_err(|e| format!("{}: {e}", path.display()))
    }

    /// Written with mode 0600 in a 0700 directory: the token is a credential.
    pub fn save(&self) -> Result<()> {
        write_private(
            &path()?,
            &serde_json::to_string_pretty(self).map_err(|e| e.to_string())?,
        )
    }

    pub fn forget() -> Result<()> {
        match std::fs::remove_file(path()?) {
            Ok(()) => Ok(()),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
            Err(e) => Err(e.to_string()),
        }
    }

    /// Call the API; a non-2xx answer becomes the server's error message.
    pub async fn request(
        &self,
        method: reqwest::Method,
        path: &str,
        body: Option<Value>,
    ) -> Result<Value> {
        let url = format!("{}{path}", self.server.trim_end_matches('/'));
        let mut req = client()?.request(method, &url).bearer_auth(&self.token);
        if let Some(body) = body {
            req = req.json(&body);
        }
        let response = req.send().await.map_err(|e| format!("{url}: {e}"))?;
        let status = response.status();
        let text = response.text().await.map_err(|e| e.to_string())?;
        let value: Value = if text.trim().is_empty() {
            Value::Null
        } else {
            serde_json::from_str(&text).unwrap_or(Value::String(text))
        };
        if status.is_success() {
            return Ok(value);
        }
        let message = value
            .get("error")
            .and_then(Value::as_str)
            .map(str::to_string)
            .unwrap_or_else(|| value.to_string());
        Err(format!("{status}: {message}"))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::{Arc, Barrier};

    #[test]
    fn concurrent_private_writes_each_complete_without_partial_content() {
        let dir = std::env::temp_dir().join(format!("hearth-private-write-{}", std::process::id()));
        let target = dir.join("device.pub");
        let barrier = Arc::new(Barrier::new(16));
        let workers: Vec<_> = (0..16)
            .map(|n| {
                let target = target.clone();
                let barrier = barrier.clone();
                std::thread::spawn(move || {
                    let text = format!("writer-{n}\n").repeat(1024);
                    barrier.wait();
                    for _ in 0..10 {
                        write_private(&target, &text)?;
                    }
                    Ok::<_, String>(())
                })
            })
            .collect();
        let results: Vec<_> = workers.into_iter().map(|w| w.join().unwrap()).collect();
        let content = std::fs::read_to_string(&target).unwrap_or_default();
        let _ = std::fs::remove_dir_all(&dir);
        assert!(
            results.iter().all(Result::is_ok),
            "each writer must complete: {results:?}"
        );
        assert!(
            (0..16).any(|n| content == format!("writer-{n}\n").repeat(1024)),
            "readers must see one complete version"
        );
    }
}
