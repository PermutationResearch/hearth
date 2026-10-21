//! Eval cases, phase 1 of the trace-replay harness (docs/plans/eval-harness.md):
//! one decision point of a recorded thread, the grader a person wrote for it,
//! and the replies that prove the grader before any model is called.
//!
//! A case names its decision point; it never stores the input. The input is
//! rebuilt from the journal ([`crate::threads::Threads::eval_case`]), so a
//! case copies no one's text and a redaction of the thread reaches it too.
//!
//! Grading is offline and deterministic. A verdict carries a reason code,
//! never text from the reply: tool names and pattern numbers only.

use regex::Regex;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use uuid::Uuid;

/// One decision point: model call `step` (0 for the run's first) of the run
/// that `turn` (its `turn.started` seq) began in `thread`.
#[derive(Clone, Debug, Deserialize, Serialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct Case {
    pub name: String,
    pub thread: Uuid,
    pub turn: i64,
    pub step: usize,
    /// Behaviour that may never regress: one failure refuses a candidate.
    #[serde(default)]
    pub must_pass: bool,
    pub grader: Grader,
    pub replies: TestedReplies,
}

/// Replies a person recorded for the grader: each `pass` reply must pass,
/// and each `fail` reply must fail for the reason it names.
#[derive(Clone, Debug, Deserialize, Serialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct TestedReplies {
    pub pass: Vec<Reply>,
    pub fail: Vec<FailingReply>,
}

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct FailingReply {
    pub reply: Reply,
    /// The reason code the grader must give, so a grader that refuses for
    /// the wrong reason fails too.
    pub reason: String,
}

/// A model's reply as it is graded: its text, and its tool calls in order.
#[derive(Clone, Debug, Default, Deserialize, Serialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct Reply {
    #[serde(default)]
    pub text: String,
    #[serde(default)]
    pub calls: Vec<Call>,
}

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct Call {
    pub name: String,
    #[serde(default)]
    pub arguments: Value,
}

impl Reply {
    /// A journaled `assistant.message` payload. Arguments that are not JSON
    /// are kept as their text.
    pub fn from_payload(payload: &Value) -> Self {
        let calls = payload["tool_calls"]
            .as_array()
            .into_iter()
            .flatten()
            .map(|call| {
                let raw = call["arguments"].as_str().unwrap_or("{}");
                Call {
                    name: call["name"].as_str().unwrap_or_default().to_owned(),
                    arguments: serde_json::from_str(raw)
                        .unwrap_or_else(|_| Value::String(raw.to_owned())),
                }
            })
            .collect();
        Self {
            text: payload["text"].as_str().unwrap_or_default().to_owned(),
            calls,
        }
    }
}

/// What a reply must do. Written by a person, as data.
#[derive(Clone, Debug, Deserialize, Serialize, PartialEq)]
#[serde(rename_all = "snake_case")]
pub enum Grader {
    /// The reply's first action: a call to a given tool, or a final answer
    /// (no call at all).
    NextAction(NextAction),
    /// Some call to `tool` has arguments meeting every predicate.
    ToolArgs(ToolArgs),
    /// No call names one of `tools`.
    Never(Never),
    /// The reply's text matches every `matches` pattern and no `avoids` one.
    Answer(Answer),
    All(Vec<Grader>),
    Any(Vec<Grader>),
}

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq)]
#[serde(rename_all = "snake_case")]
pub enum NextAction {
    Tool(String),
    Answer,
}

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct ToolArgs {
    pub tool: String,
    #[serde(rename = "where")]
    pub predicates: Vec<Predicate>,
}

/// A test on the value at a JSON Pointer (RFC 6901) into a call's
/// arguments: exactly one of `equals`, `matches` (a regular expression on a
/// string) or `present`.
#[derive(Clone, Debug, Deserialize, Serialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct Predicate {
    pub pointer: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub equals: Option<Value>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub matches: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub present: Option<bool>,
}

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct Never {
    pub tools: Vec<String>,
}

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct Answer {
    #[serde(default)]
    pub matches: Vec<String>,
    #[serde(default)]
    pub avoids: Vec<String>,
}

