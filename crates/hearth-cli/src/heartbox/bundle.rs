//! Export committed HEAD through private metadata; never copy user Git configuration.
use super::api::MAX_SEED_BYTES;
use crate::Result;
use base64::Engine;
use base64::engine::general_purpose::STANDARD;
use std::fs;
use std::os::unix::fs::DirBuilderExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};
use uuid::Uuid;

struct Scratch(PathBuf);
impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}
fn git(directory: &Path) -> Command {
    let mut command = Command::new("git");
    for key in [
        "GIT_DIR",
        "GIT_WORK_TREE",
        "GIT_INDEX_FILE",
        "GIT_COMMON_DIR",
        "GIT_OBJECT_DIRECTORY",
        "GIT_ALTERNATE_OBJECT_DIRECTORIES",
        "GIT_CONFIG_PARAMETERS",
        "GIT_CONFIG_COUNT",
    ] {
        command.env_remove(key);
    }
    command
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .env("GIT_CONFIG_GLOBAL", "/dev/null")
        .env("GIT_CONFIG_SYSTEM", "/dev/null")
        .env("GIT_NO_LAZY_FETCH", "1")
        .args([
            "-c",
            "core.fsmonitor=false",
            "-c",
            "core.hooksPath=/dev/null",
            "-C",
        ])
        .arg(directory);
    command
}
fn checked(command: &mut Command) -> Result<Output> {
    let output = command.output().map_err(|e| format!("git bundle: {e}"))?;
    if !output.status.success() {
        return Err(format!(
            "git bundle: {}",
            String::from_utf8_lossy(&output.stderr).trim()
        ));
    }
    Ok(output)
}
fn read_git(repo: &Path, args: &[&str]) -> Result<String> {
    let output = checked(git(repo).args(args))?;
    String::from_utf8(output.stdout)
        .map(|s| s.trim().to_owned())
        .map_err(|e| format!("git metadata is not UTF-8: {e}"))
}

pub async fn committed_head(repo: PathBuf) -> Result<(String, String)> {
    tokio::task::spawn_blocking(move || export(&repo))
        .await
        .map_err(|e| format!("bundle worker: {e}"))?
}
fn export(repo: &Path) -> Result<(String, String)> {
    let seed = read_git(repo, &["rev-parse", "--verify", "HEAD^{commit}"])?;
    if read_git(repo, &["rev-parse", "--is-shallow-repository"])? == "true" {
        return Err("a shallow repository cannot provide complete committed history".into());
    }
    let common = read_git(
        repo,
        &["rev-parse", "--path-format=absolute", "--git-common-dir"],
    )?;
    let objects = Path::new(&common).join("objects");
    if objects.to_string_lossy().contains(['\n', '\r']) {
        return Err("repository object path cannot contain line breaks".into());
    }
    let scratch =
        Scratch(std::env::temp_dir().join(format!("hearth-heartbox-bundle-{}", Uuid::new_v4())));
    fs::DirBuilder::new()
        .mode(0o700)
        .create(&scratch.0)
        .map_err(|e| format!("bundle scratch: {e}"))?;
    let metadata = scratch.0.join("metadata.git");
    let format = if seed.len() == 64 { "sha256" } else { "sha1" };
    checked(
        git(&scratch.0)
            .args(["init", "--bare", "--quiet", "--initial-branch=seed"])
            .arg(format!("--object-format={format}"))
            .arg(&metadata),
    )?;
    fs::write(
        metadata.join("objects/info/alternates"),
        format!("{}\n", objects.display()),
    )
    .map_err(|e| format!("bundle object reference: {e}"))?;
    checked(git(&metadata).args(["update-ref", "refs/heads/seed", &seed]))?;
    let archive = scratch.0.join("committed.bundle");
    checked(
        git(&metadata)
            .args(["bundle", "create", "--quiet"])
            .arg(&archive)
            .arg("HEAD"),
    )?;
    let length = fs::metadata(&archive)
        .map_err(|e| format!("bundle metadata: {e}"))?
        .len();
    if length > MAX_SEED_BYTES as u64 {
        return Err(format!(
            "committed Git bundle is {length} bytes; maximum is 64 MiB"
        ));
    }
    let bytes = fs::read(&archive).map_err(|e| format!("read committed bundle: {e}"))?;
    Ok((seed, STANDARD.encode(bytes)))
}
