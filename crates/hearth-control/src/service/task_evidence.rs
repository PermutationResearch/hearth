//! Source-authorized task evidence. A link never verifies a claim.
use super::{Control, Target};
use crate::authz::Action;
use crate::db::GenericClient;
use crate::hostrpc::HostRpc;
use crate::principal::Principal;
use crate::{Error, Result, tasks};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use uuid::Uuid;

/// A note or conversation memory selected as a task evidence claim.
#[derive(Debug, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum EvidenceSource {
    Note {
        note_id: i64,
    },
    Memory {
        thread_id: Uuid,
        level: i32,
        idx: i64,
        source_seq: i64,
    },
}

#[derive(Serialize)]
#[serde(rename_all = "snake_case")]
enum EvidenceStatus {
    Asserted,
    Verified,
}

#[derive(Serialize)]
struct Item {
    id: Uuid,
    title: String,
    excerpt: String,
    status: EvidenceStatus,
    source: serde_json::Value,
}

impl<R: HostRpc> Control<R> {
    async fn may_view_thread(&self, who: &Principal, thread: Uuid) -> Result<bool> {
        let client = self.pool.get().await?;
        let row = client
            .query_opt(
                "SELECT team_id, machine_id FROM threads WHERE id=$1",
                &[&thread],
            )
            .await?;
        drop(client);
        let Some(row) = row else { return Ok(false) };
        self.require_quietly(
            who,
            Action::ViewThread,
            Target {
                team: Some(row.get(0)),
                machine: Some(row.get(1)),
                host: None,
            },
        )
        .await
    }

    async fn source(
        &self,
        who: &Principal,
        scope: tasks::Scope,
        source: &EvidenceSource,
        team: &str,
    ) -> Result<Option<(String, String, serde_json::Value)>> {
        let client = self.pool.get().await?;
        match source {
            EvidenceSource::Note { note_id } => {
                let row = client.query_opt("SELECT kind, team_id, person_id, text FROM notes WHERE id=$1 AND removed_at IS NULL", &[note_id]).await?;
                let Some(row) = row else { return Ok(None) };
                let kind: String = row.get(0);
                let owner_team: Option<Uuid> = row.get(1);
                let owner_person: Option<Uuid> = row.get(2);
                if !(kind == "team" && owner_team == Some(scope.team)
                    || kind == "person" && owner_person == who.user_id())
                {
                    return Ok(None);
                }
                let text: String = row.get(3);
                let source = if kind == "team" {
                    serde_json::json!({"kind":"team_note","team":team,"noteId":note_id})
                } else {
                    serde_json::json!({"kind":"personal_note","noteId":note_id})
                };
                Ok(Some((format!("Note #{note_id}"), text, source)))
            }
            EvidenceSource::Memory {
                thread_id,
                level,
                idx,
                source_seq,
            } => {
                drop(client);
                if !self.may_view_thread(who, *thread_id).await? {
                    return Ok(None);
                }
                let client = self.pool.get().await?;
                let row = client.query_opt("SELECT n.text FROM thread_memory_nodes n JOIN thread_events e ON e.thread_id=n.thread_id AND e.seq=$4 AND e.kind IN ('user.message','assistant.message') AND COALESCE(e.payload->>'text','') ~ '[^[:space:]]' WHERE n.thread_id=$1 AND n.level=$2 AND n.idx=$3", &[thread_id, level, idx, source_seq]).await?;
                Ok(row.map(|row| {
                    (
                        format!("Conversation memory {level}:{idx}"),
                        row.get(0),
                        serde_json::json!({"kind":"thread","threadId":thread_id,"level":level,"idx":idx,"eventSeq":source_seq}),
                    )
                }))
            }
        }
    }

