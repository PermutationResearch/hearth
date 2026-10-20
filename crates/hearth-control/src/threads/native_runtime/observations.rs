//! Bounded observations from ACP. Tool lifecycle never creates an executor proposal.
use super::*;
use std::collections::HashMap;

#[derive(Default)]
pub(super) struct Observations {
    titles: HashMap<String, String>,
    count: usize,
    bytes: usize,
}
impl Observations {
    pub fn update(&mut self, value: Value) -> Result<Option<ProviderObservation>> {
        let bytes = serde_json::to_vec(&value)?.len();
        self.count = self.count.saturating_add(1);
        self.bytes = self.bytes.saturating_add(bytes);
        if self.count > 4096 || self.bytes > 1024 * 1024 {
            return Err(Error::Conflict(
                "native observation lifetime limit reached".into(),
            ));
        }
        let field = |name: &str, max: usize| -> Result<String> {
            value[name]
                .as_str()
                .filter(|v| !v.is_empty() && v.len() <= max && !v.chars().any(char::is_control))
                .map(str::to_owned)
                .ok_or_else(|| Error::Conflict(format!("invalid native observation {name}")))
        };
        match value["sessionUpdate"].as_str() {
            Some("agent_message_chunk") => {
                if value["content"]["type"] != "text" {
                    return Err(Error::Conflict(
                        "native non-text content is unsupported".into(),
                    ));
                }
                let text = value["content"]["text"]
                    .as_str()
                    .ok_or_else(|| Error::Conflict("native text is missing".into()))?;
                if text.is_empty() {
                    return Ok(None);
                }
                if text.len() > 60 * 1024 {
                    return Err(Error::Conflict(
                        "native text observation is too large".into(),
                    ));
                }
                Ok(Some(ProviderObservation::AssistantMessage {
                    text: text.into(),
                }))
            }
            Some(kind @ ("tool_call" | "tool_call_update")) => {
                let call_id = field("toolCallId", 200)?;
                if kind == "tool_call" {
                    if self.titles.contains_key(&call_id) || self.titles.len() >= 4096 {
                        return Err(Error::Conflict(
                            "native tool identity was reused or exceeds limit".into(),
                        ));
                    }
                    self.titles.insert(call_id.clone(), field("title", 512)?);
                }
                let title = self
                    .titles
                    .get(&call_id)
                    .ok_or_else(|| {
                        Error::Conflict("native tool update has no observed start".into())
                    })?
                    .clone();
                let status = match value["status"].as_str() {
                    Some("in_progress") => "running",
                    Some(s @ ("pending" | "completed" | "failed" | "cancelled")) => s,
                    _ => return Err(Error::Conflict("unsupported native tool status".into())),
                };
                Ok(Some(ProviderObservation::ToolUpdate {
                    call_id,
                    title,
                    status: status.into(),
                }))
            }
            // These ACP metadata observations grant no authority. The first
            // profile neither loads sessions nor enables plan/mode callbacks.
            _ => Err(Error::Conflict(
                "unsupported native observation kind".into(),
            )),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn lifecycle_requires_an_observed_start_and_never_yields_executor_arguments() {
        let mut observations = Observations::default();
        assert!(observations.update(json!({"sessionUpdate":"tool_call_update","toolCallId":"x","status":"completed"})).is_err());
        let output = observations.update(json!({"sessionUpdate":"tool_call","toolCallId":"x","title":"write","status":"pending","rawInput":{"command":"benign fixture"}})).unwrap();
        assert!(
            matches!(output,Some(ProviderObservation::ToolUpdate { status,.. }) if status == "pending")
        );
        let output = observations
            .update(
                json!({"sessionUpdate":"tool_call_update","toolCallId":"x","status":"in_progress"}),
            )
            .unwrap();
        assert!(
            matches!(output,Some(ProviderObservation::ToolUpdate { title,status,.. }) if title == "write" && status == "running")
        );
        assert!(observations.update(json!({"sessionUpdate":"tool_call","toolCallId":"x","title":"reuse","status":"pending"})).is_err());
    }
    #[test]
    fn unbounded_native_text_and_unknown_callbacks_fail_closed() {
        let mut observations = Observations::default();
        assert!(observations.update(json!({"sessionUpdate":"agent_message_chunk","content":{"type":"text","text":"a".repeat(60*1024+1)}})).is_err());
        assert!(
            observations
                .update(json!({"sessionUpdate":"execute_hearth_tool","name":"bash"}))
                .is_err()
        );
    }
}
