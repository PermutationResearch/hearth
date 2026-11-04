//! The `ask` tool: questions an agent puts to a person, who answers in the
//! console. The call waits in every mode (its spec is outside, like
//! `ask_teammate`), is never approved, and its answer is its result.
use super::*;
use serde::Deserialize;
use std::collections::HashSet;

/// How long an answer typed in place of the offered options may be.
const OTHER_CHARS: usize = 4000;

#[derive(Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Questions {
    questions: Vec<Question>,
}
#[derive(Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct Question {
    id: String,
    header: String,
    question: String,
    #[serde(default)]
    multi: bool,
    options: Vec<Choice>,
}
#[derive(Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct Choice {
    label: String,
    description: String,
    #[serde(default)]
    recommended: bool,
}
/// A person's answer to one question: options they picked, and what they
/// typed under Other.
#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Answer {
    id: String,
    #[serde(default)]
    choices: Vec<String>,
    #[serde(default)]
    other: Option<String>,
}

fn short(s: &str, max: usize) -> bool {
    !s.trim().is_empty() && s.chars().count() <= max
}

/// The questions in an `ask` call, or why they cannot be put to a person.
pub(super) fn validate(arguments: &Value) -> std::result::Result<Questions, String> {
    let q: Questions = serde_json::from_value(arguments.clone()).map_err(|e| e.to_string())?;
    if q.questions.is_empty() || q.questions.len() > 4 {
        return Err("ask 1 to 4 questions".into());
    }
    let mut ids = HashSet::new();
    for question in &q.questions {
        if !short(&question.id, 40) || !ids.insert(question.id.as_str()) {
            return Err("each question needs a unique id (at most 40 characters)".into());
        }
        if !short(&question.header, 24) || !short(&question.question, 300) {
            return Err(format!(
                "question {} needs a short header (at most 24 characters) and the question (at most 300)",
                question.id
            ));
        }
        if question.options.len() < 2 || question.options.len() > 4 {
            return Err(format!(
                "question {} must offer 2 to 4 options",
                question.id
            ));
        }
        let mut labels = HashSet::new();
        for choice in &question.options {
            let label = choice.label.trim().to_lowercase();
            if !short(&choice.label, 60) || !labels.insert(label.clone()) || label == "other" {
                return Err(format!(
                    "question {} needs unique option labels of at most 60 characters, none called Other: the console always offers Other",
                    question.id
                ));
            }
            if !short(&choice.description, 300) {
                return Err(format!(
                    "option {} needs a description of at most 300 characters",
                    choice.label
                ));
            }
        }
        if question.options.iter().filter(|c| c.recommended).count() > 1 {
            return Err(format!(
                "question {} may recommend one option at most",
                question.id
            ));
        }
    }
    Ok(q)
}

/// A person's answers, checked against the questions: each question answered
/// once, with offered options or Other, and a single-answer question with
/// exactly one. Returned in the questions' order.
pub(super) fn read_answers(
    q: &Questions,
    answers: &Value,
) -> std::result::Result<Vec<Answer>, String> {
    let mut given: Vec<Answer> =
        serde_json::from_value(answers.clone()).map_err(|e| e.to_string())?;
    if given.len() != q.questions.len() {
        return Err("answer every question once".into());
    }
    let mut ordered = Vec::with_capacity(given.len());
    for question in &q.questions {
        let at = given
            .iter()
            .position(|a| a.id == question.id)
            .ok_or_else(|| format!("question {} has no answer", question.id))?;
        let mut answer = given.swap_remove(at);
        let mut picked = HashSet::new();
        for choice in &answer.choices {
            if !question.options.iter().any(|c| &c.label == choice) {
                return Err(format!(
                    "{choice} is not an option of question {}",
                    question.id
                ));
            }
            if !picked.insert(choice.as_str()) {
                return Err(format!("{choice} is picked twice"));
            }
        }
        if let Some(other) = &answer.other
            && !short(other, OTHER_CHARS)
        {
            return Err(format!(
                "the Other answer to question {} must be text of at most {OTHER_CHARS} characters",
                question.id
            ));
        }
        answer.other = answer.other.map(|s| s.trim().to_owned());
        let count = answer.choices.len() + usize::from(answer.other.is_some());
        if count == 0 || (!question.multi && count > 1) {
            return Err(format!(
                "question {} takes {}",
                question.id,
                if question.multi {
                    "at least one answer"
                } else {
                    "exactly one answer"
                }
            ));
        }
        ordered.push(answer);
    }
    Ok(ordered)
}

