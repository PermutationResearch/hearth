//! The built-in coordinator proposes work through these tools; PostgreSQL and
//! the configured runtime retain authority over scheduling and publication.
use super::*;
use crate::fleet::store::{FleetStore, NewFleet};

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Create {
    repo: String,
    target_ref: String,
    verify: Vec<String>,
    #[serde(default = "two")]
    max_parallel: i32,
    #[serde(default = "two")]
    max_attempts: i32,
    #[serde(default = "hour")]
    timeout_secs: i32,
}
fn two() -> i32 {
    2
}
fn hour() -> i32 {
    3600
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Enqueue {
    run: Uuid,
    task: i64,
    paths: Vec<String>,
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Status {
    run: Option<Uuid>,
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Run {
    run: Uuid,
}

enum Request {
    Create(Create),
    Enqueue(Enqueue),
    Status(Status),
    Cancel(Run),
    Complete(Run),
}
impl Request {
    fn parse(tool: &str, args: &Value) -> Result<Self> {
        Ok(match tool {
            "fleet_create" => Self::Create(serde_json::from_value(args.clone())?),
            "fleet_enqueue" => Self::Enqueue(serde_json::from_value(args.clone())?),
            "fleet_status" => Self::Status(serde_json::from_value(args.clone())?),
            "fleet_cancel" => Self::Cancel(serde_json::from_value(args.clone())?),
            "fleet_complete" => Self::Complete(serde_json::from_value(args.clone())?),
            _ => return Err(Error::Invalid("unknown fleet coordinator tool".into())),
        })
    }
    fn run(&self) -> Option<Uuid> {
        match self {
            Self::Create(_) => None,
            Self::Enqueue(args) => Some(args.run),
            Self::Status(args) => args.run,
            Self::Cancel(args) | Self::Complete(args) => Some(args.run),
        }
    }
    fn admits_work(&self) -> bool {
        matches!(self, Self::Create(_) | Self::Enqueue(_))
    }
}

impl Threads {
    pub(super) async fn fleet_tool(
        &self,
        thread: &Thread,
        tool: &str,
        arguments: &Value,
    ) -> Result<Outcome> {
        let request = Request::parse(tool, arguments)?;
        let who = Principal::User {
            id: thread.started_by,
            instance_admin: false,
            via: crate::principal::Via::Internal,
        };
        {
            let mut client = self.inner.pool.get().await?;
            let tx = client.transaction().await?;
            lock(&tx, thread.id).await?;
            let provider: String = tx
                .query_one("SELECT provider FROM threads WHERE id=$1", &[&thread.id])
                .await?
                .get(0);
            if provider != "builtin" {
                return Err(Error::Conflict(
                    "fleet coordination requires a built-in coordinator thread".into(),
                ));
            }
            let worker: bool = tx
                .query_one(
                    "SELECT EXISTS(SELECT 1 FROM fleet_attempts WHERE id=$1 OR worker_thread=$1)",
                    &[&thread.id],
                )
                .await?
                .get(0);
            if worker {
                return Err(Error::Conflict(
                    "a fleet worker cannot recursively coordinate a fleet".into(),
                ));
            }
            if request.admits_work() && self.inner.fleet_tools.is_none() {
                return Err(Error::Conflict(
                    "a disposable fleet runtime must be configured before admitting work".into(),
                ));
            }
            if let Some(run) = request.run() {
                let own: bool = tx
                    .query_one(
                        "SELECT EXISTS(SELECT 1 FROM fleet_runs WHERE id=$1 AND coordinator=$2)",
                        &[&run, &thread.id],
                    )
                    .await?
                    .get(0);
                if !own {
                    return Err(Error::Denied(
                        "this fleet is not owned by the current coordinator thread".into(),
                    ));
                }
            }
            tx.commit().await?;
        }
        let store = FleetStore::new(self.inner.pool.clone());
        let value = match request {
            Request::Create(args) => {
                let id = store
                    .create(
                        &who,
                        NewFleet {
                            coordinator: thread.id,
                            repo: args.repo,
                            target_ref: args.target_ref,
                            verify: args.verify,
                            max_parallel: args.max_parallel,
                            max_attempts: args.max_attempts,
                            timeout_secs: args.timeout_secs,
                        },
                    )
                    .await?;
                store.view(&who, id).await?
            }
            Request::Enqueue(args) => {
                store.enqueue(&who, args.run, args.task, args.paths).await?;
                store.view(&who, args.run).await?
            }
            Request::Status(Status { run: Some(id) }) => store.view(&who, id).await?,
            Request::Status(Status { run: None }) => {
                json!(store.list_for_thread(&who, thread.id).await?)
            }
            Request::Complete(args) => {
                store.complete(&who, args.run).await?;
                store.view(&who, args.run).await?
            }
            Request::Cancel(args) => {
                store.cancel(&who, args.run).await?;
                store.view(&who, args.run).await?
            }
        };
        Ok(Outcome::ok(serde_json::to_string(&value)?))
    }
}