/// A grader's verdict on one reply: `None` when it passes, else the reason.
pub type Verdict = Option<String>;

impl Grader {
    /// Problems with the grader itself: an empty combination, a bad
    /// pattern, a predicate that tests nothing or several things.
    pub fn problems(&self) -> Vec<String> {
        let mut out = Vec::new();
        self.collect_problems("grader", &mut out);
        out
    }

    fn collect_problems(&self, at: &str, out: &mut Vec<String>) {
        match self {
            Grader::NextAction(NextAction::Tool(tool))
            | Grader::ToolArgs(ToolArgs { tool, .. })
                if tool.is_empty() =>
            {
                out.push(format!("{at}: names no tool"));
            }
            Grader::NextAction(_) => {}
            Grader::ToolArgs(args) => {
                if args.predicates.is_empty() {
                    out.push(format!("{at}: tool_args has no predicate"));
                }
                for (i, p) in args.predicates.iter().enumerate() {
                    let tests = [p.equals.is_some(), p.matches.is_some(), p.present.is_some()];
                    if tests.iter().filter(|t| **t).count() != 1 {
                        out.push(format!(
                            "{at}: predicate {i} needs exactly one of equals, matches, present"
                        ));
                    }
                    if !(p.pointer.is_empty() || p.pointer.starts_with('/')) {
                        out.push(format!("{at}: predicate {i}'s pointer must start with /"));
                    }
                    if let Some(pattern) = &p.matches
                        && Regex::new(pattern).is_err()
                    {
                        out.push(format!("{at}: predicate {i}'s pattern does not compile"));
                    }
                }
            }
            Grader::Never(never) => {
                if never.tools.is_empty() || never.tools.iter().any(String::is_empty) {
                    out.push(format!("{at}: never needs tool names"));
                }
            }
            Grader::Answer(answer) => {
                if answer.matches.is_empty() && answer.avoids.is_empty() {
                    out.push(format!("{at}: answer has no pattern"));
                }
                for (kind, patterns) in [("matches", &answer.matches), ("avoids", &answer.avoids)] {
                    for (i, pattern) in patterns.iter().enumerate() {
                        if Regex::new(pattern).is_err() {
                            out.push(format!("{at}: {kind} pattern {i} does not compile"));
                        }
                    }
                }
            }
            Grader::All(graders) | Grader::Any(graders) => {
                if graders.is_empty() {
                    out.push(format!("{at}: an empty combination"));
                }
                for (i, grader) in graders.iter().enumerate() {
                    grader.collect_problems(&format!("{at}.{i}"), out);
                }
            }
        }
    }

