//! Durable standalone admission. This store never contacts a guest or replays work.
use super::types::*;
use crate::db::GenericClient;
use crate::principal::Principal;
use crate::sshexec::Output;
use crate::{Error, Result, audit};
use base64::Engine;
use base64::engine::general_purpose::STANDARD;
use deadpool_postgres::Pool;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use tokio_postgres::Row;
use uuid::Uuid;

#[derive(Clone)]
pub struct HeartboxStore {
    pub pool: Pool,
}
impl HeartboxStore {
    pub fn new(pool: Pool) -> Self {
        Self { pool }
    }
    pub async fn reserve(
        &self,
        who: &Principal,
        new: &NewSession,
        settings: &Settings,
    ) -> Result<(Session, bool)> {
        settings.validate()?;
        let user = person(who)?;
        if new.id.is_nil()
            || !valid_head(&new.seed_head)
            || new.bundle.is_empty()
            || new.bundle.len() > MAX_SEED_BYTES
        {
            return Err(Error::Invalid(
                "Heartbox create requires an ID, exact committed HEAD and 1..=64MiB bundle".into(),
            ));
        }
        let seed_sha256 = digest(&new.bundle);
        let request_sha256 = digest(&serde_json::to_vec(
            &json!({"id":new.id,"team":new.team,"seed_head":new.seed_head,"seed_sha256":seed_sha256}),
        )?);
        let mut c = self.pool.get().await?;
        let (login, uid) = crate::people::identity(&*c, user).await?;
        let tx = c.transaction().await?;
        tx.query_one(
            "SELECT pg_advisory_xact_lock(hashtextextended($1,0))",
            &[&format!("hearth-heartbox-admission:{user}")],
        )
        .await?;
        if let Some(old) = load_session(&tx, new.id, true).await? {
            own(&old, user)?;
            if old.request_sha256 != request_sha256 {
                return Err(Error::Conflict(
                    "Heartbox ID already names a different create request".into(),
                ));
            }
            tx.commit().await?;
            return Ok((old, false));
        }
        let team=tx.query_opt("SELECT t.id FROM teams t JOIN team_members m ON m.team_id=t.id WHERE t.slug=$1 AND m.user_id=$2", &[&new.team,&user]).await?.ok_or_else(||Error::Denied("Heartbox creation requires team membership".into()))?.get::<_,Uuid>(0);
        let active: i64 = tx
            .query_one(
                "SELECT count(*) FROM heartbox_sessions WHERE owner_id=$1 AND state<>'destroyed'",
                &[&user],
            )
            .await?
            .get(0);
        if active >= i64::from(settings.max_sessions) {
            return Err(Error::Conflict(
                "Heartbox session limit reached; collect and destroy an existing session".into(),
            ));
        }
        tx.execute("INSERT INTO heartbox_sessions(id,resource_id,owner_id,team_id,team,login,uid,request_sha256,seed_head,seed_sha256,image,vcpus,mem_mib,disk_gib,region,max_timeout_secs) VALUES($1,$1,$2,$3,$4,$5,$6,$7,$8,$9,$10,$11,$12,$13,$14,$15)", &[&new.id,&user,&team,&new.team,&login,&uid,&request_sha256,&new.seed_head,&seed_sha256,&settings.image,&i32::from(settings.vcpus),&(settings.mem_mib as i32),&settings.disk_gib.map(|v|v as i32),&settings.region,&(settings.max_timeout_secs as i32)]).await?;
        tx.execute(
            "INSERT INTO heartbox_seeds(session_id,bundle) VALUES($1,$2)",
            &[&new.id, &new.bundle],
        )
        .await?;
        event(
            &tx,
            new.id,
            None,
            "session.reserved",
            json!({"seed_sha256":seed_sha256,"owner":user}),
        )
        .await?;
        let session = load_session(&tx, new.id, false)
            .await?
            .expect("inserted session");
        audit::record(
            &tx,
            audit::Event {
                actor: who,
                action: "heartbox.create",
                outcome: audit::Outcome::Ok,
                team: Some(team),
                machine: Some(new.id),
                host: None,
                detail: json!({"session":new.id,"seed_head":new.seed_head}),
            },
        )
        .await?;
        tx.commit().await?;
        Ok((session, true))
    }
    pub async fn get(&self, who: &Principal, id: Uuid) -> Result<Session> {
        let user = person(who)?;
        let s = self
            .session_binding(id)
            .await?
            .ok_or_else(|| Error::NotFound("Heartbox session not found".into()))?;
        own(&s, user)?;
        self.expire_active(id).await?;
        self.session_binding(id)
            .await?
            .ok_or_else(|| Error::NotFound("Heartbox session not found".into()))
    }
    pub async fn list(&self, who: &Principal) -> Result<Vec<Session>> {
        let user = person(who)?;
        let ids=self.pool.get().await?.query("SELECT id FROM heartbox_sessions WHERE owner_id=$1 ORDER BY created_at DESC,id LIMIT 100", &[&user]).await?;
        let mut sessions = Vec::new();
        for row in ids {
            sessions.push(self.get(who, row.get(0)).await?);
        }
        Ok(sessions)
    }
    pub async fn session_binding(&self, id: Uuid) -> Result<Option<Session>> {
        load_session(&*self.pool.get().await?, id, false).await
    }
    pub async fn seed_bundle(&self, id: Uuid) -> Result<Vec<u8>> {
        Ok(self
            .pool
            .get()
            .await?
            .query_opt(
                "SELECT bundle FROM heartbox_seeds WHERE session_id=$1",
                &[&id],
            )
            .await?
            .ok_or_else(|| Error::NotFound("Heartbox seed not found".into()))?
            .get(0))
    }
    pub async fn require_current(&self, id: Uuid, epoch: i64) -> Result<Session> {
        self.expire_active(id).await?;
        let c = self.pool.get().await?;
        let s = load_session(&*c, id, false)
            .await?
            .ok_or_else(|| Error::NotFound("Heartbox session not found".into()))?;
        current(&*c, &s, epoch).await?;
        Ok(s)
    }
    pub async fn admit(
        &self,
        who: &Principal,
        id: Uuid,
        new: &OperationRequest,
        settings: &Settings,
    ) -> Result<(Command, bool)> {
        settings.validate()?;
        if new.id.is_nil()
            || new.timeout_secs == 0
            || new.timeout_secs > 3600
            || !new.payload.is_object()
            || serde_json::to_vec(&new.payload)?.len() > 8 * 1024 * 1024
        {
            return Err(Error::Invalid(
                "Heartbox operation requires an ID, bounded object payload and timeout".into(),
            ));
        }
        self.expire_active(id).await?;
        let request_hash = digest(&serde_json::to_vec(
            &json!({"session":id,"kind":new.kind,"payload":new.payload,"timeout_secs":new.timeout_secs}),
        )?);
        let mut c = self.pool.get().await?;
        let tx = c.transaction().await?;
        let s = load_session(&tx, id, true)
            .await?
            .ok_or_else(|| Error::NotFound("Heartbox session not found".into()))?;
        own(&s, person(who)?)?;
        if let Some(old) = load_command(&tx, id, new.id).await? {
            if old.request_sha256 != request_hash {
                return Err(Error::Conflict(
                    "Heartbox operation ID already names different arguments".into(),
                ));
            }
            tx.commit().await?;
            return Ok((old, false));
        }
        if new.timeout_secs > settings.max_timeout_secs {
            return Err(Error::Invalid(
                "operation exceeds current Heartbox timeout limits".into(),
            ));
        }
        current(&tx, &s, s.epoch).await?;
        let allowed = if new.kind == CommandKind::Initialize {
            s.state == SessionState::Creating
        } else {
            s.state == SessionState::Ready
        };
        if !allowed || s.active_command.is_some() {
            return Err(Error::Conflict(
                "Heartbox session is not idle in the required lifecycle state".into(),
            ));
        }
        let maximum: i32 = tx
            .query_one(
                "SELECT max_timeout_secs FROM heartbox_sessions WHERE id=$1",
                &[&id],
            )
            .await?
            .get(0);
        if i64::from(new.timeout_secs) > i64::from(maximum) {
            return Err(Error::Invalid(
                "operation exceeds the session's admitted timeout".into(),
            ));
        }
        let generation = s.generation + i64::from(new.kind.changes_generation());
        tx.execute("INSERT INTO heartbox_commands(id,session_id,epoch,generation,kind,request_sha256,payload,timeout_secs,deadline_at) VALUES($1,$2,$3,$4,$5,$6,$7,$8,clock_timestamp()+make_interval(secs=>$9))", &[&new.id,&id,&s.epoch,&generation,&new.kind.as_str(),&request_hash,&new.payload,&(new.timeout_secs as i32),&(f64::from(new.timeout_secs)+30.0)]).await?;
        tx.execute("UPDATE heartbox_sessions SET active_command=$2,generation=$3,updated_at=clock_timestamp() WHERE id=$1", &[&id,&new.id,&generation]).await?;
        event(
            &tx,
            id,
            Some(new.id),
            "command.admitted",
            json!({"kind":new.kind,"generation":generation,"request_sha256":request_hash}),
        )
        .await?;
        let command = load_command(&tx, id, new.id)
            .await?
            .expect("inserted command");
        tx.commit().await?;
        Ok((command, true))
    }
    pub async fn mark_running(&self, id: Uuid, op: Uuid, epoch: i64) -> Result<Command> {
        self.expire_active(id).await?;
        let mut c = self.pool.get().await?;
        let tx = c.transaction().await?;
        let s = load_session(&tx, id, true)
            .await?
            .ok_or_else(|| Error::NotFound("Heartbox session not found".into()))?;
        current(&tx, &s, epoch).await?;
        let command = load_command(&tx, id, op)
            .await?
            .ok_or_else(|| Error::NotFound("Heartbox command not found".into()))?;
        if s.active_command != Some(op) || command.cancel_requested || command.state != "queued" {
            return Err(Error::Conflict(
                "Heartbox command is no longer admitted".into(),
            ));
        }
        if command.state == "queued" {
            if command.kind == CommandKind::Initialize && s.state == SessionState::Creating {
                tx.execute("UPDATE heartbox_sessions SET state='initializing',updated_at=clock_timestamp() WHERE id=$1", &[&id]).await?;
            }
            tx.execute("UPDATE heartbox_commands SET state='running',updated_at=clock_timestamp() WHERE id=$1", &[&op]).await?;
            event(&tx, id, Some(op), "command.running", json!({})).await?;
        }
        let result = load_command(&tx, id, op).await?.expect("existing command");
        tx.commit().await?;
        Ok(result)
    }
    pub async fn finish(
        &self,
        id: Uuid,
        op: Uuid,
        epoch: i64,
        output: &Output,
        error: Option<&str>,
    ) -> Result<Command> {
        let mut c = self.pool.get().await?;
        let tx = c.transaction().await?;
        let s = load_session(&tx, id, true)
            .await?
            .ok_or_else(|| Error::NotFound("Heartbox session not found".into()))?;
        let old = load_command(&tx, id, op)
            .await?
            .ok_or_else(|| Error::NotFound("Heartbox command not found".into()))?;
        if s.epoch != epoch || old.epoch != epoch {
            return Err(Error::Conflict(
                "Heartbox completion belongs to an old epoch".into(),
            ));
        }
        let stdout = &output.stdout[..output.stdout.len().min(MAX_CAPTURE_BYTES)];
        let stderr = &output.stderr[..output.stderr.len().min(MAX_CAPTURE_BYTES)];
        let dropped = output
            .dropped
            .saturating_add(output.stdout.len() - stdout.len())
            .saturating_add(output.stderr.len() - stderr.len());
        let cancelled = output.cancelled || old.cancel_requested;
        let uncertain = output.completion_uncertain()
            || cancelled
            || error.is_some()
            || (old.kind == CommandKind::Collect && dropped != 0);
        let result = json!({"exit_code":output.status,"timed_out":output.timed_out,"cancelled":cancelled,"dropped_bytes":dropped,"group_started":output.group_started,"cleanup_confirmed":output.cleanup_confirmed});
        if matches!(old.state.as_str(), "completed" | "uncertain") {
            if old.state == "uncertain" {
                event(&tx,id,Some(op),"command.late_completion",json!({"result":result,"stdout_base64":STANDARD.encode(stdout),"stderr_base64":STANDARD.encode(stderr),"error":error})).await?;
            }
            tx.commit().await?;
            return Ok(old);
        }
        if s.active_command != Some(op) {
            return Err(Error::Conflict(
                "Heartbox completion is not the active command".into(),
            ));
        }
        let state = if uncertain { "uncertain" } else { "completed" };
        let error = bounded_error(error);
        tx.execute("UPDATE heartbox_commands SET state=$2,result=$3,stdout=$4,stderr=$5,error=$6,updated_at=clock_timestamp() WHERE id=$1", &[&op,&state,&result,&stdout,&stderr,&error]).await?;
        let next_state = if s.state == SessionState::Destroying {
            "destroying"
        } else if uncertain || (old.kind == CommandKind::Initialize && output.status != Some(0)) {
            "uncertain"
        } else if old.kind == CommandKind::Initialize {
            "ready"
        } else {
            s.state.as_str()
        };
        let artifact = if !uncertain && output.status == Some(0) && old.kind == CommandKind::Collect
        {
            old.artifact_id
        } else {
            None
        };
        tx.execute("UPDATE heartbox_sessions SET active_command=NULL,state=$2,error=$3,last_artifact=COALESCE($4,last_artifact),updated_at=clock_timestamp() WHERE id=$1", &[&id,&next_state,&error,&artifact]).await?;
        event(
            &tx,
            id,
            Some(op),
            "command.finished",
            json!({"state":state,"result":result,"artifact":artifact}),
        )
        .await?;
        let done = load_command(&tx, id, op).await?.expect("finished command");
        tx.commit().await?;
        Ok(done)
    }
    pub async fn cancel(&self, who: &Principal, id: Uuid, op: Uuid) -> Result<Command> {
        let mut c = self.pool.get().await?;
        let tx = c.transaction().await?;
        let s = load_session(&tx, id, true)
            .await?
            .ok_or_else(|| Error::NotFound("Heartbox session not found".into()))?;
        own(&s, person(who)?)?;
        let old = load_command(&tx, id, op)
            .await?
            .ok_or_else(|| Error::NotFound("Heartbox command not found".into()))?;
        if matches!(old.state.as_str(), "queued" | "running") && !old.cancel_requested {
            tx.execute("UPDATE heartbox_commands SET cancel_requested=true,updated_at=clock_timestamp() WHERE id=$1", &[&op]).await?;
            event(
                &tx,
                id,
                Some(op),
                "command.cancel_requested",
                json!({"owner":s.owner_id}),
            )
            .await?;
        }
        let command = load_command(&tx, id, op).await?.expect("existing command");
        tx.commit().await?;
        Ok(command)
    }
    pub async fn command(&self, who: &Principal, id: Uuid, op: Uuid) -> Result<Command> {
        self.get(who, id).await?;
        self.command_record(id, op).await
    }
    pub async fn command_record(&self, id: Uuid, op: Uuid) -> Result<Command> {
        self.expire_active(id).await?;
        load_command(&*self.pool.get().await?, id, op)
            .await?
            .ok_or_else(|| Error::NotFound("Heartbox command not found".into()))
    }
    pub async fn request_cancelled(&self, id: Uuid, op: Uuid) -> Result<bool> {
        self.expire_active(id).await?;
        let row=self.pool.get().await?.query_opt("SELECT c.cancel_requested OR c.state='uncertain' OR s.state IN ('uncertain','destroying','destroyed') FROM heartbox_commands c JOIN heartbox_sessions s ON s.id=c.session_id WHERE s.id=$1 AND c.id=$2", &[&id,&op]).await?;
        Ok(row.is_none_or(|r| r.get(0)))
    }
    pub async fn output_chunk(
        &self,
        who: &Principal,
        id: Uuid,
        op: Uuid,
        stream: &str,
        offset: usize,
        limit: usize,
    ) -> Result<Value> {
        let command = self.command(who, id, op).await?;
        let row = self
            .pool
            .get()
            .await?
            .query_one(
                "SELECT stdout,stderr FROM heartbox_commands WHERE id=$1 AND session_id=$2",
                &[&op, &id],
            )
            .await?;
        let bytes: Vec<u8> = match stream {
            "stdout" => row.get(0),
            "stderr" => row.get(1),
            _ => {
                return Err(Error::Invalid(
                    "output stream must be stdout or stderr".into(),
                ));
            }
        };
        let (part, end) = chunk(&bytes, offset, limit)?;
        Ok(
            json!({"data_base64":STANDARD.encode(part),"offset":offset,"next_offset":end,"total_bytes":bytes.len(),"dropped_bytes":command.dropped_bytes}),
        )
    }
    pub async fn collect_artifact(
        &self,
        id: Uuid,
        op: Uuid,
        epoch: i64,
        bytes: &[u8],
        manifest: Value,
    ) -> Result<Artifact> {
        if bytes.len() > MAX_ARCHIVE_BYTES || serde_json::to_vec(&manifest)?.len() > 65536 {
            return Err(Error::Invalid(
                "Heartbox archive exceeds 2MiB or manifest exceeds 64KiB".into(),
            ));
        }
        let hash = digest(bytes);
        let mut c = self.pool.get().await?;
        let tx = c.transaction().await?;
        let s = load_session(&tx, id, true)
            .await?
            .ok_or_else(|| Error::NotFound("Heartbox session not found".into()))?;
        current(&tx, &s, epoch).await?;
        let command = load_command(&tx, id, op)
            .await?
            .ok_or_else(|| Error::NotFound("Heartbox command not found".into()))?;
        if s.active_command != Some(op)
            || command.kind != CommandKind::Collect
            || command.state != "running"
            || command.cancel_requested
        {
            return Err(Error::Conflict(
                "archive requires the active collection command".into(),
            ));
        }
        if let Some(row)=tx.query_opt("SELECT id,session_id,command_id,generation,sha256,octet_length(archive)::bigint AS total_bytes,manifest FROM heartbox_artifacts WHERE command_id=$1", &[&op]).await? {
            let old=artifact_row(&row);if old.sha256!=hash||old.manifest!=manifest {return Err(Error::Conflict("collection already has different immutable archive bytes".into()));}tx.commit().await?;return Ok(old);
        }
        let artifact = Uuid::new_v4();
        tx.execute("INSERT INTO heartbox_artifacts(id,session_id,command_id,generation,sha256,archive,manifest) VALUES($1,$2,$3,$4,$5,$6,$7)", &[&artifact,&id,&op,&s.generation,&hash,&bytes,&manifest]).await?;
        tx.execute(
            "UPDATE heartbox_commands SET artifact_id=$2,updated_at=clock_timestamp() WHERE id=$1",
            &[&op, &artifact],
        )
        .await?;
        event(
            &tx,
            id,
            Some(op),
            "artifact.stored",
            json!({"id":artifact,"sha256":hash,"bytes":bytes.len(),"generation":s.generation}),
        )
        .await?;
        tx.commit().await?;
        Ok(Artifact {
            id: artifact,
            session_id: id,
            command_id: op,
            generation: s.generation,
            sha256: hash,
            total_bytes: bytes.len(),
            manifest,
        })
    }
    pub async fn artifact_chunk(
        &self,
        who: &Principal,
        id: Uuid,
        artifact: Uuid,
        offset: usize,
        limit: usize,
    ) -> Result<Value> {
        self.get(who, id).await?;
        let row = self
            .pool
            .get()
            .await?
            .query_opt(
                "SELECT archive,sha256 FROM heartbox_artifacts WHERE id=$1 AND session_id=$2",
                &[&artifact, &id],
            )
            .await?
            .ok_or_else(|| Error::NotFound("Heartbox artifact not found".into()))?;
        let bytes: Vec<u8> = row.get(0);
        let hash: String = row.get(1);
        let (part, end) = chunk(&bytes, offset, limit)?;
        Ok(
            json!({"data_base64":STANDARD.encode(part),"sha256":hash,"total_bytes":bytes.len(),"offset":offset,"next_offset":end}),
        )
    }
    pub async fn begin_destroy(
        &self,
        who: &Principal,
        id: Uuid,
        discard: bool,
    ) -> Result<(Session, bool)> {
        self.expire_active(id).await?;
        let mut c = self.pool.get().await?;
        let tx = c.transaction().await?;
        let s = load_session(&tx, id, true)
            .await?
            .ok_or_else(|| Error::NotFound("Heartbox session not found".into()))?;
        own(&s, person(who)?)?;
        if matches!(s.state, SessionState::Destroying | SessionState::Destroyed) {
            tx.commit().await?;
            return Ok((s, false));
        }
        let collected=match s.last_artifact {Some(artifact)=>tx.query_one("SELECT EXISTS(SELECT 1 FROM heartbox_artifacts WHERE id=$1 AND session_id=$2 AND generation=$3)", &[&artifact,&id,&s.generation]).await?.get::<_,bool>(0),None=>false};
        if !discard && !collected {
            return Err(Error::Conflict(
                "collect the current generation or explicitly discard uncollected changes".into(),
            ));
        }
        let receipt = json!({"owner":s.owner_id,"generation":s.generation,"discard_uncollected_changes":discard,"artifact":if discard {None}else{s.last_artifact}});
        if let Some(op) = s.active_command {
            tx.execute("UPDATE heartbox_commands SET cancel_requested=true,updated_at=clock_timestamp() WHERE id=$1 AND state IN ('queued','running')", &[&op]).await?;
        }
        tx.execute("UPDATE heartbox_sessions SET state='destroying',destroy_receipt=$2,updated_at=clock_timestamp() WHERE id=$1", &[&id,&receipt]).await?;
        event(
            &tx,
            id,
            s.active_command,
            "session.destroy_requested",
            receipt,
        )
        .await?;
        let result = load_session(&tx, id, false)
            .await?
            .expect("existing session");
        tx.commit().await?;
        Ok((result, true))
    }
    /// Ordinary machine routes call this too; no standalone record returns false.
    pub async fn deletion_allowed(&self, id: Uuid) -> Result<bool> {
        self.expire_active(id).await?;
        let Some(s) = self.session_binding(id).await? else {
            return Ok(false);
        };
        if s.state == SessionState::Destroyed {
            return Ok(true);
        }
        if s.state != SessionState::Destroying
            || s.active_command.is_some()
            || s.destroy_receipt.is_none()
        {
            return Err(Error::Conflict("Heartbox deletion requires destruction intent, joined work and a collection/discard receipt".into()));
        }
        Ok(true)
    }
    pub async fn end_destroy(&self, id: Uuid, epoch: i64) -> Result<Session> {
        self.deletion_allowed(id).await?;
        let mut c = self.pool.get().await?;
        let tx = c.transaction().await?;
        let s = load_session(&tx, id, true)
            .await?
            .ok_or_else(|| Error::NotFound("Heartbox session not found".into()))?;
        if s.epoch != epoch {
            return Err(Error::Conflict("old Heartbox epoch".into()));
        }
        if s.state != SessionState::Destroyed {
            tx.execute("UPDATE heartbox_sessions SET state='destroyed',error=NULL,updated_at=clock_timestamp() WHERE id=$1", &[&id]).await?;
            event(&tx, id, None, "session.destroyed", json!({"epoch":epoch})).await?;
        }
        let s = load_session(&tx, id, false)
            .await?
            .expect("existing session");
        tx.commit().await?;
        Ok(s)
    }
    /// Retain cleanup failure evidence while destruction stays pending.
    pub async fn cleanup_error(&self, id: Uuid, epoch: i64, error: &str) -> Result<()> {
        let mut c = self.pool.get().await?;
        let tx = c.transaction().await?;
        let s = load_session(&tx, id, true)
            .await?
            .ok_or_else(|| Error::NotFound("Heartbox session not found".into()))?;
        if s.epoch != epoch {
            return Err(Error::Conflict("old Heartbox epoch".into()));
        }
        if s.state == SessionState::Destroyed {
            tx.commit().await?;
            return Ok(());
        }
        if s.state != SessionState::Destroying {
            return Err(Error::Conflict(
                "Heartbox cleanup has no destruction intent".into(),
            ));
        }
        let error = bounded_error(Some(error));
        tx.execute(
            "UPDATE heartbox_sessions SET error=$2,updated_at=clock_timestamp() WHERE id=$1",
            &[&id, &error],
        )
        .await?;
        event(&tx, id, None, "cleanup.failed", json!({"error":error})).await?;
        tx.commit().await?;
        Ok(())
    }
    pub async fn lifecycle(
        &self,
        id: Uuid,
        epoch: i64,
        state: LifecycleState,
        error: Option<&str>,
    ) -> Result<Session> {
        let state = state.as_str();
        let mut c = self.pool.get().await?;
        let tx = c.transaction().await?;
        let s = load_session(&tx, id, true)
            .await?
            .ok_or_else(|| Error::NotFound("Heartbox session not found".into()))?;
        if s.epoch != epoch {
            return Err(Error::Conflict("old Heartbox epoch".into()));
        }
        if matches!(s.state, SessionState::Destroying | SessionState::Destroyed)
            || s.state.as_str() == state
        {
            tx.commit().await?;
            return Ok(s);
        }
        let error = bounded_error(error);
        tx.execute("UPDATE heartbox_sessions SET state=$2,error=$3,updated_at=clock_timestamp() WHERE id=$1", &[&id,&state,&error]).await?;
        event(
            &tx,
            id,
            None,
            "session.lifecycle",
            json!({"state":state,"error":error}),
        )
        .await?;
        let s = load_session(&tx, id, false)
            .await?
            .expect("existing session");
        tx.commit().await?;
        Ok(s)
    }
    pub async fn expire_active(&self, id: Uuid) -> Result<()> {
        let mut c = self.pool.get().await?;
        let tx = c.transaction().await?;
        let Some(s) = load_session(&tx, id, true).await? else {
            tx.commit().await?;
            return Ok(());
        };
        if let Some(op) = s.active_command {
            let expired:bool=tx.query_one("SELECT state IN ('queued','running') AND deadline_at<clock_timestamp() FROM heartbox_commands WHERE id=$1", &[&op]).await?.get(0);
            if expired {
                tx.execute("UPDATE heartbox_commands SET state='uncertain',cancel_requested=true,result=$2,error='operation deadline expired; execution must not be replayed',updated_at=clock_timestamp() WHERE id=$1", &[&op,&json!({"exit_code":null,"timed_out":true,"cancelled":false,"dropped_bytes":0,"group_started":false,"cleanup_confirmed":false})]).await?;
                let state = if s.state == SessionState::Destroying {
                    "destroying"
                } else {
                    "uncertain"
                };
                tx.execute("UPDATE heartbox_sessions SET state=$2,active_command=NULL,error='operation deadline expired; cleanup is uncertain',updated_at=clock_timestamp() WHERE id=$1", &[&id,&state]).await?;
                event(
                    &tx,
                    id,
                    Some(op),
                    "command.expired",
                    json!({"replay":false}),
                )
                .await?;
            }
        }
        tx.commit().await?;
        Ok(())
    }
}
fn person(who: &Principal) -> Result<Uuid> {
    who.user_id()
        .ok_or_else(|| Error::Denied("Heartbox operations require a signed-in person".into()))
}
fn own(s: &Session, user: Uuid) -> Result<()> {
    if s.owner_id != user {
        Err(Error::Denied(
            "Heartbox session belongs to another person".into(),
        ))
    } else {
        Ok(())
    }
}
fn digest(bytes: &[u8]) -> String {
    format!("{:x}", Sha256::digest(bytes))
}
fn valid_head(head: &str) -> bool {
    matches!(head.len(), 40 | 64)
        && head
            .bytes()
            .all(|c| c.is_ascii_digit() || (b'a'..=b'f').contains(&c))
}
fn bounded_error(error: Option<&str>) -> Option<String> {
    error.map(|e| e.chars().take(2000).collect())
}
fn chunk(bytes: &[u8], offset: usize, limit: usize) -> Result<(&[u8], usize)> {
    if limit == 0 || limit > MAX_CHUNK_BYTES || offset > bytes.len() {
        return Err(Error::Invalid(
            "Heartbox chunk requires a valid offset and 1..=1MiB limit".into(),
        ));
    }
    let end = bytes.len().min(offset.saturating_add(limit));
    Ok((&bytes[offset..end], end))
}
pub(super) async fn current(c: &impl GenericClient, s: &Session, epoch: i64) -> Result<()> {
    if s.epoch != epoch
        || !matches!(
            s.state,
            SessionState::Creating | SessionState::Initializing | SessionState::Ready
        )
    {
        return Err(Error::Conflict(
            "Heartbox session is no longer current".into(),
        ));
    }
    let row=c.query_one("SELECT EXISTS(SELECT 1 FROM team_members WHERE team_id=$1 AND user_id=$2),EXISTS(SELECT 1 FROM machines WHERE id=$3),EXISTS(SELECT 1 FROM machines m JOIN machine_grants g ON g.machine_id=m.id WHERE m.id=$3 AND m.team_id=$1 AND g.user_id=$2 AND g.role IN ('editor','owner') AND NOT EXISTS(SELECT 1 FROM machine_accounts a WHERE a.machine_id=m.id AND a.reprovision_required))", &[&s.team_id,&s.owner_id,&s.resource_id]).await?;
    let exists: bool = row.get(1);
    if !row.get::<_, bool>(0)
        || (exists && !row.get::<_, bool>(2))
        || (!exists && s.state == SessionState::Ready)
    {
        return Err(Error::Denied(
            "Heartbox requires the initiating person's current team and machine editor access"
                .into(),
        ));
    }
    Ok(())
}
pub(super) async fn load_session(
    c: &impl GenericClient,
    id: Uuid,
    lock: bool,
) -> Result<Option<Session>> {
    let query = if lock {
        "SELECT * FROM heartbox_sessions WHERE id=$1 FOR UPDATE"
    } else {
        "SELECT * FROM heartbox_sessions WHERE id=$1"
    };
    let Some(r) = c.query_opt(query, &[&id]).await? else {
        return Ok(None);
    };
    let state: SessionState = serde_json::from_value(json!(r.get::<_, String>("state")))
        .map_err(|error| Error::Internal(format!("invalid stored Heartbox state: {error}")))?;
    Ok(Some(Session {
        id: r.get("id"),
        resource_id: r.get("resource_id"),
        owner_id: r.get("owner_id"),
        team_id: r.get("team_id"),
        team: r.get("team"),
        login: r.get("login"),
        uid: r.get::<_, i32>("uid") as u32,
        epoch: r.get("epoch"),
        state,
        seed_head: r.get("seed_head"),
        image: r.get("image"),
        vcpus: r.get::<_, i32>("vcpus") as u8,
        mem_mib: r.get::<_, i32>("mem_mib") as u32,
        disk_gib: r.get::<_, Option<i32>>("disk_gib").map(|v| v as u32),
        region: r.get("region"),
        generation: r.get("generation"),
        active_command: r.get("active_command"),
        last_artifact: r.get("last_artifact"),
        destroy_receipt: r.get("destroy_receipt"),
        error: r.get("error"),
        created_at_ms: timestamp_ms(&r, "created_at"),
        updated_at_ms: timestamp_ms(&r, "updated_at"),
        request_sha256: r.get("request_sha256"),
    }))
}
async fn load_command(c: &impl GenericClient, id: Uuid, op: Uuid) -> Result<Option<Command>> {
    let Some(r) = c
        .query_opt(
            "SELECT * FROM heartbox_commands WHERE session_id=$1 AND id=$2",
            &[&id, &op],
        )
        .await?
    else {
        return Ok(None);
    };
    let kind: CommandKind = serde_json::from_value(json!(r.get::<_, String>("kind")))?;
    let result = r
        .get::<_, Option<Value>>("result")
        .unwrap_or_else(|| json!({}));
    let stdout: Vec<u8> = r.get("stdout");
    let stderr: Vec<u8> = r.get("stderr");
    Ok(Some(Command {
        id: r.get("id"),
        session_id: r.get("session_id"),
        epoch: r.get("epoch"),
        generation: r.get("generation"),
        kind,
        state: r.get("state"),
        cancel_requested: r.get("cancel_requested"),
        timeout_secs: r.get::<_, i32>("timeout_secs") as u32,
        exit_code: result["exit_code"]
            .as_i64()
            .and_then(|v| i32::try_from(v).ok()),
        timed_out: result["timed_out"].as_bool().unwrap_or(false),
        cancelled: result["cancelled"].as_bool().unwrap_or(false),
        dropped_bytes: result["dropped_bytes"].as_u64().unwrap_or(0) as usize,
        group_started: result["group_started"].as_bool().unwrap_or(false),
        cleanup_confirmed: result["cleanup_confirmed"].as_bool().unwrap_or(false),
        stdout_base64: STANDARD.encode(&stdout[..stdout.len().min(PREVIEW_BYTES)]),
        stderr_base64: STANDARD.encode(&stderr[..stderr.len().min(PREVIEW_BYTES)]),
        stdout_bytes: stdout.len(),
        stderr_bytes: stderr.len(),
        error: r.get("error"),
        artifact_id: r.get("artifact_id"),
        created_at_ms: timestamp_ms(&r, "created_at"),
        updated_at_ms: timestamp_ms(&r, "updated_at"),
        payload: r.get("payload"),
        request_sha256: r.get("request_sha256"),
    }))
}
fn artifact_row(r: &Row) -> Artifact {
    Artifact {
        id: r.get("id"),
        session_id: r.get("session_id"),
        command_id: r.get("command_id"),
        generation: r.get("generation"),
        sha256: r.get("sha256"),
        total_bytes: r.get::<_, i64>("total_bytes") as usize,
        manifest: r.get("manifest"),
    }
}
async fn event(
    c: &impl GenericClient,
    id: Uuid,
    op: Option<Uuid>,
    kind: &str,
    detail: Value,
) -> Result<()> {
    c.execute(
        "INSERT INTO heartbox_events(session_id,command_id,kind,detail) VALUES($1,$2,$3,$4)",
        &[&id, &op, &kind, &detail],
    )
    .await?;
    Ok(())
}

fn timestamp_ms(row: &Row, column: &str) -> u64 {
    let instant: std::time::SystemTime = row.get(column);
    u64::try_from(
        instant
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap_or_default()
            .as_millis(),
    )
    .unwrap_or(u64::MAX)
}
