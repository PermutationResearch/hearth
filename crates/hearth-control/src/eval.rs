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

use std::collections::BTreeMap;

use regex::Regex;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use sha2::{Digest, Sha256};
use uuid::Uuid;

/// The graders' semantics. A verdict names the version it was graded under
/// and is reused only while it matches: bump it when a grader's meaning or
/// a reason code changes.
pub const GRADER_VERSION: i32 = 1;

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

/// What a run compares with the baseline: overrides of the prompt text and
/// of tool descriptions. Compressor prompts are not here: a case replays one
/// call over a recorded view, which they cannot change.
#[derive(Clone, Debug, Default, Deserialize, Serialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct Configuration {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub system: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub view_doc: Option<String>,
    /// Tool name to its new description.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub tools: BTreeMap<String, String>,
    /// One more team note in every case's notes block: how a team note is
    /// judged before it is added (docs/plans/notes.md, the eval gate).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub team_note: Option<String>,
    /// One more skill in every case's index, with its body for a case that
    /// loads it: how a skill version is judged before it is published
    /// (docs/plans/skills.md, the gate).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub skill: Option<crate::skills::Draft>,
}

/// The digest of what shapes a model call besides the thread: the system
/// text, the view doc, and every tool's name, description and parameters.
pub fn configuration_digest(
    system: &str,
    view_doc: &str,
    tools: &[hearth_agent_tools::ToolDefinition],
) -> String {
    configuration_digest_with(system, view_doc, tools, None, None)
}

/// [`configuration_digest`], and a team note added to every case's notes, or
/// a skill added to every case's index, when there is one. Without either it
/// is the same digest.
pub fn configuration_digest_with(
    system: &str,
    view_doc: &str,
    tools: &[hearth_agent_tools::ToolDefinition],
    team_note: Option<&str>,
    skill: Option<&crate::skills::Draft>,
) -> String {
    let mut hash = Sha256::new();
    let mut part = |bytes: &[u8]| {
        hash.update((bytes.len() as u64).to_be_bytes());
        hash.update(bytes);
    };
    part(system.as_bytes());
    part(view_doc.as_bytes());
    for tool in tools {
        part(tool.name.as_bytes());
        part(tool.description.as_bytes());
        part(tool.parameters.to_string().as_bytes());
    }
    if let Some(note) = team_note {
        part(b"team_note");
        part(note.as_bytes());
    }
    if let Some(skill) = skill {
        part(b"skill");
        part(skill.name.as_bytes());
        part(skill.description.as_bytes());
        part(skill.body.as_bytes());
    }
    format!("sha256:{}", hex(&hash.finalize()))
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

/// Which side of a suite a case is on.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Split {
    Dev,
    HeldOut,
}

impl Split {
    pub fn as_str(self) -> &'static str {
        match self {
            Split::Dev => "dev",
            Split::HeldOut => "held_out",
        }
    }
}

/// The split of every case from the chain rooted at `root` (the thread
/// reached by following predecessors and parents to the top): held out when
/// the first eight bytes of `sha256(salt ‖ root)` fall in the lowest 30%.
/// One conversation's decision points never land on both sides.
pub fn split_for(salt: &[u8], root: Uuid) -> Split {
    let mut hash = Sha256::new();
    hash.update(salt);
    hash.update(root.as_bytes());
    let digest = hash.finalize();
    let n = u64::from_be_bytes(digest[..8].try_into().expect("eight bytes"));
    if n < u64::MAX / 10 * 3 {
        Split::HeldOut
    } else {
        Split::Dev
    }
}

/// The three arms of a run.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Arm {
    Baseline,
    Replica,
    Candidate,
}

impl Arm {
    pub const ALL: [Arm; 3] = [Arm::Baseline, Arm::Replica, Arm::Candidate];

    pub fn as_str(self) -> &'static str {
        match self {
            Arm::Baseline => "baseline",
            Arm::Replica => "replica",
            Arm::Candidate => "candidate",
        }
    }
}

/// The order the arms run in for case `case` (its place in the run) and
/// repeat `repeat`: rotated, so drift over a run's time falls on every arm.
pub fn arm_order(case: usize, repeat: usize) -> [Arm; 3] {
    let k = (case + repeat) % 3;
    [Arm::ALL[k], Arm::ALL[(k + 1) % 3], Arm::ALL[(k + 2) % 3]]
}

