//! The GitHub Actions runner in the control plane: Postgres for
//! [`hearth_actions::driver::Store`], Firecracker machines for
//! [`hearth_actions::driver::Machines`], and the loop that keeps a session.
//! The behaviour is in `hearth-actions`; this file only connects it.

use std::collections::BTreeMap;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use deadpool_postgres::Pool;
use hearth_actions::driver::{Clock, Driver, GitHub, LiveGitHub, Machines, Note, Store};
use hearth_actions::ledger::{JobRow, Ledger, Limits, Secs};
use hearth_actions::{
    ApiKind, Client, ClientConfig, JitConfig, NewScaleSet, RetryOptions, Secret, Target,
};
use serde::Deserialize;
use uuid::Uuid;

use crate::auth::IdentityProvider;
use crate::db::GenericClient;
use crate::hostrpc::HostRpc;
use crate::http::App;
use crate::secret::random_bytes;
use crate::service::NewMachine;
use crate::{Error, Result};

/// `[github_actions]` in the control plane's config.
#[derive(Clone, Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Settings {
    pub client_id: String,
    pub installation_id: i64,
    /// The App's key. 0600, read at start, kept out of `Debug`.
    pub private_key_file: PathBuf,
    #[serde(default)]
    pub scale_set: Vec<ScaleSetSettings>,
}

#[derive(Clone, Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ScaleSetSettings {
    /// A repository: `https://github.com/owner/repo`.
    pub target: String,
    /// What `runs-on` asks for.
    pub label: String,
    pub team: String,
    pub runs_as: Uuid,
    pub image: String,
    pub vcpus: u8,
    pub mem_mib: u32,
    pub disk_gib: Option<u32>,
    pub max_runners: usize,
    #[serde(default = "default_max_job_minutes")]
    pub max_job_minutes: u64,
    /// Keep the dependency cache: a successful push to the repository's default
    /// branch leaves its disk for later jobs to clone. Off unless asked for: every
    /// later job, pull requests included, can read what that job left on disk.
    #[serde(default)]
    pub cache: bool,
}

fn default_max_job_minutes() -> u64 {
    360
}

/// One scale set, with what it shares.
#[derive(Clone, Debug)]
pub struct ScaleSetRun {
    pub app: Arc<Settings>,
    pub set: ScaleSetSettings,
}

pub fn scale_sets(settings: &Settings) -> Vec<ScaleSetRun> {
    let app = Arc::new(settings.clone());
    settings
        .scale_set
        .iter()
        .cloned()
        .map(|set| ScaleSetRun {
            app: app.clone(),
            set,
        })
        .collect()
}

impl ScaleSetSettings {
    /// Names machines of this scale set, and keys its ledger.
    pub fn key(&self) -> String {
        format!("{}#{}", self.target, self.label)
    }

    /// A hash of the key, not the label: labels `x` and `x-large`, or one label on
    /// two repositories, must never take each other's machines for orphans.
    pub fn machine_prefix(&self) -> String {
        let hash = crate::secret::sha256_hex(&self.key());
        format!("ci-{}-", &hash[..8])
    }
}

fn actions_error(error: hearth_actions::Error) -> Error {
    Error::Host(format!("GitHub: {error}"))
}

fn to_actions(error: Error) -> hearth_actions::Error {
    hearth_actions::Error::Invalid(error.to_string())
}

/// Postgres for one scale set's ledger.
pub struct PgStore {
    pub pool: Pool,
    pub key: String,
    pub team: String,
    pub vcpus: i32,
    pub mem_mib: i32,
}

impl Store for PgStore {
    async fn load(&self) -> hearth_actions::Result<Ledger> {
        let run = async {
            let client = self.pool.get().await?;
            let row = client
                .query_opt(
                    "SELECT state FROM ci_ledgers WHERE scale_set = $1",
                    &[&self.key],
                )
                .await?;
            let Some(row) = row else {
                return Ok(Ledger::default());
            };
            let state: serde_json::Value = row.get(0);
            serde_json::from_value(state)
                .map_err(|e| Error::Internal(format!("stored CI ledger: {e}")))
        };
        run.await.map_err(to_actions)
    }

