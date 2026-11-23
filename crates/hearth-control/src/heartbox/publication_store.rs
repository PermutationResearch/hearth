//! Durable canonical admission and observations. This module never performs host effects.
use super::HeartboxStore;
use super::publication_types::{Project, Publication};
use crate::db::GenericClient;
use crate::principal::Principal;
use crate::{Error, Result};
use deadpool_postgres::Pool;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use tokio_postgres::Row;
use uuid::Uuid;

const BUSY: &str = "('queued','preparing','verified','reconciling','uncertain')";
enum CompletionRole {
    Preparing,
    Effect,
    Observation,
}
impl CompletionRole {
    fn accepts(&self, state: &str) -> bool {
        match self {
            Self::Preparing => state == "preparing",
            Self::Effect => matches!(state, "queued" | "preparing" | "verified"),
            Self::Observation => state == "reconciling",
        }
    }
}
struct PublicationUpdate<'a> {
    role: CompletionRole,
    state: Option<&'a str>,
    artifact: Option<Value>,
    evidence: Option<Value>,
    receipt: Option<Value>,
    error: Option<&'a str>,
}
impl PublicationUpdate<'_> {
    fn new(role: CompletionRole) -> Self {
        Self {
            role,
            state: None,
            artifact: None,
            evidence: None,
            receipt: None,
            error: None,
        }
    }
}

