//! The control plane's own mirror of each grant's upstream. Guests have no
//! outbound network, so fetching happens here. A fetch only adds objects and
//! writes refs under `refs/upstream/`; retrying one is safe.
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::time::Duration;

use sha2::{Digest, Sha256};
use tokio::io::AsyncReadExt;
use uuid::Uuid;

use super::{UpstreamRef, UpstreamUrl, object_id};
use crate::{Error, Result};

/// The largest bundle one home-machine transfer carries (the person-bound
/// executor's input bound, and fleet's quarantine import bound).
pub const MAX_BUNDLE_BYTES: usize = 64 * 1024 * 1024;
const MAX_GIT_OUTPUT: usize = 64 * 1024 * 1024;
const LOCAL_GIT_TIMEOUT: Duration = Duration::from_secs(120);

/// An upstream change ready for delivery: `git bundle` bytes and their digest.
#[derive(Debug)]
pub struct Bundle {
    pub bytes: Vec<u8>,
    pub sha256: String,
}

#[derive(Debug)]
pub struct Fetcher {
    root: PathBuf,
    hosts: Vec<String>,
    max_mirror_bytes: u64,
    timeout: Duration,
    /// Test-only: allowlisted https URLs served from local repositories.
    local: Vec<(String, PathBuf)>,
}

impl Fetcher {
    pub fn new(
        root: PathBuf,
        hosts: Vec<String>,
        max_mirror_bytes: u64,
        timeout: Duration,
    ) -> Self {
        Self {
            root,
            hosts,
            max_mirror_bytes,
            timeout,
            local: Vec::new(),
        }
    }

    /// A fetcher whose allowlisted https URLs are served from local
    /// repositories, so tests exercise the production fetch path. Never built
    /// from configuration.
    #[doc(hidden)]
    pub fn with_local_upstreams(
        root: PathBuf,
        hosts: Vec<String>,
        max_mirror_bytes: u64,
        local: Vec<(String, PathBuf)>,
    ) -> Self {
        Self {
            root,
            hosts,
            max_mirror_bytes,
            timeout: LOCAL_GIT_TIMEOUT,
            local,
        }
    }

    pub fn hosts(&self) -> &[String] {
        &self.hosts
    }

    /// Fetch the grant's upstream ref into its mirror and return the commit
    /// it names (the highest matching tag for a pattern). Moves no branch
    /// anywhere: only `refs/upstream/` in the control plane's mirror.
    pub async fn fetch(&self, grant: Uuid, url: &str, upstream_ref: &str) -> Result<String> {
        let url = UpstreamUrl::parse(url, &self.hosts)?;
        let upstream_ref = UpstreamRef::parse(upstream_ref)?;
        let mirror = self.mirror(grant);
        self.init(&mirror).await?;
        let source = upstream_ref.as_str();
        let local = format!(
            "refs/upstream/{}",
            source.strip_prefix("refs/").unwrap_or(source)
        );
        self.git(
            &mirror,
            &[
                "fetch",
                "--no-tags",
                "--no-recurse-submodules",
                "--no-write-fetch-head",
                "--prune",
                "--end-of-options",
                url.as_str(),
                &format!("+{source}:{local}"),
            ],
            self.timeout,
            Some(url.as_str()),
        )
        .await?;
        let bytes = {
            let mirror = mirror.clone();
            tokio::task::spawn_blocking(move || dir_bytes(&mirror))
                .await
                .map_err(|e| Error::Internal(format!("mirror size: {e}")))??
        };
        if bytes > self.max_mirror_bytes {
            return Err(Error::Invalid(format!(
                "the upstream mirror holds {bytes} bytes, over its {} byte bound",
                self.max_mirror_bytes
            )));
        }
        let name = match upstream_ref {
            UpstreamRef::Branch(_) | UpstreamRef::Tag(_) => local,
            UpstreamRef::TagPattern(_) => {
                let highest = self
                    .git(
                        &mirror,
                        &[
                            "for-each-ref",
                            "--sort=-version:refname",
                            "--count=1",
                            "--format=%(refname)",
                            &local,
                        ],
                        LOCAL_GIT_TIMEOUT,
                        None,
                    )
                    .await?;
                let highest = highest.trim();
                if highest.is_empty() {
                    return Err(Error::NotFound(format!("no upstream tag matches {source}")));
                }
                highest.to_owned()
            }
        };
        let commit = self
            .git(
                &mirror,
                &[
                    "rev-parse",
                    "--verify",
                    "--end-of-options",
                    &format!("{name}^{{commit}}"),
                ],
                LOCAL_GIT_TIMEOUT,
                None,
            )
            .await?;
        let commit = commit.trim().to_owned();
        object_id(&commit)?;
        self.refuse_unsupported(&mirror, &commit).await?;
        Ok(commit)
    }