    async fn save(&self, ledger: &Ledger, finished: &[JobRow]) -> hearth_actions::Result<()> {
        let run = async {
            let state = serde_json::to_value(ledger)
                .map_err(|e| Error::Internal(format!("CI ledger: {e}")))?;
            let mut client = self.pool.get().await?;
            let tx = client.transaction().await?;
            tx.execute(
                "INSERT INTO ci_ledgers (scale_set, state) VALUES ($1, $2)
                 ON CONFLICT (scale_set) DO UPDATE
                 SET state = excluded.state, updated_at = clock_timestamp()",
                &[&self.key, &state],
            )
            .await?;
            for job in finished {
                let taken_back = i32::try_from(job.taken_back).unwrap_or(i32::MAX);
                tx.execute(
                    "INSERT INTO ci_jobs (team, scale_set, request_id, owner, repo, run_id, result,
                         runner, taken_back, vcpus, mem_mib, first_seen, started_at, finished_at)
                     VALUES ($14, $1, $2, $3, $4, $5, $6, $7, $8, $9, $10,
                         to_timestamp($11::bigint), to_timestamp($12::bigint), to_timestamp($13::bigint))
                     ON CONFLICT (scale_set, request_id) DO NOTHING",
                    &[
                        &self.key,
                        &job.request.0,
                        &job.owner,
                        &job.repo,
                        &job.run,
                        &job.result,
                        &job.runner,
                        &taken_back,
                        &self.vcpus,
                        &self.mem_mib,
                        &secs(Some(job.first_seen)),
                        &secs(job.started_at),
                        &secs(job.finished_at),
                        &self.team,
                    ],
                )
                .await?;
            }
            tx.commit().await?;
            Ok::<(), Error>(())
        };
        run.await.map_err(to_actions)
    }
}

fn secs(value: Option<Secs>) -> Option<i64> {
    value.and_then(|v| i64::try_from(v).ok())
}

/// Firecracker machines for one scale set.
pub struct ControlMachines<R: HostRpc, P: IdentityProvider> {
    pub app: Arc<App<R, P>>,
    pub set: ScaleSetSettings,
    pub repository_id: i64,
}

impl<R: HostRpc + 'static, P: IdentityProvider + 'static> Machines for ControlMachines<R, P> {
    async fn reserve(&self, name: &str, seed: Option<&str>) -> hearth_actions::Result<bool> {
        let request = NewMachine {
            name: name.to_string(),
            image: self.set.image.clone(),
            vcpus: self.set.vcpus,
            mem_mib: self.set.mem_mib,
            disk_gib: self.set.disk_gib,
            region: None,
        };
        self.app
            .control
            .ci_reserve(self.set.runs_as, &self.set.team, &request, seed)
            .await
            .map_err(to_actions)
    }

    async fn keep(&self, name: &str) -> hearth_actions::Result<()> {
        self.app
            .control
            .ci_keep(self.set.runs_as, &self.set.team, name)
            .await
            .map_err(to_actions)
    }

    async fn boot(&self, name: &str, jit: &JitConfig) -> hearth_actions::Result<()> {
        self.app
            .control
            .ci_boot(
                self.set.runs_as,
                &self.set.team,
                name,
                self.repository_id,
                jit.encoded.expose(),
            )
            .await
            .map_err(to_actions)
    }

    async fn stop(&self, name: &str) -> hearth_actions::Result<()> {
        self.app
            .control
            .ci_stop(self.set.runs_as, &self.set.team, name)
            .await
            .map_err(to_actions)
    }

    async fn destroy(&self, name: &str) -> hearth_actions::Result<()> {
        self.app
            .control
            .ci_destroy(self.set.runs_as, &self.set.team, name)
            .await
            .map_err(to_actions)
    }

    async fn list(&self) -> hearth_actions::Result<BTreeMap<String, bool>> {
        self.app
            .control
            .ci_list(self.set.runs_as, &self.set.team, &self.set.machine_prefix())
            .await
            .map(|rows| rows.into_iter().collect())
            .map_err(to_actions)
    }
}

/// Real time, and random runner names under the scale set's prefix.
pub struct SystemClock {
    pub prefix: String,
}