#[derive(Clone)]
pub struct PublicationStore {
    pub pool: Pool,
}
impl PublicationStore {
    pub fn new(pool: Pool) -> Self {
        Self { pool }
    }
    /// The manifest hash of a review this person may see. A review never changes once
    /// stored, so this is the hash an import of it will publish.
    pub async fn review_manifest(
        &self,
        who: &Principal,
        session: Uuid,
        review: Uuid,
    ) -> Result<String> {
        HeartboxStore::new(self.pool.clone())
            .get(who, session)
            .await?;
        Ok(self
            .pool
            .get()
            .await?
            .query_opt(
                "SELECT manifest_sha256 FROM heartbox_reviews WHERE id=$1 AND session_id=$2",
                &[&review, &session],
            )
            .await?
            .ok_or_else(|| Error::NotFound("Heartbox review not found".into()))?
            .get(0))
    }
    pub async fn admit_import(
        &self,
        who: &Principal,
        session: Uuid,
        review: Uuid,
        id: Uuid,
        project: &Project,
        timeout_secs: u32,
    ) -> Result<(Publication, bool)> {
        project.validate()?;
        validate_request(id, timeout_secs)?;
        let source = HeartboxStore::new(self.pool.clone())
            .get(who, session)
            .await?;
        let hash = digest(&serde_json::to_vec(
            &json!({"session":session,"review":review,"project":project.name}),
        )?);
        let mut c = self.pool.get().await?;
        let tx = c.transaction().await?;
        tx.query_one(
            "SELECT pg_advisory_xact_lock(hashtextextended($1,0))",
            &[&format!("hearth-heartbox-publication:{id}")],
        )
        .await?;
        if let Some(old) = load(&tx, id).await? {
            own(&old, who, session)?;
            if old.request_sha256 != hash {
                return Err(Error::Conflict(
                    "publication ID already names different arguments".into(),
                ));
            }
            tx.commit().await?;
            return Ok((old, false));
        }
        // The review is immutable; perform this owner-scoped lookup before effects,
        // using this transaction rather than acquiring another pool connection.
        let package: Vec<u8> = tx
            .query_opt(
                "SELECT package FROM heartbox_reviews WHERE id=$1 AND session_id=$2",
                &[&review, &session],
            )
            .await?
            .ok_or_else(|| Error::NotFound("Heartbox review not found".into()))?
            .get(0);
        let package: super::review_types::ReviewPackage = serde_json::from_slice(&package)?;
        if package.files.iter().all(|f| match (&f.before, &f.after) {
            (None, None) => true,
            (Some(a), Some(b)) => a.sha256 == b.sha256 && a.mode == b.mode,
            _ => false,
        }) {
            return Err(Error::Conflict(
                "unchanged review has no importable changes".into(),
            ));
        }
        let target = serde_json::to_value(project)?;
        // Source history remains readable after disposal; current canonical access
        // and the original admitted person identity authorize this new effect.
        let provisional = Publication {
            id,
            session_id: session,
            owner_id: source.owner_id,
            team_id: source.team_id,
            team: source.team,
            login: source.login,
            uid: source.uid,
            epoch: source.epoch,
            review_id: Some(review),
            reverse_of: None,
            project: project.clone(),
            state: "queued".into(),
            cancel_requested: false,
            observation_cancel_requested: false,
            artifact_receipt: None,
            evidence: None,
            receipt: None,
            error: None,
            deadline_at_ms: 0,
            created_at_ms: 0,
            updated_at_ms: 0,
            request_sha256: hash.clone(),
        };
        authorize(&tx, &provisional).await?;
        admission(&tx, project).await?;
        tx.execute("INSERT INTO heartbox_publications(id,session_id,owner_id,team_id,team,login,uid,epoch,review_id,machine_id,repository,project,request_sha256,deadline_at) VALUES($1,$2,$3,$4,$5,$6,$7,$8,$9,$10,$11,$12,$13,clock_timestamp()+make_interval(secs=>$14))", &[&id,&session,&provisional.owner_id,&provisional.team_id,&provisional.team,&provisional.login,&(provisional.uid as i32),&provisional.epoch,&review,&project.machine,&project.repository,&target,&hash,&(f64::from(timeout_secs)+30.0)]).await?;
        event(
            &tx,
            &provisional,
            "publication.admitted",
            json!({"review":review,"project":project.name}),
        )
        .await?;
        let record = load(&tx, id).await?.expect("inserted publication");
        tx.commit().await?;
        Ok((record, true))
    }
    pub async fn admit_undo(
        &self,
        who: &Principal,
        session: Uuid,
        original: Uuid,
        id: Uuid,
        project: &Project,
        timeout_secs: u32,
    ) -> Result<(Publication, bool)> {
        validate_request(id, timeout_secs)?;
        let hash = digest(&serde_json::to_vec(
            &json!({"session":session,"reverse_of":original}),
        )?);
        let mut c = self.pool.get().await?;
        let tx = c.transaction().await?;
        tx.query_one(
            "SELECT pg_advisory_xact_lock(hashtextextended($1,0))",
            &[&format!("hearth-heartbox-publication:{id}")],
        )
        .await?;
        if let Some(old) = load(&tx, id).await? {
            own(&old, who, session)?;
            if old.request_sha256 != hash {
                return Err(Error::Conflict(
                    "publication ID already names different arguments".into(),
                ));
            }
            tx.commit().await?;
            return Ok((old, false));
        }
        project.validate()?;
        let old = load(&tx, original)
            .await?
            .ok_or_else(|| Error::NotFound("original publication not found".into()))?;
        own(&old, who, session)?;
        if old.state != "published" || old.evidence.is_none() || old.receipt.is_none() {
            return Err(Error::Conflict(
                "undo requires an independently observed published operation".into(),
            ));
        }
        if project.name != old.project.name
            || project.machine != old.project.machine
            || project.repository != old.project.repository
            || project.target_ref != old.project.target_ref
            || project.artifact_root != old.project.artifact_root
        {
            return Err(Error::Conflict(
                "undo must retain the original canonical target identity".into(),
            ));
        }
        authorize(&tx, &old).await?;
        admission(&tx, project).await?;
        // A new reverse operation captures current operator verification policy.
        let project = serde_json::to_value(project)?;
        tx.execute("INSERT INTO heartbox_publications(id,session_id,owner_id,team_id,team,login,uid,epoch,reverse_of,machine_id,repository,project,request_sha256,deadline_at) VALUES($1,$2,$3,$4,$5,$6,$7,$8,$9,$10,$11,$12,$13,clock_timestamp()+make_interval(secs=>$14))", &[&id,&session,&old.owner_id,&old.team_id,&old.team,&old.login,&(old.uid as i32),&old.epoch,&original,&old.project.machine,&old.project.repository,&project,&hash,&(f64::from(timeout_secs)+30.0)]).await?;
        let record = load(&tx, id).await?.expect("inserted reverse publication");
        event(
            &tx,
            &record,
            "publication.undo_admitted",
            json!({"reverse_of":original}),
        )
        .await?;
        tx.commit().await?;
        Ok((record, true))
    }
    pub async fn get(&self, who: &Principal, session: Uuid, id: Uuid) -> Result<Publication> {
        let record = self.raw(session, id).await?;
        own(&record, who, session)?;
        self.expire(session, id).await?;
        self.raw(session, id).await
    }
    pub async fn record(&self, session: Uuid, id: Uuid) -> Result<Publication> {
        self.expire(session, id).await?;
        self.raw(session, id).await
    }
    async fn raw(&self, session: Uuid, id: Uuid) -> Result<Publication> {
        let record = load(&*self.pool.get().await?, id)
            .await?
            .ok_or_else(|| Error::NotFound("Heartbox publication not found".into()))?;
        if record.session_id != session {
            return Err(Error::NotFound("Heartbox publication not found".into()));
        }
        Ok(record)
    }
    pub async fn claim(&self, session: Uuid, id: Uuid) -> Result<Publication> {
        self.expire(session, id).await?;
        let mut c = self.pool.get().await?;
        let tx = c.transaction().await?;
        let p = locked(&tx, session, id).await?;
        if p.state != "queued" || p.cancel_requested {
            return Err(Error::Conflict(
                "publication is no longer queued; execution must not be replayed".into(),
            ));
        }
        authorize(&tx, &p).await?;
        tx.execute("UPDATE heartbox_publications SET state='preparing',updated_at=clock_timestamp() WHERE id=$1", &[&id]).await?;
        event(&tx, &p, "publication.claimed", json!({})).await?;
        let p = load(&tx, id).await?.expect("claimed publication");
        tx.commit().await?;
        Ok(p)
    }
    pub async fn require_current(&self, session: Uuid, id: Uuid) -> Result<Publication> {
        self.expire(session, id).await?;
        let c = self.pool.get().await?;
        let p = load(&*c, id)
            .await?
            .ok_or_else(|| Error::NotFound("Heartbox publication not found".into()))?;
        if p.session_id != session
            || !matches!(
                p.state.as_str(),
                "queued" | "preparing" | "verified" | "reconciling"
            )
            || cancelled(&p)
        {
            return Err(Error::Conflict(
                "publication authority is no longer current".into(),
            ));
        }
        authorize(&*c, &p).await?;
        Ok(p)
    }
    pub async fn cancel(&self, who: &Principal, session: Uuid, id: Uuid) -> Result<Publication> {
        let mut c = self.pool.get().await?;
        let tx = c.transaction().await?;
        let p = locked(&tx, session, id).await?;
        own(&p, who, session)?;
        if p.busy()
            && (p.state == "reconciling" && !p.observation_cancel_requested || !p.cancel_requested)
        {
            tx.execute("UPDATE heartbox_publications SET state=CASE WHEN state='queued' THEN 'cancelled' ELSE state END,cancel_requested=true,observation_cancel_requested=CASE WHEN state='reconciling' THEN true ELSE observation_cancel_requested END,updated_at=clock_timestamp() WHERE id=$1", &[&id]).await?;
            event(&tx, &p, "publication.cancel_requested", json!({})).await?;
        }
        let p = load(&tx, id).await?.expect("existing publication");
        tx.commit().await?;
        Ok(p)
    }
    pub async fn request_cancelled(&self, session: Uuid, id: Uuid) -> Result<bool> {
        let p = self.record(session, id).await?;
        Ok(cancelled(&p)
            || !matches!(
                p.state.as_str(),
                "queued" | "preparing" | "verified" | "reconciling"
            ))
    }
    /// Persist the immutable received artifact independently of verification.
    pub async fn record_receipt(
        &self,
        session: Uuid,
        id: Uuid,
        receipt: &crate::fleet::integration::ArtifactReceipt,
    ) -> Result<Publication> {
        let p = self.record(session, id).await?;
        let dir = format!(
            "{}/{}-{}",
            p.project.artifact_root.trim_end_matches('/'),
            id,
            p.epoch
        );
        if receipt.attempt != id
            || receipt.epoch != p.epoch
            || receipt.bundle_bytes == 0
            || receipt.bundle_bytes > 64 * 1024 * 1024
            || receipt.bundle_path != format!("{dir}/proposal.bundle")
            || receipt.receipt_path != format!("{dir}/receipt.json")
            || !valid_digest(&receipt.bundle_sha256)
            || !valid_digest(&receipt.manifest_sha256)
        {
            return Err(Error::Conflict(
                "artifact receipt differs from admitted publication".into(),
            ));
        }
        self.update(
            session,
            id,
            PublicationUpdate {
                artifact: Some(serde_json::to_value(receipt)?),
                ..PublicationUpdate::new(CompletionRole::Preparing)
            },
        )
        .await
    }
    pub async fn record_verified(
        &self,
        session: Uuid,
        id: Uuid,
        evidence: Value,
    ) -> Result<Publication> {
        if evidence.as_object().map(|o| o.len()) != Some(6)
            || evidence["status"] != 0
            || evidence["candidate"]["proposal"]["attempt"] != json!(id)
        {
            return Err(Error::Invalid(
                "verified publication requires bound sealed-candidate evidence".into(),
            ));
        }
        self.update(
            session,
            id,
            PublicationUpdate {
                state: Some("verified"),
                evidence: Some(evidence),
                ..PublicationUpdate::new(CompletionRole::Preparing)
            },
        )
        .await
    }
    pub async fn stage(&self, session: Uuid, id: Uuid, state: &str) -> Result<Publication> {
        if state != "preparing" {
            return Err(Error::Invalid("invalid publication stage".into()));
        }
        self.update(
            session,
            id,
            PublicationUpdate {
                state: Some(state),
                ..PublicationUpdate::new(CompletionRole::Preparing)
            },
        )
        .await
    }
    pub async fn finish(
        &self,
        session: Uuid,
        id: Uuid,
        state: &str,
        error: Option<&str>,
        receipt: Option<Value>,
    ) -> Result<Publication> {
        if !matches!(
            state,
            "uncertain" | "published" | "not_published" | "rejected" | "conflict" | "cancelled"
        ) {
            return Err(Error::Invalid("invalid publication outcome".into()));
        }
        self.update(
            session,
            id,
            PublicationUpdate {
                state: Some(state),
                receipt,
                error,
                ..PublicationUpdate::new(CompletionRole::Effect)
            },
        )
        .await
    }
    /// Completion from an explicitly admitted read-only reconciliation task.
    pub async fn finish_observation(
        &self,
        session: Uuid,
        id: Uuid,
        state: &str,
        error: Option<&str>,
        receipt: Option<Value>,
    ) -> Result<Publication> {
        if !matches!(state, "uncertain" | "published" | "not_published") {
            return Err(Error::Invalid(
                "invalid publication observation outcome".into(),
            ));
        }
        self.update(
            session,
            id,
            PublicationUpdate {
                state: Some(state),
                receipt,
                error,
                ..PublicationUpdate::new(CompletionRole::Observation)
            },
        )
        .await
    }
    async fn update(
        &self,
        session: Uuid,
        id: Uuid,
        update: PublicationUpdate<'_>,
    ) -> Result<Publication> {
        let PublicationUpdate {
            role,
            state,
            artifact,
            evidence,
            receipt,
            error,
        } = update;
        self.expire(session, id).await?;
        let mut c = self.pool.get().await?;
        let tx = c.transaction().await?;
        let p = locked(&tx, session, id).await?;
        // Deadline uncertainty cannot be overwritten by a late mutation callback.
        // Only an explicitly claimed observation may resolve it.
        if !role.accepts(&p.state) {
            event(&tx,&p,"publication.late_evidence",json!({"state":state,"artifact_receipt":artifact,"evidence":evidence,"receipt":receipt,"error":bounded(error)})).await?;
            tx.commit().await?;
            return Ok(p);
        }
        if let (Some(old), Some(new)) = (&p.artifact_receipt, &artifact)
            && old != new
        {
            return Err(Error::Conflict("artifact receipt is immutable".into()));
        }
        if let (Some(old), Some(new)) = (&p.evidence, &evidence)
            && old != new
        {
            return Err(Error::Conflict("verified evidence is immutable".into()));
        }
        if let (Some(old), Some(new)) = (&p.receipt, &receipt)
            && old != new
        {
            return Err(Error::Conflict("publication receipt is immutable".into()));
        }
        let next = state.unwrap_or(p.state.as_str());
        if next == "verified"
            && (p.artifact_receipt.is_none() && artifact.is_none()
                || p.evidence.is_none() && evidence.is_none())
        {
            return Err(Error::Conflict("verification requires its immutable received artifact and sealed candidate evidence".into()));
        }
        if next == "published" {
            let proof = evidence
                .as_ref()
                .or(p.evidence.as_ref())
                .ok_or_else(|| Error::Conflict("publication has no verification proof".into()))?;
            let observed = receipt.as_ref().or(p.receipt.as_ref()).ok_or_else(|| {
                Error::Conflict("publication has no independent observation receipt".into())
            })?;
            if p.artifact_receipt.is_none() && artifact.is_none()
                || observed["candidate"] != proof["candidate"]["commit"]
                || observed["expected_parent"] != proof["candidate"]["parent"]
                || !observed["observed_target"]
                    .as_str()
                    .is_some_and(super::review_types::oid)
                || !matches!(
                    observed["state"].as_str(),
                    Some("published" | "already_published")
                )
            {
                return Err(Error::Conflict(
                    "observed publication receipt differs from the verified candidate".into(),
                ));
            }
        }
        tx.execute("UPDATE heartbox_publications SET state=$2,artifact_receipt=COALESCE($3,artifact_receipt),evidence=COALESCE($4,evidence),receipt=COALESCE($5,receipt),error=$6,updated_at=clock_timestamp() WHERE id=$1", &[&id,&next,&artifact,&evidence,&receipt,&bounded(error)]).await?;
        event(
            &tx,
            &p,
            "publication.observed",
            json!({"state":next,"receipt":receipt,"error":bounded(error)}),
        )
        .await?;
        let p = load(&tx, id).await?.expect("updated publication");
        tx.commit().await?;
        Ok(p)
    }
    pub async fn begin_reconcile(
        &self,
        who: &Principal,
        session: Uuid,
        id: Uuid,
    ) -> Result<(Publication, bool)> {
        self.expire(session, id).await?;
        let mut c = self.pool.get().await?;
        let tx = c.transaction().await?;
        let p = locked(&tx, session, id).await?;
        own(&p, who, session)?;
        if p.state == "reconciling" {
            tx.commit().await?;
            return Ok((p, false));
        }
        if p.state != "uncertain" {
            return Err(Error::Conflict(
                "only uncertain publication can be reconciled".into(),
            ));
        }
        authorize(&tx, &p).await?;
        // Observation may proceed after the original effect was cancelled. Its
        // executor still watches current canonical authority and its own deadline.
        tx.execute("UPDATE heartbox_publications SET state='reconciling',observation_cancel_requested=false,deadline_at=clock_timestamp()+interval '150 seconds',updated_at=clock_timestamp() WHERE id=$1", &[&id]).await?;
        event(&tx, &p, "publication.reconcile_requested", json!({})).await?;
        let p = load(&tx, id).await?.expect("reconciling publication");
        tx.commit().await?;
        Ok((p, true))
    }
    pub async fn expire(&self, session: Uuid, id: Uuid) -> Result<()> {
        let mut c = self.pool.get().await?;
        let tx = c.transaction().await?;
        let p = locked(&tx, session, id).await?;
        let expired: bool = tx
            .query_one(
                "SELECT deadline_at<clock_timestamp() FROM heartbox_publications WHERE id=$1",
                &[&id],
            )
            .await?
            .get(0);
        if expired
            && matches!(
                p.state.as_str(),
                "queued" | "preparing" | "verified" | "reconciling"
            )
        {
            tx.execute("UPDATE heartbox_publications SET state='uncertain',error='publication deadline expired; effects require observation and must not be replayed',updated_at=clock_timestamp() WHERE id=$1", &[&id]).await?;
            event(&tx, &p, "publication.expired", json!({"replay":false})).await?;
        }
        tx.commit().await?;
        Ok(())
    }
}
fn validate_request(id: Uuid, timeout: u32) -> Result<()> {
    if id.is_nil() || !(1..=7200).contains(&timeout) {
        return Err(Error::Invalid(
            "publication requires an ID and bounded 1..=7200 second deadline".into(),
        ));
    }
    Ok(())
}
fn digest(bytes: &[u8]) -> String {
    format!("{:x}", Sha256::digest(bytes))
}
fn bounded(error: Option<&str>) -> Option<String> {
    error.map(|e| e.chars().take(2000).collect())
}
fn own(p: &Publication, who: &Principal, session: Uuid) -> Result<()> {
    if p.session_id != session || who.user_id() != Some(p.owner_id) {
        return Err(Error::Denied(
            "Heartbox publication belongs to another initiating person".into(),
        ));
    }
    Ok(())
}
async fn authorize(c: &impl GenericClient, p: &Publication) -> Result<()> {
    let row=c.query_one("SELECT EXISTS(SELECT 1 FROM team_members WHERE team_id=$1 AND user_id=$2),EXISTS(SELECT 1 FROM users WHERE id=$2 AND unix_name=$3 AND unix_uid=$4),EXISTS(SELECT 1 FROM machines m JOIN machine_grants g ON g.machine_id=m.id WHERE m.id=$5 AND m.team_id=$1 AND g.user_id=$2 AND g.role IN ('editor','owner') AND NOT EXISTS(SELECT 1 FROM machine_accounts a WHERE a.machine_id=m.id AND a.reprovision_required) AND NOT EXISTS(SELECT 1 FROM heartbox_sessions s WHERE s.resource_id=m.id) AND NOT EXISTS(SELECT 1 FROM fleet_environments e WHERE e.backend='heartbox' AND e.attempt_id=m.id))", &[&p.team_id,&p.owner_id,&p.login,&(p.uid as i32),&p.project.machine]).await?;
    if !row.get::<_, bool>(0) || !row.get::<_, bool>(1) || !row.get::<_, bool>(2) {
        return Err(Error::Denied("publication requires the admitted person's current team, Unix identity and canonical machine editor access".into()));
    }
    Ok(())
}
async fn admission(c: &impl GenericClient, project: &Project) -> Result<()> {
    c.query_one(
        "SELECT pg_advisory_xact_lock(hashtextextended($1,0))",
        &[&format!("{}:{}", project.machine, project.repository)],
    )
    .await?;
    let busy:bool=c.query_one(&format!("SELECT EXISTS(SELECT 1 FROM heartbox_publications WHERE machine_id=$1 AND repository=$2 AND state IN {BUSY}) OR EXISTS(SELECT 1 FROM fleet_integrations g JOIN fleet_attempts a ON a.id=g.attempt_id JOIN fleet_items i ON i.id=a.item_id JOIN fleet_runs r ON r.id=i.run_id WHERE r.machine_id=$1 AND r.repo=$2 AND g.state IN ('preparing','verified','uncertain'))"), &[&project.machine,&project.repository]).await?.get(0);
    if busy {
        return Err(Error::Conflict(
            "repository already has an integration in progress".into(),
        ));
    }
    Ok(())
}
async fn locked(c: &impl GenericClient, session: Uuid, id: Uuid) -> Result<Publication> {
    let p = c
        .query_opt(
            "SELECT * FROM heartbox_publications WHERE id=$1 AND session_id=$2 FOR UPDATE",
            &[&id, &session],
        )
        .await?
        .ok_or_else(|| Error::NotFound("Heartbox publication not found".into()))?;
    row(&p)
}
async fn load(c: &impl GenericClient, id: Uuid) -> Result<Option<Publication>> {
    c.query_opt("SELECT * FROM heartbox_publications WHERE id=$1", &[&id])
        .await?
        .map(|r| row(&r))
        .transpose()
}
fn row(r: &Row) -> Result<Publication> {
    Ok(Publication {
        id: r.get("id"),
        session_id: r.get("session_id"),
        owner_id: r.get("owner_id"),
        team_id: r.get("team_id"),
        team: r.get("team"),
        login: r.get("login"),
        uid: r.get::<_, i32>("uid") as u32,
        epoch: r.get("epoch"),
        review_id: r.get("review_id"),
        reverse_of: r.get("reverse_of"),
        project: serde_json::from_value(r.get("project"))?,
        state: r.get("state"),
        cancel_requested: r.get("cancel_requested"),
        observation_cancel_requested: r.get("observation_cancel_requested"),
        artifact_receipt: r.get("artifact_receipt"),
        evidence: r.get("evidence"),
        receipt: r.get("receipt"),
        error: r.get("error"),
        deadline_at_ms: timestamp(r, "deadline_at"),
        created_at_ms: timestamp(r, "created_at"),
        updated_at_ms: timestamp(r, "updated_at"),
        request_sha256: r.get("request_sha256"),
    })
}
fn timestamp(r: &Row, name: &str) -> u64 {
    let t: std::time::SystemTime = r.get(name);
    u64::try_from(
        t.duration_since(std::time::UNIX_EPOCH)
            .unwrap_or_default()
            .as_millis(),
    )
    .unwrap_or(u64::MAX)
}
async fn event(c: &impl GenericClient, p: &Publication, kind: &str, detail: Value) -> Result<()> {
    c.execute(
        "INSERT INTO heartbox_events(session_id,kind,detail) VALUES($1,$2,$3)",
        &[
            &p.session_id,
            &kind,
            &json!({"publication":p.id,"detail":detail}),
        ],
    )
    .await?;
    Ok(())
}

fn cancelled(p: &Publication) -> bool {
    if p.state == "reconciling" {
        p.observation_cancel_requested
    } else {
        p.cancel_requested
    }
}
fn valid_digest(s: &str) -> bool {
    s.len() == 64
        && s.bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
}