/// The tool result the agent reads: who answered, then each question and its
/// answers.
pub(super) fn summary(q: &Questions, answers: &[Answer], by: &str) -> String {
    let mut out = format!("{by} answered:");
    for (question, answer) in q.questions.iter().zip(answers) {
        out.push_str(&format!("\n\n{}: {}", question.header, question.question));
        for choice in &answer.choices {
            out.push_str(&format!("\n→ {choice}"));
        }
        if let Some(other) = &answer.other {
            out.push_str(&format!("\n→ Other: {other}"));
        }
    }
    out
}

impl Threads {
    /// Answer an `ask` call that waits. The first answer wins; it becomes the
    /// call's result and the run continues.
    pub async fn answer<R: HostRpc>(
        &self,
        control: &Control<R>,
        who: &Principal,
        id: Uuid,
        call_id: &str,
        answers: &Value,
    ) -> Result<()> {
        who.require_browser("Answering a question")?;
        let action = Action::ApproveTool;
        let thread = self.authorized(control, who, id, action).await?;
        thread.require_workspace()?;
        let user = who
            .user_id()
            .ok_or_else(|| Error::Denied("only people answer questions".into()))?;
        let mut client = self.inner.pool.get().await?;
        let tx = client.transaction().await?;
        lock(&tx, id).await?;
        let state: String = tx
            .query_one("SELECT state FROM threads WHERE id = $1", &[&id])
            .await?
            .get(0);
        let call = tx
            .query_opt(
                "SELECT state, tool, arguments FROM thread_tool_calls WHERE thread_id = $1 AND call_id = $2",
                &[&id, &call_id],
            )
            .await?
            .ok_or_else(|| Error::NotFound(format!("no tool call {call_id} in this thread")))?;
        let call_state: String = call.get(0);
        let tool: String = call.get(1);
        let arguments: Value = call.get(2);
        if tool != "ask" {
            return Err(Error::Invalid(format!(
                "tool call {call_id} is not a question; approve or deny it"
            )));
        }
        if call_state != "pending_approval" || state != "waiting_approval" {
            return Err(Error::Conflict(format!(
                "question {call_id} is not waiting for an answer (it is {call_state})"
            )));
        }
        // A question may wait while an admin changes the team's rules.
        // Check again before an answer enters the journal, just as an
        // approved tool call cannot outrun a later deny.
        let rules = crate::approval_rules::active(&tx, thread.team_id).await?;
        let events = if let Some(rule) = crate::approval_rules::first(
            &rules,
            crate::approval_rules::Decision::Deny,
            &tool,
            &arguments,
        ) {
            super::calls::refuse_by_rule(&tx, &thread, call_id, &tool, rule).await?
        } else {
            // Checked before the call waited (resolve_calls), so this only fails
            // for a journal written by something else.
            let questions = validate(&arguments).map_err(|why| {
                Error::Internal(format!("question {call_id} is malformed: {why}"))
            })?;
            let given = read_answers(&questions, answers).map_err(Error::Invalid)?;
            let email: Option<String> = tx
                .query_opt("SELECT email FROM users WHERE id = $1", &[&user])
                .await?
                .and_then(|r| r.get(0));
            let output = summary(&questions, &given, email.as_deref().unwrap_or("A person"));
            // A call's state only moves forward, one step at a time (migration
            // 0007's trigger): an answer is the decision, the call and its result
            // at once, so it takes all three steps in this transaction.
            tx.execute(
                "UPDATE thread_tool_calls SET state = 'approved', decided_by = $3, decided_at = clock_timestamp()
                  WHERE thread_id = $1 AND call_id = $2",
                &[&id, &call_id, &user],
            )
            .await?;
            tx.execute(
                "UPDATE thread_tool_calls SET state = 'running', started_at = clock_timestamp()
                  WHERE thread_id = $1 AND call_id = $2",
                &[&id, &call_id],
            )
            .await?;
            tx.execute(
                "UPDATE thread_tool_calls SET state = 'done', finished_at = clock_timestamp()
                  WHERE thread_id = $1 AND call_id = $2",
                &[&id, &call_id],
            )
            .await?;
            vec![
                insert_event(
                    &tx,
                    id,
                    who,
                    "tool.answered",
                    json!({"call_id": call_id, "tool": tool, "answers": given}),
                )
                .await?,
                insert_event(
                    &tx,
                    id,
                    &Principal::System,
                    "tool.result",
                    json!({
                        "call_id": call_id, "tool": tool, "state": "done", "is_error": false,
                        "output": output, "reconciliation_required": false,
                    }),
                )
                .await?,
            ]
        };
        let owner = self.claim(&tx, id).await?;
        control
            .audit_in(
                &tx,
                who,
                action,
                crate::audit::Outcome::Ok,
                crate::service::Target {
                    team: Some(thread.team_id),
                    machine: Some(thread.machine_id),
                    host: None,
                },
                json!({"thread": id, "call": call_id, "tool": tool}),
            )
            .await?;
        tx.commit().await?;
        drop(client);
        for event in events {
            self.publish(id, Live::Event(event));
        }
        self.spawn_run(id, owner).await?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sudo() -> Value {
        json!({"questions":[{"id":"sudo","header":"Privilege boundary",
            "question":"How should I close the remaining human-sudo boundary?",
            "options":[
                {"label":"Remove guest sudo","description":"Fail closed; human sudo stops working.","recommended":true},
                {"label":"Preserve sudo","description":"Keep the capability; keep the gate blocked."}]}]})
    }

    #[test]
    fn questions_offer_two_to_four_options_and_leave_other_to_the_console() {
        assert!(validate(&sudo()).is_ok());
        let mut q = sudo();
        q["questions"][0]["options"]
            .as_array_mut()
            .unwrap()
            .truncate(1);
        assert!(validate(&q).unwrap_err().contains("2 to 4 options"));
        let mut q = sudo();
        q["questions"][0]["options"][1]["label"] = json!("Other");
        assert!(
            validate(&q).is_err(),
            "Other is the console's, not an option"
        );
        let mut q = sudo();
        q["questions"][0]["options"][1]["recommended"] = json!(true);
        assert!(validate(&q).is_err(), "one recommendation at most");
        let mut q = sudo();
        let first = q["questions"][0].clone();
        q["questions"].as_array_mut().unwrap().push(first);
        assert!(validate(&q).is_err(), "question ids are unique");
        assert!(validate(&json!({"questions": []})).is_err());
    }

    #[test]
    fn answers_pick_offered_options_once() {
        let q = validate(&sudo()).unwrap();
        let read = |a: Value| read_answers(&q, &a);
        assert!(read(json!([{"id":"sudo","choices":["Remove guest sudo"]}])).is_ok());
        assert!(
            read(json!([{"id":"sudo","choices":["Keep sudo forever"]}])).is_err(),
            "an answer outside the options is refused"
        );
        assert!(
            read(json!([{"id":"sudo","choices":["Remove guest sudo","Preserve sudo"]}])).is_err(),
            "a single-answer question takes one"
        );
        assert!(
            read(json!([{"id":"sudo","choices":["Remove guest sudo"],"other":"both"}])).is_err()
        );
        assert!(
            read(json!([{"id":"sudo"}])).is_err(),
            "no answer is not an answer"
        );
        assert!(read(json!([])).is_err(), "every question is answered");
        assert!(read(json!([{"id":"sudo","other":"  "}])).is_err());
        assert!(read(json!([{"id":"sudo","other":"x".repeat(OTHER_CHARS + 1)}])).is_err());
        let mut multi = sudo();
        multi["questions"][0]["multi"] = json!(true);
        let q = validate(&multi).unwrap();
        assert!(read_answers(&q, &json!([{"id":"sudo","choices":["Remove guest sudo","Preserve sudo"],"other":"and log it"}])).is_ok());
    }

    #[test]
    fn the_summary_names_who_answered_and_each_answer() {
        let q = validate(&sudo()).unwrap();
        let a = read_answers(
            &q,
            &json!([{"id":"sudo","other":" Remove it, but keep a break-glass account "}]),
        )
        .unwrap();
        assert_eq!(
            summary(&q, &a, "alice@example.test"),
            "alice@example.test answered:\n\nPrivilege boundary: How should I close the remaining human-sudo boundary?\n→ Other: Remove it, but keep a break-glass account"
        );
    }
}