/// How a verdict judges a candidate.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Mode {
    /// Prompts and skills: the candidate must beat the noise floor.
    Improve,
    /// Notes: the candidate may not fall below the baseline beyond it.
    Hold,
}

/// One case's results in a finished run: passes per arm over its repeats,
/// and repeats that have no verdict (the provider failed).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Tally {
    pub split: Split,
    pub must_pass: bool,
    pub repeats: u32,
    pub baseline: u32,
    pub replica: u32,
    pub candidate: u32,
    /// Results with no verdict, over all arms.
    pub unjudged: u32,
}

/// A run's verdict. Counts only, never a held-out case's name.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct RunVerdict {
    pub pass: bool,
    /// Why it failed: `incomplete`, `no_held_out_cases`, `must_pass`,
    /// `regression`, `within_noise` or `not_significant`.
    pub reason: Option<String>,
    pub mode: Mode,
    pub held_out_cases: u32,
    pub baseline: u32,
    pub replica: u32,
    pub candidate: u32,
    pub floor: u32,
    /// The exact McNemar test, with 20 or more held-out cases in `improve`.
    pub p_value: Option<f64>,
    pub must_pass_failures: u32,
}

/// The gate on a finished run: complete, no `must_pass` case failing in any
/// candidate repeat, and on held-out cases the candidate against the
/// baseline, beyond the floor that the baseline and its replica differ by.
pub fn gate(mode: Mode, cases: &[Tally]) -> RunVerdict {
    let held: Vec<&Tally> = cases.iter().filter(|c| c.split == Split::HeldOut).collect();
    let sum = |f: fn(&Tally) -> u32| held.iter().map(|c| f(c)).sum::<u32>();
    let (baseline, replica, candidate) = (
        sum(|c| c.baseline),
        sum(|c| c.replica),
        sum(|c| c.candidate),
    );
    let floor = baseline.abs_diff(replica);
    let must_pass_failures = cases
        .iter()
        .filter(|c| c.must_pass && c.candidate < c.repeats)
        .count() as u32;
    let mut verdict = RunVerdict {
        pass: false,
        reason: None,
        mode,
        held_out_cases: held.len() as u32,
        baseline,
        replica,
        candidate,
        floor,
        p_value: None,
        must_pass_failures,
    };
    let fail = |mut v: RunVerdict, why: &str| {
        v.reason = Some(why.into());
        v
    };
    if cases.iter().any(|c| c.unjudged > 0) {
        return fail(verdict, "incomplete");
    }
    if held.is_empty() {
        return fail(verdict, "no_held_out_cases");
    }
    if must_pass_failures > 0 {
        return fail(verdict, "must_pass");
    }
    if i64::from(candidate) < i64::from(baseline) - i64::from(floor) {
        return fail(verdict, "regression");
    }
    if mode == Mode::Improve {
        if i64::from(candidate) - i64::from(baseline) <= i64::from(floor) {
            return fail(verdict, "within_noise");
        }
        if held.len() >= 20 {
            let majority = |passes: u32, repeats: u32| passes * 2 > repeats;
            let (mut b, mut c) = (0u64, 0u64);
            for case in &held {
                match (
                    majority(case.baseline, case.repeats),
                    majority(case.candidate, case.repeats),
                ) {
                    (true, false) => b += 1,
                    (false, true) => c += 1,
                    _ => {}
                }
            }
            let p = mcnemar_exact(b, c);
            verdict.p_value = Some(p);
            if p >= 0.05 {
                return fail(verdict, "not_significant");
            }
        }
    }
    verdict.pass = true;
    verdict
}

/// The exact two-sided McNemar test on `b` and `c` discordant pairs: twice
/// the binomial tail at the smaller count, at most 1.
pub fn mcnemar_exact(b: u64, c: u64) -> f64 {
    let n = b + c;
    if n == 0 {
        return 1.0;
    }
    let k = b.min(c);
    // log C(n, i) - n log 2, summed with care for large n.
    let mut tail = 0.0_f64;
    let mut log_choose = 0.0_f64; // log C(n, 0)
    for i in 0..=k {
        if i > 0 {
            log_choose += ((n - i + 1) as f64).ln() - (i as f64).ln();
        }
        tail += (log_choose - n as f64 * std::f64::consts::LN_2).exp();
    }
    (2.0 * tail).min(1.0)
}
