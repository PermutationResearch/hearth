//! Immutable, owner-readable selected-file review packages, independent of guest lifetime.
use super::HeartboxStore;
use super::review_types::ReviewPackage;
use super::types::SessionState;
use crate::db::GenericClient;
use crate::principal::Principal;
use crate::{Error, Result};
use base64::Engine;
use base64::engine::general_purpose::STANDARD;
use deadpool_postgres::Pool;
use serde_json::{Value, json};
use uuid::Uuid;

/// The exact selected file image within a retained review.
#[derive(Clone, Copy)]
pub struct ReviewFileSelection<'a> {
    pub path: &'a str,
    pub side: &'a str,
}

#[derive(Clone)]
pub struct ReviewStore {
    pub pool: Pool,
}
impl ReviewStore {
    pub fn new(pool: Pool) -> Self {
        Self { pool }
    }
    pub async fn persist(
        &self,
        session: Uuid,
        review: Uuid,
        package: &ReviewPackage,
    ) -> Result<Value> {
        package.validate()?;
        if package.session_id != session || package.review_id != review {
            return Err(Error::Conflict(
                "review package identity differs from admitted command".into(),
            ));
        }
        let bytes = package.canonical_bytes()?;
        let metadata = package.metadata()?;
        let hash = metadata["sha256"]
            .as_str()
            .ok_or_else(|| Error::Invalid("review metadata has no package digest".into()))?;
        let manifest = metadata["manifest_sha256"]
            .as_str()
            .ok_or_else(|| Error::Invalid("review metadata has no manifest digest".into()))?;
        let mut c = self.pool.get().await?;
        let tx = c.transaction().await?;
        let s = super::store::load_session(&tx, session, true)
            .await?
            .ok_or_else(|| Error::NotFound("Heartbox session not found".into()))?;
        if let Some(old) = tx
            .query_opt(
                "SELECT package,metadata FROM heartbox_reviews WHERE id=$1 AND session_id=$2",
                &[&review, &session],
            )
            .await?
        {
            if old.get::<_, Vec<u8>>(0) != bytes {
                return Err(Error::Conflict(
                    "review ID already contains different immutable bytes".into(),
                ));
            }
            let metadata = old.get(1);
            tx.commit().await?;
            return Ok(metadata);
        }
        super::store::current(&tx, &s, s.epoch).await?;
        let identity: bool = tx
            .query_one(
                "SELECT EXISTS(SELECT 1 FROM users WHERE id=$1 AND unix_name=$2 AND unix_uid=$3)",
                &[&s.owner_id, &s.login, &(s.uid as i32)],
            )
            .await?
            .get(0);
        if !identity {
            return Err(Error::Denied(
                "review capture identity differs from the admitted person".into(),
            ));
        }
        if s.state != SessionState::Ready {
            return Err(Error::Conflict(
                "review capture requires a ready session".into(),
            ));
        }
        let command=tx.query_opt("SELECT generation,epoch,kind,state,cancel_requested,payload FROM heartbox_commands WHERE id=$1 AND session_id=$2", &[&review,&session]).await?.ok_or_else(||Error::NotFound("review command not found".into()))?;
        let selected: Vec<String> = package.files.iter().map(|f| f.path.clone()).collect();
        if s.seed_head != package.base
            || s.generation != package.generation
            || s.active_command != Some(review)
            || command.get::<_, i64>(0) != package.generation
            || command.get::<_, i64>(1) != s.epoch
            || command.get::<_, String>(2) != "review"
            || command.get::<_, String>(3) != "running"
            || command.get::<_, bool>(4)
            || command.get::<_, Value>(5)["paths"] != json!(selected)
        {
            return Err(Error::Conflict(
                "review requires the active, uncancelled current-generation selected-file command"
                    .into(),
            ));
        }
        tx.execute("INSERT INTO heartbox_reviews(id,session_id,command_id,generation,base,head,manifest_sha256,sha256,package,metadata) VALUES($1,$2,$1,$3,$4,$5,$6,$7,$8,$9)", &[&review,&session,&package.generation,&package.base,&package.head,&manifest,&hash,&bytes,&metadata]).await?;
        tx.execute("INSERT INTO heartbox_events(session_id,command_id,kind,detail) VALUES($1,$2,'review.stored',$3)", &[&session,&review,&json!({"review":review,"sha256":hash,"generation":package.generation})]).await?;
        tx.commit().await?;
        Ok(metadata)
    }
    pub async fn get(&self, who: &Principal, session: Uuid, review: Uuid) -> Result<Value> {
        HeartboxStore::new(self.pool.clone())
            .get(who, session)
            .await?;
        Ok(self
            .pool
            .get()
            .await?
            .query_opt(
                "SELECT metadata FROM heartbox_reviews WHERE id=$1 AND session_id=$2",
                &[&review, &session],
            )
            .await?
            .ok_or_else(|| Error::NotFound("Heartbox review not found".into()))?
            .get(0))
    }
    async fn bytes(&self, who: &Principal, session: Uuid, review: Uuid) -> Result<Vec<u8>> {
        HeartboxStore::new(self.pool.clone())
            .get(who, session)
            .await?;
        Ok(self
            .pool
            .get()
            .await?
            .query_opt(
                "SELECT package FROM heartbox_reviews WHERE id=$1 AND session_id=$2",
                &[&review, &session],
            )
            .await?
            .ok_or_else(|| Error::NotFound("Heartbox review not found".into()))?
            .get(0))
    }
    pub async fn package(
        &self,
        who: &Principal,
        session: Uuid,
        review: Uuid,
    ) -> Result<ReviewPackage> {
        Ok(serde_json::from_slice(
            &self.bytes(who, session, review).await?,
        )?)
    }
    pub async fn content_chunk(
        &self,
        who: &Principal,
        session: Uuid,
        review: Uuid,
        offset: usize,
        limit: usize,
    ) -> Result<Value> {
        let bytes = self.bytes(who, session, review).await?;
        chunk(&bytes, offset, limit)
    }
    pub async fn file_chunk(
        &self,
        who: &Principal,
        session: Uuid,
        review: Uuid,
        selection: ReviewFileSelection<'_>,
        offset: usize,
        limit: usize,
    ) -> Result<Value> {
        let ReviewFileSelection { path, side } = selection;
        let package = self.package(who, session, review).await?;
        let file = package
            .files
            .iter()
            .find(|f| f.path == path)
            .ok_or_else(|| Error::NotFound("path is not selected in this review".into()))?;
        let image = match side {
            "before" => &file.before,
            "after" => &file.after,
            _ => return Err(Error::Invalid("review side must be before or after".into())),
        }
        .as_ref()
        .ok_or_else(|| Error::NotFound("selected file has no image on this side".into()))?;
        let bytes = STANDARD
            .decode(&image.content_base64)
            .map_err(|_| Error::Invalid("retained review file has invalid base64".into()))?;
        let mut result = chunk(&bytes, offset, limit)?;
        result["sha256"] = json!(image.sha256);
        Ok(result)
    }
}
fn chunk(bytes: &[u8], offset: usize, limit: usize) -> Result<Value> {
    use sha2::{Digest, Sha256};
    if limit == 0 || limit > super::types::MAX_CHUNK_BYTES || offset > bytes.len() {
        return Err(Error::Invalid(
            "review chunk requires a valid offset and 1..=1MiB limit".into(),
        ));
    }
    let end = offset.saturating_add(limit).min(bytes.len());
    Ok(
        json!({"data_base64":STANDARD.encode(&bytes[offset..end]),"offset":offset,"next_offset":end,"total_bytes":bytes.len(),"sha256":format!("{:x}",Sha256::digest(bytes))}),
    )
}