    /// A bundle carrying `commit` and its history after `basis` (all of it
    /// without a basis). The basis must still be in the upstream's history.
    pub async fn bundle(&self, grant: Uuid, commit: &str, basis: Option<&str>) -> Result<Bundle> {
        object_id(commit)?;
        let mirror = self.mirror(grant);
        if let Some(basis) = basis {
            object_id(basis)?;
            if basis == commit {
                return Err(Error::Invalid(
                    "the upstream commit is the basis; nothing to deliver".into(),
                ));
            }
            let output = self
                .git_output(
                    &mirror,
                    &[
                        "merge-base",
                        "--is-ancestor",
                        "--end-of-options",
                        basis,
                        commit,
                    ],
                    LOCAL_GIT_TIMEOUT,
                    None,
                )
                .await?;
            match output.status.code() {
                Some(0) => {}
                Some(1) => return Err(Error::Conflict(
                    "the upstream's history no longer contains the grant's basis (rewritten?); a person must record a new basis".into(),
                )),
                _ => return Err(git_failure("merge-base", &output)),
            }
        }
        let name = format!("refs/hearth/bundle/{commit}");
        self.git(
            &mirror,
            &["update-ref", &name, commit],
            LOCAL_GIT_TIMEOUT,
            None,
        )
        .await?;
        let dir = mirror.join("hearth-bundles");
        tokio::fs::create_dir_all(&dir).await?;
        let file = dir.join(format!("{}.bundle", Uuid::new_v4().simple()));
        let file_arg = file.to_string_lossy().into_owned();
        let exclude = basis.map(|b| format!("^{b}"));
        let mut args = vec!["bundle", "create", file_arg.as_str(), name.as_str()];
        if let Some(exclude) = &exclude {
            args.push(exclude);
        }
        let created = self.git(&mirror, &args, self.timeout, None).await;
        let _ = self
            .git(
                &mirror,
                &["update-ref", "-d", &name],
                LOCAL_GIT_TIMEOUT,
                None,
            )
            .await;
        let read = match created {
            Ok(_) => {
                async {
                    let input = tokio::fs::File::open(&file).await?;
                    let mut bytes = Vec::new();
                    input
                        .take(MAX_BUNDLE_BYTES as u64 + 1)
                        .read_to_end(&mut bytes)
                        .await?;
                    Ok::<_, Error>(bytes)
                }
                .await
            }
            Err(error) => Err(error),
        };
        let _ = tokio::fs::remove_file(&file).await;
        let bytes = read?;
        if bytes.is_empty() {
            return Err(Error::Invalid(format!(
                "the upstream change is empty; one delivery carries 1..={MAX_BUNDLE_BYTES} bytes"
            )));
        }
        if bytes.len() > MAX_BUNDLE_BYTES {
            return Err(Error::Invalid(format!(
                "the upstream change exceeds {MAX_BUNDLE_BYTES} bytes (record a newer basis)"
            )));
        }
        let sha256 = format!("{:x}", Sha256::digest(&bytes));
        Ok(Bundle { bytes, sha256 })
    }

    fn mirror(&self, grant: Uuid) -> PathBuf {
        self.root.join(format!("{}.git", grant.simple()))
    }

    async fn init(&self, mirror: &Path) -> Result<()> {
        if mirror.join("HEAD").is_file() {
            return Ok(());
        }
        tokio::fs::create_dir_all(&self.root).await?;
        self.git(
            mirror,
            &["init", "--bare", "--template="],
            LOCAL_GIT_TIMEOUT,
            None,
        )
        .await
        .map(|_| ())
    }

