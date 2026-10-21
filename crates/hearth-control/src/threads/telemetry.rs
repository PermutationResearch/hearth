//! Request-local measurements. Estimates are never cumulative billing tokens.
use super::*;
use std::io::{self, Write};

#[derive(Default)]
struct Bytes(usize);
impl Write for Bytes {
    fn write(&mut self, data: &[u8]) -> io::Result<usize> {
        self.0 += data.len();
        Ok(data.len())
    }
    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}
fn estimate<T: Serialize + ?Sized>(value: &T) -> Result<u64> {
    let mut bytes = Bytes::default();
    serde_json::to_writer(&mut bytes, value).map_err(|e| Error::Internal(e.to_string()))?;
    Ok((bytes.0 as u64).div_ceil(4))
}

/// A request's size in tokens, estimated as in `context.request`: the
/// serialized system message, tools and other messages, UTF-8 bytes / 4.
pub(super) fn request_estimate(
    messages: &[ChatMessage],
    definitions: &[hearth_agent_tools::ToolDefinition],
) -> Result<u64> {
    let Some(system) = messages.first() else {
        return estimate(&definitions);
    };
    Ok(estimate(system)? + estimate(&definitions)? + estimate(&messages[1..])?)
}

pub(super) async fn require_lease(tx: &impl GenericClient, id: Uuid, owner: &str) -> Result<()> {
    let owns: bool = tx.query_one("SELECT coalesce(lease_owner = $2 AND lease_expires_at > clock_timestamp(), false) FROM threads WHERE id = $1", &[&id, &owner]).await?.get(0);
    if !owns {
        return Err(Error::Conflict("telemetry lost its run lease".into()));
    }
    Ok(())
}

impl Threads {
    pub(super) async fn append_run_event(
        &self,
        id: Uuid,
        kind: &str,
        payload: Value,
    ) -> Result<()> {
        let mut client = self.inner.pool.get().await?;
        let tx = client.transaction().await?;
        lock(&*tx, id).await?;
        require_lease(&*tx, id, &self.run_owner()).await?;
        let event = insert_event(&*tx, id, &Principal::System, kind, payload).await?;
        tx.commit().await?;
        self.publish(id, Live::Event(event));
        Ok(())
    }

    /// The task progress the agent last reported, or the last before event
    /// `before` (an eval case's step).
    pub(super) async fn progress_context(
        &self,
        id: Uuid,
        before: Option<i64>,
    ) -> Result<Option<String>> {
        let client = self.inner.pool.get().await?;
        Ok(client.query_opt("SELECT payload->'phases' FROM thread_events WHERE thread_id = $1 AND kind = 'todo.updated' AND ($2::bigint IS NULL OR seq < $2) ORDER BY seq DESC LIMIT 1", &[&id, &before]).await?.map(|r| {
            let phases: Value = r.get(0);
            format!("Current task progress (agent-reported, not verification evidence; retain all task IDs and blockers):\n{phases}")
        }))
    }

    pub(super) async fn record_context(
        &self,
        thread: &Thread,
        call: i64,
        model: &Model,
        messages: &[ChatMessage],
        definitions: &[hearth_agent_tools::ToolDefinition],
        memory_bytes: usize,
    ) -> Result<()> {
        let system = estimate(&messages[0])?;
        let tools = estimate(&definitions)?;
        let rest = estimate(&messages[1..])?;
        let memory = (memory_bytes as u64).div_ceil(4).min(rest);
        let reserve = if model.config.kind == crate::models::ModelKind::Anthropic {
            Some(u64::from(model.config.max_output_tokens))
        } else {
            None
        };
        self.append_run_event(thread.id, "context.request", json!({
            "model_call":call,"model":thread.model,"capacity":model.config.context_window_tokens,
            "input_estimate":system + tools + rest,"output_reserve":reserve,
            "input_includes_cache":model.config.kind != crate::models::ModelKind::Anthropic,
            "source":"Estimate: serialized request UTF-8 bytes / 4. Provider tokenizer/framing not measured.",
            "categories":{"system":system,"tools":tools,"memory":memory,"messages":rest - memory,"skills":null},
            "compaction_threshold":null,"compaction_policy":"Memory-tree summarization between turns; no token-window auto-compaction threshold configured."
        })).await
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn estimates_count_serialized_unicode_and_tool_metadata_not_billing_history() {
        let plain = ChatMessage::text(ChatRole::User, "hello");
        let mut tool = plain.clone();
        tool.tool_calls.push(ProviderToolCall {
            id: "c".into(),
            name: "read_file".into(),
            arguments: "{\"path\":\"日本語\"}".into(),
        });
        assert!(estimate(&tool).unwrap() > estimate(&plain).unwrap());
        assert_eq!(
            estimate(&tool).unwrap(),
            (serde_json::to_vec(&tool).unwrap().len() as u64).div_ceil(4)
        );
    }
}
