//! Local process/Git fixtures only. These do not qualify remote identity or Linux isolation.
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::Duration;

use hearth_control::fleet::integration::{CommandResult, IntegrationExecutor};
use hearth_control::sshexec::Output;
use hearth_control::{Error, Result};
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWriteExt};
use tokio::process::Command as AsyncCommand;
use tokio::sync::watch;

use super::common::TempDir;

pub struct World {
    _directory: TempDir,
    pub root: PathBuf,
    pub canonical: PathBuf,
    pub worker: PathBuf,
    pub base: String,
    pub executor: LocalExecutor,
}
impl World {
    pub fn new(files: &[(&str, &[u8])]) -> Self {
        let directory = TempDir::new();
        let root = directory.0.canonicalize().unwrap();
        let canonical = root.join("canonical");
        std::fs::create_dir(&canonical).unwrap();
        git(
            &canonical,
            &["init", "--quiet", "--template=", "-b", "main"],
        );
        for (path, bytes) in files {
            let target = canonical.join(path);
            std::fs::create_dir_all(target.parent().unwrap()).unwrap();
            std::fs::write(target, bytes).unwrap();
        }
        let base = commit(&canonical, "seed");
        let worker = root.join("worker");
        git(
            &root,
            &[
                "clone",
                "--quiet",
                "--no-hardlinks",
                "--template=",
                canonical.to_str().unwrap(),
                worker.to_str().unwrap(),
            ],
        );
        let executor = LocalExecutor::new(&root);
        Self {
            _directory: directory,
            root,
            canonical,
            worker,
            base,
            executor,
        }
    }
}

pub fn git(repo: &Path, argv: &[&str]) -> Vec<u8> {
    let result = Command::new("git")
        .arg("-C")
        .arg(repo)
        .args([
            "--no-replace-objects",
            "-c",
            "core.hooksPath=/dev/null",
            "-c",
            "core.fsmonitor=false",
            "-c",
            "core.attributesFile=/dev/null",
            "-c",
            "user.name=Heartbox Test",
            "-c",
            "user.email=heartbox-test@example.invalid",
        ])
        .args(argv)
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .env("GIT_CONFIG_SYSTEM", "/dev/null")
        .env("GIT_CONFIG_GLOBAL", "/dev/null")
        .env_remove("GIT_CONFIG_COUNT")
        .env_remove("GIT_CONFIG_PARAMETERS")
        .output()
        .unwrap();
    assert!(
        result.status.success(),
        "git {argv:?}: {}",
        String::from_utf8_lossy(&result.stderr)
    );
    result.stdout
}
pub fn git_text(repo: &Path, argv: &[&str]) -> String {
    String::from_utf8(git(repo, argv))
        .unwrap()
        .trim()
        .to_owned()
}
pub fn commit(repo: &Path, message: &str) -> String {
    git(repo, &["add", "-A"]);
    git(repo, &["commit", "-qm", message]);
    git_text(repo, &["rev-parse", "HEAD"])
}

#[derive(Clone)]
pub struct LocalExecutor {
    root: PathBuf,
    path: String,
}
impl LocalExecutor {
    pub fn new(root: &Path) -> Self {
        let bin = root.join("fixture-bin");
        std::fs::create_dir_all(&bin).unwrap();
        if cfg!(target_os = "macos") {
            // Retained proof uses Linux /proc reopening. Darwin /dev/fd shares
            // the inherited offset, so rewind per exec; no production fallback.
            let real_git = Path::new("/usr/bin/git").canonicalize().unwrap();
            let helper = format!(
                "#!/usr/bin/env python3\nimport os,re,sys\nargs=sys.argv[1:]\nfor i,arg in enumerate(args):\n m=re.fullmatch(r'/proc/self/fd/([0-9]+)',arg)\n if m:\n  fd=int(m.group(1));os.lseek(fd,0,os.SEEK_SET);args[i]='/dev/fd/'+str(fd)\nos.execv({},['git',*args])\n",
                serde_json::to_string(real_git.to_str().unwrap()).unwrap()
            );
            let file = bin.join("git");
            std::fs::write(&file, helper).unwrap();
            std::fs::set_permissions(file, std::fs::Permissions::from_mode(0o700)).unwrap();
        }
        for (name, contents) in [
            // GNU apparent-byte accounting for the existing quarantine check.
            // This tests the decision, not Linux filesystem/resource isolation.
            (
                "du",
                "#!/usr/bin/env python3\nimport os,stat,sys\nassert len(sys.argv)==4 and sys.argv[1:3]==['-sb','--'],sys.argv\npending=[sys.argv[3]];seen=set();total=0\nwhile pending:\n p=pending.pop();s=os.lstat(p);key=(s.st_dev,s.st_ino)\n if key in seen: continue\n seen.add(key);total+=s.st_size\n if total>268435456: break\n if stat.S_ISDIR(s.st_mode):\n  with os.scandir(p) as entries: pending.extend(e.path for e in entries)\nprint(str(total)+'\\t'+sys.argv[3])\n",
            ),
            // LocalExecutor already owns a fresh process group. This is a Mac
            // transport fixture, not a qualification of Linux setsid.
            (
                "setsid",
                "#!/usr/bin/env python3\nimport os,sys\nassert len(sys.argv)>2 and sys.argv[1]=='-w',sys.argv\nos.execvp(sys.argv[2],sys.argv[2:])\n",
            ),
            (
                "sync",
                "#!/usr/bin/env python3\nimport os,sys\nassert len(sys.argv)==3 and sys.argv[1]=='-f',sys.argv\nfd=os.open(sys.argv[2],os.O_RDONLY)\ntry: os.fsync(fd)\nfinally: os.close(fd)\n",
            ),
            (
                "flock",
                "#!/usr/bin/env python3\nimport fcntl,sys,time\nassert len(sys.argv)==5 and sys.argv[1:3]==['-x','-w'],sys.argv\nend=time.monotonic()+float(sys.argv[3]); fd=int(sys.argv[4])\nwhile True:\n try: fcntl.flock(fd,fcntl.LOCK_EX|fcntl.LOCK_NB);break\n except BlockingIOError:\n  if time.monotonic()>=end: raise SystemExit(1)\n  time.sleep(.01)\n",
            ),
            // Darwin lacks RLIMIT_AS. All other ulimit calls remain real; this
            // fixture cannot establish the production Linux memory limit.
            (
                "bash",
                "#!/bin/bash\nulimit() { if [ \"${1:-}\" = '-v' ]; then return 0; fi; builtin ulimit \"$@\"; }\nexport -f ulimit\nexec /bin/bash \"$@\"\n",
            ),
        ] {
            let file = bin.join(name);
            std::fs::write(&file, contents).unwrap();
            std::fs::set_permissions(file, std::fs::Permissions::from_mode(0o700)).unwrap();
        }
        Self {
            root: root.to_owned(),
            path: format!(
                "{}:/opt/homebrew/bin:/usr/local/bin:/usr/bin:/bin:/usr/sbin:/sbin",
                bin.display()
            ),
        }
    }

