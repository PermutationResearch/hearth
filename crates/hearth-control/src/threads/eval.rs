//! Eval cases rebuilt from the journal (docs/plans/eval-harness.md, phase
//! 1): what a model call was sent at a recorded decision point, from the
//! thread's events and memory, through the run's own request builder
//! ([`request_messages`]), so the two cannot drift apart.

use super::run::{render_blocks, request_messages};
use super::*;
use crate::eval::Reply;

/// What a model call at a case's decision point was sent, rebuilt.
#[derive(Debug)]
pub struct Rebuilt {
    /// The messages, as the run sends them: the system prompt, the view with
    /// the run's ask, the run so far, and the task progress at that step.
    /// Private provider state lives only for its run and is not replayed.
    pub messages: Vec<ChatMessage>,
    /// The tools on offer now: the baseline configuration's.
    pub tools: Vec<hearth_agent_tools::ToolDefinition>,
    /// The view matched the digest its turn recorded, byte for byte. False
    /// only when a redaction since changed one of its lines.
    pub view_exact: bool,
    /// What a redaction has changed since the call: `view` (a line of it),
    /// `run` (the ask or an event before the call), `thread` (its title,
    /// verify command or preamble).
    pub redacted: Vec<&'static str>,
    /// The code's prompts and tools, with the thread's preamble and notes,
    /// are the ones the thread started with (its profile digest).
    pub same_profile: bool,
    /// The reply the run got at this step.
    pub recorded: Reply,
    pub model: String,
}

impl Threads {
    /// Rebuild the request of model call `step` (0 for the first) in the run
    /// that `turn` (its `turn.started` seq) began, for someone who may view
    /// the thread. The view is checked against the digest the turn
    /// recorded: a difference no redaction explains is refused, never passed
    /// off as the original.
    pub async fn eval_case<R: HostRpc>(
        &self,
        control: &Control<R>,
        who: &Principal,
        id: Uuid,
        turn: i64,
        step: usize,
    ) -> Result<Rebuilt> {
        let thread = self
            .authorized(control, who, id, Action::ViewThread)
            .await?;
        let client = self.inner.pool.get().await?;
        let started: Value = client
            .query_opt(
                "SELECT payload FROM thread_events
                  WHERE thread_id = $1 AND seq = $2 AND kind = 'turn.started'",
                &[&id, &turn],
            )
            .await?
            .ok_or_else(|| Error::NotFound(format!("no turn started at {turn} in thread {id}")))?
            .get(0);
        let (Some(parts), Some(digest)) =
            (started.get("view_parts"), started["view_sha256"].as_str())
        else {
            return Err(Error::Invalid(format!(
                "turn {turn} recorded no view; only built-in threads can be rebuilt"
            )));
        };
        let parts = memory::parts_from_json(parts)?;
        let digest = digest.to_owned();
        let (message_seq, ask): (i64, String) = client
            .query_opt(
                "SELECT seq, coalesce(payload->>'text', '') FROM thread_events
                  WHERE thread_id = $1 AND kind = ANY($3) AND seq < $2
                  ORDER BY seq DESC LIMIT 1",
                &[&id, &turn, &RUN_INPUTS.as_slice()],
            )
            .await?
            .map(|row| (row.get(0), row.get(1)))
            .ok_or_else(|| Error::Internal(format!("turn {turn} has no message before it")))?;
        // The ask as the run made it: with what the person ran before it.
        let ask = self.ask_at(&*client, id, message_seq, &ask).await?;
        drop(client);

        // The run: its events after the turn started, up to its end.
        let mut events = self.events(id, turn).await?;
        if let Some(end) = events
            .iter()
            .position(|e| TERMINAL.contains(&e.kind.as_str()))
        {
            events.truncate(end);
        }
        let replies: Vec<usize> = events
            .iter()
            .enumerate()
            .filter(|(_, e)| e.kind == "assistant.message")
            .map(|(i, _)| i)
            .collect();
        let Some(&at) = replies.get(step) else {
            return Err(Error::Invalid(format!(
                "the run at {turn} has {} model replies; there is no step {step}",
                replies.len()
            )));
        };
        let boundary = events[at].seq;
        let recorded = Reply::from_payload(&events[at].payload);

        let client = self.inner.pool.get().await?;
        let tree = memory::load_view(&*client, id, &parts, self.inner.limits).await?;
        let (view, view_blocks) = render_blocks(&tree)?;
        let redacted = redactions(&*client, id, &parts, message_seq, boundary).await?;
        let view_exact = hex(&Sha256::digest(view.as_bytes())) == digest;
        if !view_exact && !redacted.contains(&"view") {
            return Err(Error::Conflict(format!(
                "the view rebuilt for turn {turn} does not match the digest it recorded, \
                 and no redaction explains it"
            )));
        }
        let profile: String = client
            .query_one("SELECT profile_digest FROM threads WHERE id = $1", &[&id])
            .await?
            .get(0);
        drop(client);
        let progress = self.progress_context(id, Some(boundary)).await?;
        let messages = request_messages(
            &thread,
            &view,
            view_blocks,
            &ask,
            &events[..at],
            &HashMap::new(),
            progress,
        );
        Ok(Rebuilt {
            messages,
            tools: tools::definitions(&self.specs_for(&thread)),
            view_exact,
            redacted,
            same_profile: profile
                == profile_digest(thread.preamble.as_deref(), thread.notes.as_deref()),
            recorded,
            model: thread.model.clone(),
        })
    }
}

/// What a redaction has changed of a decision point: one of the view's
/// lines, the run from its message up to the call (`from..to`), or the
/// thread's own text.
async fn redactions(
    client: &impl GenericClient,
    id: Uuid,
    parts: &[hearth_optchat::Part],
    from: i64,
    to: i64,
) -> Result<Vec<&'static str>> {
    let levels: Vec<i32> = parts.iter().map(|p| p.level as i32).collect();
    let indexes: Vec<i64> = parts.iter().map(|p| p.index as i64).collect();
    let row = client
        .query_one(
            "SELECT EXISTS (SELECT 1 FROM redaction_records r
                              JOIN unnest($2::integer[], $3::bigint[]) AS p(level, idx)
                                ON (r.key ->> 'level')::integer = p.level
                               AND (r.key ->> 'idx')::bigint = p.idx
                             WHERE r.table_name = 'thread_memory_nodes'
                               AND r.key ->> 'thread_id' = ($1::uuid)::text),
                    EXISTS (SELECT 1 FROM thread_event_redactions
                             WHERE thread_id = $1::uuid AND seq >= $4 AND seq < $5),
                    EXISTS (SELECT 1 FROM redaction_records
                             WHERE table_name = 'threads' AND key ->> 'id' = ($1::uuid)::text)",
            &[&id, &levels, &indexes, &from, &to],
        )
        .await?;
    Ok([(0, "view"), (1, "run"), (2, "thread")]
        .into_iter()
        .filter(|(column, _)| row.get::<_, bool>(*column))
        .map(|(_, what)| what)
        .collect())
}