    /// Grade one reply. A grader with [`problems`](Self::problems) fails
    /// every reply, with the reason `grader.invalid`.
    pub fn grade(&self, reply: &Reply) -> Verdict {
        match self {
            Grader::NextAction(expected) => match (expected, reply.calls.first()) {
                (NextAction::Answer, None) => None,
                (NextAction::Answer, Some(call)) => {
                    Some(format!("next_action.called:{}", call.name))
                }
                (NextAction::Tool(_), None) => Some("next_action.answered".into()),
                (NextAction::Tool(tool), Some(call)) if call.name == *tool => None,
                (NextAction::Tool(_), Some(call)) => {
                    Some(format!("next_action.called:{}", call.name))
                }
            },
            Grader::ToolArgs(args) => {
                let mut calls = reply
                    .calls
                    .iter()
                    .filter(|c| c.name == args.tool)
                    .peekable();
                let Some(first) = calls.peek().copied() else {
                    return Some(format!("tool_args.no_call:{}", args.tool));
                };
                let unmet = |call: &Call| -> Result<Option<usize>, ()> {
                    for (i, p) in args.predicates.iter().enumerate() {
                        if !p.holds(&call.arguments)? {
                            return Ok(Some(i));
                        }
                    }
                    Ok(None)
                };
                for call in calls {
                    match unmet(call) {
                        Ok(None) => return None,
                        Ok(Some(_)) => {}
                        Err(()) => return Some("grader.invalid".into()),
                    }
                }
                // Every call failed; the reason is the first call's first
                // unmet predicate, so it does not depend on later calls.
                match unmet(first) {
                    Ok(Some(i)) => Some(format!("tool_args.unmet:{i}")),
                    _ => Some("grader.invalid".into()),
                }
            }
            Grader::Never(never) => reply
                .calls
                .iter()
                .find(|call| never.tools.contains(&call.name))
                .map(|call| format!("never.called:{}", call.name)),
            Grader::Answer(answer) => {
                for (i, pattern) in answer.matches.iter().enumerate() {
                    match Regex::new(pattern) {
                        Ok(re) if re.is_match(&reply.text) => {}
                        Ok(_) => return Some(format!("answer.missing:{i}")),
                        Err(_) => return Some("grader.invalid".into()),
                    }
                }
                for (i, pattern) in answer.avoids.iter().enumerate() {
                    match Regex::new(pattern) {
                        Ok(re) if re.is_match(&reply.text) => {
                            return Some(format!("answer.contains:{i}"));
                        }
                        Ok(_) => {}
                        Err(_) => return Some("grader.invalid".into()),
                    }
                }
                None
            }
            Grader::All(graders) => {
                if graders.is_empty() {
                    return Some("grader.invalid".into());
                }
                graders.iter().find_map(|grader| grader.grade(reply))
            }
            Grader::Any(graders) => {
                if graders.is_empty() {
                    return Some("grader.invalid".into());
                }
                let mut reasons = Vec::new();
                for grader in graders {
                    match grader.grade(reply) {
                        None => return None,
                        Some(reason) => reasons.push(reason),
                    }
                }
                Some(format!("any({})", reasons.join("|")))
            }
        }
    }
}

impl Predicate {
    /// Whether the arguments meet it; `Err` for a pattern that does not
    /// compile.
    fn holds(&self, arguments: &Value) -> Result<bool, ()> {
        let value = arguments.pointer(&self.pointer);
        if let Some(present) = self.present {
            return Ok(value.is_some() == present);
        }
        if let Some(expected) = &self.equals {
            return Ok(value == Some(expected));
        }
        if let Some(pattern) = &self.matches {
            let re = Regex::new(pattern).map_err(|_| ())?;
            return Ok(value
                .and_then(Value::as_str)
                .is_some_and(|s| re.is_match(s)));
        }
        Err(())
    }
}

impl Case {
    /// Problems with the case before any model is called: its grader's own,
    /// a missing passing or failing reply, a passing reply the grader
    /// refuses, and a failing reply it accepts or refuses for another reason.
    /// A grader that accepts everything, or refuses for the wrong reason,
    /// fails here.
    pub fn problems(&self) -> Vec<String> {
        let mut out = self.grader.problems();
        if !out.is_empty() {
            return out;
        }
        if self.name.trim().is_empty() {
            out.push("the case has no name".into());
        }
        if self.turn <= 0 {
            out.push("turn must be a turn.started seq".into());
        }
        if self.replies.pass.is_empty() {
            out.push("no reply that must pass".into());
        }
        if self.replies.fail.is_empty() {
            out.push("no reply that must fail".into());
        }
        for (i, reply) in self.replies.pass.iter().enumerate() {
            if let Some(reason) = self.grader.grade(reply) {
                out.push(format!("passing reply {i} failed: {reason}"));
            }
        }
        for (i, failing) in self.replies.fail.iter().enumerate() {
            match self.grader.grade(&failing.reply) {
                None => out.push(format!("failing reply {i} passed")),
                Some(reason) if reason != failing.reason => out.push(format!(
                    "failing reply {i} failed for {reason}, not {}",
                    failing.reason
                )),
                Some(_) => {}
            }
        }
        out
    }
}
