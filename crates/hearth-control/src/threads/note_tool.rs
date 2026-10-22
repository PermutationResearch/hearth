//! The `note` tool (docs/plans/notes.md, phase 2): an agent proposes a
//! change to the team's notes or to the notes of the person it acts for.
//! The proposal is a row and an inbox notification for the people who may
//! accept it, never part of a prompt: only a person's acceptance makes it a
//! note, and then only for threads started afterwards.

use serde_json::Value;
use uuid::Uuid;

use super::{Thread, Threads};
use crate::Result;
use crate::db::GenericClient;
use crate::notes::{self, Kind};
use crate::notifications::{self, Note};
use crate::tools::Outcome;

impl Threads {
    /// Record a `note` call's proposal and tell those who decide it, in one
    /// transaction.
    pub(super) async fn propose_note(
        &self,
        thread: &Thread,
        call_id: &str,
        arguments: &Value,
    ) -> Result<Outcome> {
        let mut client = self.inner.pool.get().await?;
        let tx = client.transaction().await?;
        let seq: i64 = tx
            .query_one(
                "SELECT reply_seq FROM thread_tool_calls WHERE thread_id = $1 AND call_id = $2",
                &[&thread.id, &call_id],
            )
            .await?
            .get(0);
        let proposed = match notes::propose(
            &tx,
            thread.team_id,
            thread.started_by,
            thread.id,
            call_id,
            seq,
            arguments,
        )
        .await?
        {
            Ok(proposed) => proposed,
            Err(why) => return Ok(Outcome::error(why)),
        };
        let (people, kind, title): (Vec<Uuid>, _, _) = match proposed.kind {
            Kind::Team => (
                tx.query(
                    "SELECT user_id FROM team_members
                      WHERE team_id = $1 AND role IN ('admin', 'owner') ORDER BY user_id",
                    &[&thread.team_id],
                )
                .await?
                .iter()
                .map(|r| r.get(0))
                .collect(),
                "team_note_proposal",
                format!("A thread proposes a team note: {}", thread.title),
            ),
            Kind::Person => (
                vec![thread.started_by],
                "person_note_proposal",
                format!(
                    "A thread proposes a note about how you work: {}",
                    thread.title
                ),
            ),
        };
        for user in people {
            notifications::notify(
                &tx,
                Note {
                    user,
                    team: Some(thread.team_id),
                    kind,
                    title: title.clone(),
                    body: proposed.summary.clone(),
                    thread: Some(thread.id),
                    teammate: None,
                    routine: None,
                },
            )
            .await?;
        }
        tx.commit().await?;
        Ok(Outcome::ok(format!(
            "Proposed note change {}. A person accepts or declines it; until then it is in no \
             prompt, and once accepted it reaches threads started afterwards, not this one.",
            proposed.id
        )))
    }
}