impl Clock for SystemClock {
    fn now(&self) -> Secs {
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_or(0, |d| d.as_secs())
    }

    fn new_runner_name(&self) -> String {
        let suffix: String = random_bytes(4)
            .unwrap_or_else(|_| vec![0; 4])
            .iter()
            .map(|b| format!("{b:02x}"))
            .collect();
        format!("{}{suffix}", self.prefix)
    }
}

/// How often the ledger acts between messages: machines stop on their own, and
/// deadlines pass, while a poll is waiting.
const TICK: Duration = Duration::from_secs(5);
const RETRY: Duration = Duration::from_secs(30);

/// Keeps one scale set served for the life of the process.
pub async fn serve<R: HostRpc + 'static, P: IdentityProvider + 'static>(
    run: ScaleSetRun,
    app: Arc<App<R, P>>,
    pool: Pool,
) {
    loop {
        match serve_session(&run, &app, &pool).await {
            Ok(()) => {}
            Err(error) => eprintln!("hearth-control: GitHub Actions {}: {error}", run.set.label),
        }
        tokio::time::sleep(RETRY).await;
    }
}

async fn serve_session<R: HostRpc + 'static, P: IdentityProvider + 'static>(
    run: &ScaleSetRun,
    app: &Arc<App<R, P>>,
    pool: &Pool,
) -> Result<()> {
    let set = &run.set;
    // One control plane holds a scale set. The lock lasts as long as this
    // connection, so a crash lets another instance take over.
    // It is taken out of the pool: a session lock on a pooled connection would stay
    // held after this returns, and nothing could take the scale set over.
    let lock = deadpool_postgres::Object::take(pool.get().await?);
    let locked: bool = lock
        .query_one(
            "SELECT pg_try_advisory_lock(hashtextextended($1, 0))",
            &[&set.key()],
        )
        .await?
        .get(0);
    if !locked {
        return Ok(());
    }

    let key = std::fs::read_to_string(&run.app.private_key_file)
        .map_err(|e| Error::Invalid(format!("the GitHub App's key file: {e}")))?;
    let client = Client::new(ClientConfig {
        target: Target::parse(&set.target).map_err(actions_error)?,
        client_id: run.app.client_id.clone(),
        installation_id: run.app.installation_id,
        private_key_pem: Secret::new(key),
        system: "hearth".into(),
        subsystem: "control".into(),
        api_base: None,
        retry: RetryOptions::default(),
    })
    .map_err(actions_error)?;
    let repository = client.repository().await.map_err(actions_error)?;
    if !repository.private {
        return Err(Error::Invalid(format!(
            "{} is not private; Hearth CI serves private repositories only",
            set.target
        )));
    }
    let group = client
        .runner_group("default")
        .await
        .map_err(actions_error)?;
    let scale_set = match client
        .scale_set(group.id, &set.label)
        .await
        .map_err(actions_error)?
    {
        Some(found) => found,
        None => client
            .create_scale_set(&NewScaleSet {
                name: set.label.clone(),
                runner_group: group.id,
                labels: vec![set.label.clone()],
            })
            .await
            .map_err(actions_error)?,
    };
    let instance = format!("hearth-{}", Uuid::new_v4());
    let session = match client.open_session(scale_set.id, &instance).await {
        Ok(session) => session,
        // Another session holds it, or a dead one has not expired yet.
        Err(error) if error.api_kind() == Some(ApiKind::Conflict) => return Ok(()),
        Err(error) => return Err(actions_error(error)),
    };
    let statistics = session.statistics();
    let github = Arc::new(LiveGitHub {
        client,
        session,
        scale_set: scale_set.id,
    });

    let mut limits = Limits::new(set.max_runners, set.max_job_minutes.saturating_mul(60));
    if set.cache {
        limits.cache_ref = Some(format!("refs/heads/{}", repository.default_branch));
    }
    let mut driver = Driver::resume(
        github.clone(),
        PgStore {
            pool: pool.clone(),
            key: set.key(),
            team: set.team.clone(),
            vcpus: i32::from(set.vcpus),
            mem_mib: i32::try_from(set.mem_mib).unwrap_or(i32::MAX),
        },
        ControlMachines {
            app: app.clone(),
            set: set.clone(),
            repository_id: repository.id,
        },
        SystemClock {
            prefix: set.machine_prefix(),
        },
        limits,
        statistics,
    )
    .await
    .map_err(actions_error)?;

    let outcome = drive(&mut driver, &github, set).await;
    drop(driver);
    match Arc::try_unwrap(github) {
        Ok(github) => {
            if let Err(error) = github.session.close().await {
                eprintln!("hearth-control: GitHub Actions session close: {error}");
            }
        }
        Err(_) => eprintln!("hearth-control: GitHub Actions session still shared at close"),
    }
    drop(lock);
    outcome
}