    /// Slice 1 merges plain trees only: no submodule gitlinks, no Git LFS.
    async fn refuse_unsupported(&self, mirror: &Path, commit: &str) -> Result<()> {
        let tree = self
            .git(
                mirror,
                &[
                    "ls-tree",
                    "-r",
                    "-z",
                    "--full-tree",
                    "--end-of-options",
                    commit,
                ],
                LOCAL_GIT_TIMEOUT,
                None,
            )
            .await?;
        for entry in tree.split_terminator('\0') {
            let (header, path) = entry
                .split_once('\t')
                .ok_or_else(|| Error::Host("git ls-tree returned a malformed entry".into()))?;
            let mut fields = header.split(' ');
            let (Some(mode), Some(_kind), Some(object), None) =
                (fields.next(), fields.next(), fields.next(), fields.next())
            else {
                return Err(Error::Host("git ls-tree returned a malformed entry".into()));
            };
            if mode == "160000" {
                return Err(Error::Invalid(
                    "the upstream uses submodules, which upstream sync does not merge yet".into(),
                ));
            }
            if path == ".gitattributes" || path.ends_with("/.gitattributes") {
                let attributes = self
                    .git(
                        mirror,
                        &["cat-file", "blob", object],
                        LOCAL_GIT_TIMEOUT,
                        None,
                    )
                    .await?;
                if attributes.contains("filter=lfs") {
                    return Err(Error::Invalid(
                        "the upstream uses Git LFS, which upstream sync does not merge yet".into(),
                    ));
                }
            }
        }
        Ok(())
    }

    /// Run git on `mirror` with no system/global config, no hooks, https as
    /// the only network protocol and no redirects. `remote` names the URL a
    /// test fetcher may serve locally.
    async fn git(
        &self,
        mirror: &Path,
        args: &[&str],
        timeout: Duration,
        remote: Option<&str>,
    ) -> Result<String> {
        let output = self.git_output(mirror, args, timeout, remote).await?;
        if !output.status.success() {
            return Err(git_failure(args[0], &output));
        }
        String::from_utf8(output.stdout)
            .map_err(|_| Error::Host(format!("git {} returned non-UTF-8 output", args[0])))
    }

    async fn git_output(
        &self,
        mirror: &Path,
        args: &[&str],
        timeout: Duration,
        remote: Option<&str>,
    ) -> Result<std::process::Output> {
        let mut command = tokio::process::Command::new("git");
        command
            .env_clear()
            .env(
                "PATH",
                std::env::var_os("PATH").unwrap_or_else(|| "/usr/bin:/bin".into()),
            )
            .env("HOME", mirror)
            .env("LC_ALL", "C")
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .env("GIT_CONFIG_GLOBAL", "/dev/null")
            .env("GIT_TERMINAL_PROMPT", "0")
            .arg("--git-dir")
            .arg(mirror)
            .args([
                "-c",
                "protocol.allow=never",
                "-c",
                "protocol.https.allow=always",
            ])
            .args([
                "-c",
                "http.followRedirects=false",
                "-c",
                "core.hooksPath=/dev/null",
            ])
            .args([
                "-c",
                "transfer.fsckObjects=true",
                "-c",
                "fetch.recurseSubmodules=false",
            ])
            .args(["-c", "credential.helper=", "-c", "core.askPass="]);
        if let Some(remote) = remote
            && let Some((_, path)) = self.local.iter().find(|(url, _)| url == remote)
        {
            command
                .args(["-c", "protocol.file.allow=always", "-c"])
                .arg(format!("url.file://{}.insteadOf={remote}", path.display()));
        }
        command
            .args(args)
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .kill_on_drop(true);
        let output = tokio::time::timeout(timeout, command.output())
            .await
            .map_err(|_| Error::Host(format!("git {} timed out", args[0])))??;
        if output.stdout.len() > MAX_GIT_OUTPUT {
            return Err(Error::Host(format!(
                "git {} output exceeded its bound",
                args[0]
            )));
        }
        Ok(output)
    }
}

fn git_failure(command: &str, output: &std::process::Output) -> Error {
    let stderr = String::from_utf8_lossy(&output.stderr);
    let stderr: String = stderr.chars().take(500).collect();
    Error::Host(format!(
        "git {command} failed ({:?}): {}",
        output.status.code(),
        stderr.trim()
    ))
}

fn dir_bytes(path: &Path) -> Result<u64> {
    let mut total = 0;
    let mut pending = vec![path.to_path_buf()];
    while let Some(dir) = pending.pop() {
        for entry in std::fs::read_dir(&dir)? {
            let entry = entry?;
            let kind = entry.file_type()?;
            if kind.is_dir() {
                pending.push(entry.path());
            } else if kind.is_file() {
                total += entry.metadata()?.len();
            }
        }
    }
    Ok(total)
}
