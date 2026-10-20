//! Agent-reported progress. A checklist never changes execution/verification state.
use super::*;
use serde::Deserialize;
use std::collections::HashSet;

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct Progress {
    phases: Vec<Phase>,
}
#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct Phase {
    id: String,
    title: String,
    tasks: Vec<Task>,
}
#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct Task {
    id: String,
    text: String,
    state: TaskState,
    #[serde(default)]
    reason: Option<String>,
}
#[derive(Deserialize, Serialize, PartialEq)]
#[serde(rename_all = "snake_case")]
enum TaskState {
    Pending,
    InProgress,
    Done,
    Blocked,
}

fn validate(value: &Value) -> std::result::Result<Progress, String> {
    if value.to_string().len() > 100_000 {
        return Err("progress exceeds 100 KB".into());
    }
    let progress: Progress = serde_json::from_value(value.clone()).map_err(|e| e.to_string())?;
    let text = |s: &str, max| !s.trim().is_empty() && s.len() <= max;
    let mut ids = HashSet::new();
    let mut count = 0;
    let mut active = 0;
    if progress.phases.is_empty() || progress.phases.len() > 12 {
        return Err("provide 1–12 phases".into());
    }
    for phase in &progress.phases {
        if !text(&phase.id, 80)
            || !text(&phase.title, 200)
            || !ids.insert(phase.id.as_str())
            || phase.tasks.is_empty()
        {
            return Err("phases need unique IDs, a title and tasks".into());
        }
        for task in &phase.tasks {
            count += 1;
            active += usize::from(task.state == TaskState::InProgress);
            if !text(&task.id, 80) || !text(&task.text, 500) || !ids.insert(task.id.as_str()) {
                return Err("tasks need unique IDs and nonempty text".into());
            }
            if task.reason.as_ref().is_some_and(|s| !text(s, 2000))
                || (task.state == TaskState::Blocked && task.reason.is_none())
            {
                return Err("blocked tasks need a reason (at most 2000 bytes)".into());
            }
        }
    }
    if count > 100 || active > 1 {
        return Err("at most 100 tasks and one in-progress task".into());
    }
    Ok(progress)
}

impl Threads {
    pub(super) async fn update_progress(
        &self,
        thread: &Thread,
        call_id: &str,
        args: &Value,
    ) -> Result<Outcome> {
        let progress = match validate(args) {
            Ok(p) => p,
            Err(e) => return Ok(Outcome::error(e)),
        };
        let mut client = self.inner.pool.get().await?;
        let tx = client.transaction().await?;
        lock(&*tx, thread.id).await?;
        let owns: bool = tx.query_one(
            "SELECT lease_owner = $2 AND lease_expires_at > clock_timestamp() AND EXISTS (
               SELECT 1 FROM thread_tool_calls WHERE thread_id = $1 AND call_id = $3 AND tool = 'todo' AND state = 'running')
             FROM threads WHERE id = $1", &[&thread.id, &self.run_owner(), &call_id]
        ).await?.get::<_, Option<bool>>(0).unwrap_or(false);
        if !owns {
            return Err(Error::Conflict("progress update lost its run lease".into()));
        }
        if tx.query_opt("SELECT 1 FROM thread_events WHERE thread_id = $1 AND kind = 'todo.updated' AND payload->>'call_id' = $2 LIMIT 1", &[&thread.id, &call_id]).await?.is_some() {
            return Ok(Outcome::ok("Progress was already recorded; it is not verification evidence."));
        }
        if let Some(row) = tx.query_opt("SELECT payload FROM thread_events WHERE thread_id = $1 AND kind = 'todo.updated' ORDER BY seq DESC LIMIT 1", &[&thread.id]).await? {
            let old: Value = row.get(0);
            let new_ids: HashSet<&str> = progress.phases.iter().flat_map(|p| p.tasks.iter().map(|t| t.id.as_str())).collect();
            if old["phases"].as_array().into_iter().flatten().flat_map(|p| p["tasks"].as_array().into_iter().flatten()).any(|t| t["id"].as_str().is_some_and(|id| !new_ids.contains(id))) {
                return Ok(Outcome::error("Keep all existing task IDs; do not silently drop unfinished or completed work."));
            }
        }
        let event = insert_event(
            &*tx,
            thread.id,
            &Principal::System,
            "todo.updated",
            json!({"call_id":call_id,"phases":progress.phases,"source":"agent_report"}),
        )
        .await?;
        tx.commit().await?;
        self.publish(thread.id, Live::Event(event));
        Ok(Outcome::ok(
            "Progress recorded as agent-reported, not verified. Continue the work and its checks.",
        ))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn progress_preserves_blockers_and_rejects_forged_verification() {
        let mut p = json!({"phases":[{"id":"phase","title":"Build","tasks":[{"id":"proof","text":"Verify artifact","state":"blocked","reason":"VM access denied"}]}]});
        assert!(validate(&p).is_ok());
        p["phases"][0]["tasks"][0]["reason"] = Value::Null;
        assert!(validate(&p).is_err());
        p["phases"][0]["tasks"][0]["state"] = json!("verified");
        assert!(validate(&p).is_err());
        p["phases"][0]["tasks"][0]["state"] = json!("done");
        assert!(validate(&p).is_ok());
        p["phases"][0]["tasks"]
            .as_array_mut()
            .unwrap()
            .push(json!({"id":"proof","text":"Duplicate","state":"done"}));
        assert!(validate(&p).is_err());
    }
}