    pub(super) async fn task_evidence(
        &self,
        who: &Principal,
        scope: tasks::Scope,
        task_id: i64,
        team: &str,
    ) -> Result<Vec<serde_json::Value>> {
        let client = self.pool.get().await?;
        let rows = client.query("SELECT id, note_id, thread_id, memory_level, memory_idx, source_seq FROM task_evidence_links WHERE task_id=$1 ORDER BY linked_at,id", &[&task_id]).await?;
        drop(client);
        let mut result = Vec::new();
        for row in rows {
            let id: Uuid = row.get(0);
            let source = match row.get::<_, Option<i64>>(1) {
                Some(note_id) => EvidenceSource::Note { note_id },
                None => EvidenceSource::Memory {
                    thread_id: row.get(2),
                    level: row.get(3),
                    idx: row.get(4),
                    source_seq: row.get(5),
                },
            };
            let Some((title, text, source)) = self.source(who, scope, &source, team).await? else {
                continue;
            };
            let hash = format!("{:x}", Sha256::digest(text.as_bytes()));
            let client = self.pool.get().await?;
            let receipts = client.query("SELECT r.evidence_thread,r.evidence_sha256,e.payload FROM task_evidence_receipts r JOIN thread_events e ON e.thread_id=r.evidence_thread AND e.seq=r.evidence_seq WHERE r.link_id=$1 AND r.claim_sha256=$2", &[&id, &hash]).await?;
            drop(client);
            let mut has_receipt = false;
            let mut verified = false;
            for receipt in receipts {
                let recorded: String = receipt.get(1);
                let payload: serde_json::Value = receipt.get(2);
                let current = format!("{:x}", Sha256::digest(payload.to_string().as_bytes()));
                if current == recorded {
                    has_receipt = true;
                    if self.may_view_thread(who, receipt.get(0)).await? {
                        verified = true;
                        break;
                    }
                }
            }
            if has_receipt && !verified {
                continue;
            }
            result.push(serde_json::to_value(Item {
                id,
                title,
                excerpt: text.chars().take(300).collect(),
                status: if verified {
                    EvidenceStatus::Verified
                } else {
                    EvidenceStatus::Asserted
                },
                source,
            })?);
        }
        Ok(result)
    }

    /// Links a readable evidence source to a task the principal may add to.
    ///
    /// A link asserts the relationship; it does not verify the claim. Only a
    /// person with access to the source can create the link.
    pub async fn link_task_evidence(
        &self,
        who: &Principal,
        team: &str,
        machine: &str,
        task_id: i64,
        source: EvidenceSource,
    ) -> Result<()> {
        let scope = self.task_scope(who, team, machine, Action::AddTask).await?;
        let user = who
            .user_id()
            .ok_or_else(|| Error::Denied("only people link task evidence".into()))?;
        let client = self.pool.get().await?;
        crate::review::require_task_scope(&*client, scope, task_id).await?;
        drop(client);
        if self.source(who, scope, &source, team).await?.is_none() {
            return Err(Error::NotFound("evidence source unavailable".into()));
        }
        let (note, thread, level, idx, source_seq) = match source {
            EvidenceSource::Note { note_id } => (Some(note_id), None, None, None, None),
            EvidenceSource::Memory {
                thread_id,
                level,
                idx,
                source_seq,
            } => (
                None,
                Some(thread_id),
                Some(level),
                Some(idx),
                Some(source_seq),
            ),
        };
        let mut client = self.pool.get().await?;
        let tx = client.transaction().await?;
        let id = Uuid::new_v4();
        tx.execute("INSERT INTO task_evidence_links(id,task_id,note_id,thread_id,memory_level,memory_idx,source_seq,linked_by) VALUES($1,$2,$3,$4,$5,$6,$7,$8)", &[&id,&task_id,&note,&thread,&level,&idx,&source_seq,&user]).await?;
        tx.execute("INSERT INTO task_events(task_id,kind,actor_user,detail) VALUES($1,'evidence_linked',$2,jsonb_build_object('link_id',$3::uuid))", &[&task_id,&user,&id]).await?;
        tx.commit().await?;
        Ok(())
    }
}