    pub async fn run(
        &self,
        argv: &[String],
        input: &[u8],
        timeout: Duration,
        cancel: &mut watch::Receiver<bool>,
        cwd: &Path,
    ) -> Result<Output> {
        if *cancel.borrow() {
            return Ok(Output {
                cancelled: true,
                ..Output::default()
            });
        }
        let mut child = AsyncCommand::new(&argv[0])
            .args(&argv[1..])
            .current_dir(cwd)
            .env_clear()
            .env("HOME", &self.root)
            .env("PATH", &self.path)
            .env("LANG", "C.UTF-8")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .process_group(0)
            .kill_on_drop(true)
            .spawn()?;
        let pid = rustix::process::Pid::from_raw(child.id().unwrap() as i32).unwrap();
        let mut group = ProcessGroup(Some(pid));
        let mut stdin = child.stdin.take().unwrap();
        let stdout = child.stdout.take().unwrap();
        let stderr = child.stderr.take().unwrap();
        let exchange = async {
            tokio::join!(
                async {
                    stdin.write_all(input).await?;
                    stdin.shutdown().await?;
                    drop(stdin);
                    Ok::<_, std::io::Error>(())
                },
                bounded(stdout),
                bounded(stderr)
            )
        };
        tokio::pin!(exchange);
        let deadline = tokio::time::sleep(timeout);
        tokio::pin!(deadline);
        let mut transferred = None;
        let mut timed_out = false;
        let mut cancelled = false;
        let status = loop {
            tokio::select! {
                result = &mut exchange, if transferred.is_none() => transferred = Some(result),
                result = child.wait() => break result,
                _ = &mut deadline => { timed_out = true; group.kill(); break child.wait().await; },
                _ = async { let _ = cancel.wait_for(|value| *value).await; } => { cancelled = true; group.kill(); break child.wait().await; },
            }
        };
        group.kill();
        let transferred = match transferred {
            Some(value) => value,
            None => tokio::time::timeout(Duration::from_secs(5), &mut exchange)
                .await
                .map_err(|_| Error::Host("fixture pipes did not join after group stop".into()))?,
        };
        let status = status?;
        let (written, stdout, stderr) = transferred;
        if !timed_out && !cancelled && status.success() {
            written?;
        }
        let (stdout, out_dropped) = stdout?;
        let (stderr, err_dropped) = stderr?;
        Ok(Output {
            stdout,
            stderr,
            status: if timed_out || cancelled {
                None
            } else {
                status.code()
            },
            timed_out,
            cancelled,
            dropped: out_dropped + err_dropped,
            group_started: true,
            cleanup_confirmed: true,
        })
    }
}
#[async_trait::async_trait]
impl IntegrationExecutor for LocalExecutor {
    async fn execute(&self, script: &str, timeout: Duration) -> Result<CommandResult> {
        let (_signal, mut cancel) = watch::channel(false);
        let result = self
            .run(
                &[
                    "bash".into(),
                    "--noprofile".into(),
                    "--norc".into(),
                    "-c".into(),
                    script.into(),
                ],
                &[],
                timeout,
                &mut cancel,
                &self.root,
            )
            .await?;
        if result.completion_uncertain() || result.dropped != 0 {
            return Err(Error::Host(
                "fixture integration completion uncertain".into(),
            ));
        }
        Ok(CommandResult {
            status: result.status,
            stdout: result.stdout,
            stderr: result.stderr,
        })
    }
}
struct ProcessGroup(Option<rustix::process::Pid>);
impl ProcessGroup {
    fn kill(&mut self) {
        if let Some(pid) = self.0.take() {
            let _ = rustix::process::kill_process_group(pid, rustix::process::Signal::KILL);
        }
    }
}
impl Drop for ProcessGroup {
    fn drop(&mut self) {
        self.kill();
    }
}
async fn bounded(mut pipe: impl AsyncRead + Unpin) -> std::io::Result<(Vec<u8>, usize)> {
    let mut bytes = Vec::new();
    let mut dropped = 0;
    let mut chunk = [0u8; 8192];
    loop {
        let n = pipe.read(&mut chunk).await?;
        if n == 0 {
            return Ok((bytes, dropped));
        }
        let keep = n.min((4 * 1024 * 1024usize).saturating_sub(bytes.len()));
        bytes.extend_from_slice(&chunk[..keep]);
        dropped += n - keep;
    }
}