async fn drive<R: HostRpc + 'static, P: IdentityProvider + 'static>(
    driver: &mut Driver<Arc<LiveGitHub>, PgStore, ControlMachines<R, P>, SystemClock>,
    github: &Arc<LiveGitHub>,
    set: &ScaleSetSettings,
) -> Result<()> {
    let capacity = u32::try_from(set.max_runners).unwrap_or(u32::MAX);
    let mut tick = tokio::time::interval(TICK);
    let mut poll: Option<tokio::task::JoinHandle<_>> = None;
    let outcome = loop {
        let waiting = poll.get_or_insert_with(|| {
            let github = github.clone();
            let last = driver.last();
            tokio::spawn(async move { github.get_message(last, capacity).await })
        });
        let notes = tokio::select! {
            joined = waiting => {
                poll = None;
                let polled = match joined {
                    Ok(polled) => polled,
                    Err(error) => break Err(Error::Internal(format!("CI poll: {error}"))),
                };
                match polled {
                    Ok(Some(message)) => driver.handle(&message).await,
                    Ok(None) => driver.act().await,
                    Err(error) => Err(error),
                }
            }
            _ = tick.tick() => driver.act().await,
        };
        match notes {
            Ok(notes) => report(&set.label, &notes),
            Err(error) => break Err(actions_error(error)),
        }
    };
    if let Some(waiting) = poll {
        waiting.abort();
        let _ = waiting.await;
    }
    outcome
}

fn report(label: &str, notes: &[Note]) {
    for note in notes {
        match note {
            Note::Failed { what, error } => {
                eprintln!("hearth-control: GitHub Actions {label}: {what}: {error}");
            }
            Note::OverTime(name) => {
                println!("GitHub Actions {label}: stopped {name}, over its time limit");
            }
            Note::OrphanDestroyed(name) => {
                println!("GitHub Actions {label}: destroyed {name}, which nothing recorded");
            }
        }
    }
}

/// A team's finished CI jobs, newest first, with what each one used.
///
/// # Errors
///
/// The database failed.
pub async fn recent_jobs(
    client: &impl GenericClient,
    team: &str,
    limit: i64,
) -> Result<Vec<serde_json::Value>> {
    let rows = client
        .query(
            "SELECT owner, repo, run_id, result, runner, vcpus, mem_mib, taken_back,
                    extract(epoch FROM started_at)::bigint, extract(epoch FROM finished_at)::bigint,
                    GREATEST(extract(epoch FROM finished_at - started_at), 0)::bigint
               FROM ci_jobs WHERE team = $1
              ORDER BY finished_at DESC NULLS LAST LIMIT $2",
            &[&team, &limit],
        )
        .await?;
    Ok(rows
        .iter()
        .map(|row| {
            serde_json::json!({
                "owner": row.get::<_, String>(0),
                "repo": row.get::<_, String>(1),
                "run_id": row.get::<_, i64>(2),
                "result": row.get::<_, Option<String>>(3),
                "runner": row.get::<_, Option<String>>(4),
                "vcpus": row.get::<_, i32>(5),
                "mem_mib": row.get::<_, i32>(6),
                "taken_back": row.get::<_, i32>(7),
                "started_at_unix": row.get::<_, Option<i64>>(8),
                "finished_at_unix": row.get::<_, Option<i64>>(9),
                "seconds": row.get::<_, Option<i64>>(10),
            })
        })
        .collect())
}
