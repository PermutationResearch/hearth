//! The eval harness, phase 2 (docs/plans/eval-harness.md): suites of cases a
//! team keeps, and runs that compare a candidate configuration with the
//! baseline on them.
//!
//! A person runs evals through the API: the local admin may not view
//! threads. A run is a row advanced on a tick ([`Threads::advance_evals`]) by
//! the control plane holding its lease; each result is stored as it lands,
//! interrupted runs remain uncertain for reconciliation.

use std::collections::hash_map::Entry;

use hearth_agent_tools::ToolDefinition;
use serde::Deserialize;

use super::eval::Rebuilt;
use super::telemetry::request_estimate;
use super::*;
use crate::eval::{
    self, Arm, Call, Case, Configuration, GRADER_VERSION, Grader, Mode, RunVerdict, Split, Tally,
    TestedReplies,
};
use crate::notes::TeamNoteCheck;

/// How long a control plane holds a run between results. Before each model
/// call the lease is extended by the model's whole timeout on top, so it
/// cannot lapse while a call is out.
const LEASE_SECS: f64 = 60.0;
/// The longest reason a result keeps: `eval_results.reason` refuses more.
const REASON_CHARS: usize = 500;
/// Results one tick records at most before it lets the run go.
const CALLS_PER_TICK: usize = 30;
/// Above this share of a run's calls with no verdict, the run stops.
const UNJUDGED_SHARE: f64 = 0.10;

/// A suite as its team sees it: how many cases are held out, never which.
#[derive(Debug, Serialize, PartialEq, Eq)]
pub struct SuiteView {
    pub name: String,
    pub version: i32,
    pub dev_cases: i64,
    pub held_out_cases: i64,
}

/// A suite's dev cases whose threads the caller may view.
#[derive(Debug, Serialize)]
pub struct DevCases {
    pub version: i32,
    pub cases: Vec<Case>,
    pub held_out_cases: i64,
}

/// What a run is started with.
#[derive(Clone, Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct NewRun {
    #[serde(default)]
    pub candidate: Configuration,
    /// A configured model for every call; the default model when absent.
    #[serde(default)]
    pub model: Option<String>,
    #[serde(default = "default_repeats")]
    pub repeats: i32,
    pub mode: Mode,
    /// Refused before any call when its estimate is higher.
    pub budget_tokens: i64,
}

fn default_repeats() -> i32 {
    3
}

/// A run as its team sees it: per-case results for dev cases only, and
/// held-out cases as counts in the verdict.
#[derive(Debug, Serialize)]
pub struct RunView {
    pub id: Uuid,
    pub suite: String,
    pub state: String,
    pub mode: Mode,
    pub repeats: i32,
    pub model: String,
    pub baseline: String,
    pub candidate: String,
    pub estimate_tokens: i64,
    pub budget_tokens: i64,
    /// The digest of the candidate's `grade_as`, when it translates calls.
    pub grading: Option<String>,
    /// The tool block's size in the baseline and candidate arms, summed over
    /// held-out cases (eval::ToolTokens).
    pub baseline_tool_tokens: i64,
    pub candidate_tool_tokens: i64,
    /// Cases whose graders expect a tool the candidate's tool set dropped.
    pub dropped: Dropped,
    /// Results recorded, of all the run will make.
    pub done: i64,
    pub total: i64,
    pub dev: Vec<DevResult>,
    pub verdict: Option<RunVerdict>,
    pub reason: Option<String>,
}

/// Cases a candidate cannot pass because a tool their grader expects is not
/// in its tool set: dev cases the viewer may see by name, held-out ones as a
/// count.
#[derive(Debug, Default, Serialize, PartialEq, Eq)]
pub struct Dropped {
    pub dev: Vec<String>,
    pub held_out: i64,
}

/// A passing verdict whose model has since changed its binding, so it no
/// longer holds (docs/plans/eval-tool-sets.md, phase 3).
#[derive(Debug, Serialize, PartialEq, Eq)]
pub struct StaleVerdict {
    pub run: Uuid,
    pub mode: Mode,
    pub model: String,
    pub candidate: String,
    pub grading: Option<String>,
}

/// What a recheck found and queued.
#[derive(Debug, Serialize)]
pub struct Recheck {
    pub stale: Vec<StaleVerdict>,
    pub queued: Vec<RunView>,
}

#[derive(Debug, Serialize, PartialEq, Eq)]
pub struct DevResult {
    pub case: String,
    pub baseline: u32,
    pub replica: u32,
    pub candidate: u32,
    /// The candidate's reason codes where it failed.
    pub reasons: Vec<String>,
}

fn person(who: &Principal) -> Result<Uuid> {
    who.user_id()
        .ok_or_else(|| Error::Denied("evals are run by a signed-in person".into()))
}

fn stored_mode(text: String) -> Result<Mode> {
    Mode::parse(&text).ok_or_else(|| Error::Internal(format!("stored eval mode {text:?}")))
}

fn suite_name_ok(name: &str) -> bool {
    let mut chars = name.chars();
    name.len() <= 40
        && chars.next().is_some_and(|c| c.is_ascii_lowercase())
        && chars.all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-')
}

/// A suite of a team: its id, version and split salt.
struct SuiteRow {
    id: Uuid,
    version: i32,
    salt: Vec<u8>,
}

async fn suite_row(
    client: &impl GenericClient,
    team: Uuid,
    name: &str,
    lock: bool,
) -> Result<SuiteRow> {
    let sql = format!(
        "SELECT id, version, split_salt FROM eval_suites WHERE team_id = $1 AND name = $2{}",
        if lock { " FOR UPDATE" } else { "" }
    );
    client
        .query_opt(&sql, &[&team, &name])
        .await?
        .map(|row| SuiteRow {
            id: row.get(0),
            version: row.get(1),
            salt: row.get(2),
        })
        .ok_or_else(|| Error::NotFound(format!("no eval suite {name}")))
}

async fn suite_view(client: &impl GenericClient, suite: Uuid) -> Result<SuiteView> {
    let row = client
        .query_one(
            "SELECT s.name, s.version,
                    count(c.id) FILTER (WHERE c.split = 'dev'),
                    count(c.id) FILTER (WHERE c.split = 'held_out')
               FROM eval_suites s
               LEFT JOIN eval_cases c ON c.suite_id = s.id AND c.removed_at IS NULL
              WHERE s.id = $1
              GROUP BY s.id",
            &[&suite],
        )
        .await?;
    Ok(SuiteView {
        name: row.get(0),
        version: row.get(1),
        dev_cases: row.get(2),
        held_out_cases: row.get(3),
    })
}

/// The first thread of `thread`'s chain: predecessors and parents followed
/// to the top, so a successor and a subagent stay with their conversation.
async fn chain_root(client: &impl GenericClient, thread: Uuid) -> Result<Uuid> {
    client
        .query_opt(
            "WITH RECURSIVE up (id, next, depth) AS (
                 SELECT id, coalesce(predecessor_thread_id, parent_thread_id), 0
                   FROM threads WHERE id = $1
                 UNION ALL
                 SELECT t.id, coalesce(t.predecessor_thread_id, t.parent_thread_id), up.depth + 1
                   FROM threads t JOIN up ON t.id = up.next
                  WHERE up.depth < 1000)
             SELECT id FROM up WHERE next IS NULL LIMIT 1",
            &[&thread],
        )
        .await?
        .map(|row| row.get(0))
        .ok_or_else(|| Error::Internal(format!("thread {thread} has no chain root")))
}

/// A stored case, as a run uses it.
struct CaseRow {
    id: i64,
    name: String,
    thread: Uuid,
    turn: i64,
    step: i32,
    split: Split,
    must_pass: bool,
    grader: Grader,
    replies: Value,
}

fn case_row(row: &tokio_postgres::Row) -> Result<CaseRow> {
    let split: String = row.get(6);
    Ok(CaseRow {
        id: row.get(0),
        name: row.get(1),
        thread: row.get(2),
        turn: row.get(3),
        step: row.get(4),
        split: if split == "held_out" {
            Split::HeldOut
        } else {
            Split::Dev
        },
        must_pass: row.get(5),
        grader: serde_json::from_value(row.get(7))
            .map_err(|e| Error::Internal(format!("stored grader: {e}")))?,
        replies: row.get(8),
    })
}

const CASE_COLUMNS: &str = "id, name, thread_id, turn_seq, step, must_pass, split, grader, replies";

impl CaseRow {
    fn case(&self) -> Result<Case> {
        Ok(Case {
            name: self.name.clone(),
            thread: self.thread,
            turn: self.turn,
            step: self.step as usize,
            must_pass: self.must_pass,
            grader: self.grader.clone(),
            replies: serde_json::from_value::<TestedReplies>(self.replies.clone())
                .map_err(|e| Error::Internal(format!("stored replies: {e}")))?,
        })
    }
}

/// The digest of a run's case set: each case's id, side, `must_pass`,
/// grader and tested replies.
fn case_set_digest(cases: &[CaseRow]) -> String {
    let mut hash = Sha256::new();
    for case in cases {
        let part = json!([
            case.id,
            case.split == Split::HeldOut,
            case.must_pass,
            case.grader,
            case.replies
        ])
        .to_string();
        hash.update((part.len() as u64).to_be_bytes());
        hash.update(part.as_bytes());
    }
    format!("sha256:{}", hex(&hash.finalize()))
}

/// A model's binding: its kind, URL and provider id, and its edit format
/// when it has one, digested. The edit format changes the tools the model's
/// threads are offered, so setting or changing it makes earlier verdicts
/// stale. It is appended only when set, so a binding recorded before it
/// existed still matches.
fn binding(model: &Model) -> String {
    let c = &model.config;
    let mut bound = format!("{:?}|{}|{}", c.kind, c.base_url, c.model);
    if let Some(format) = c.edit_format {
        bound.push_str("|edit_format=");
        bound.push_str(format.as_str());
    }
    format!("sha256:{}", hex(&Sha256::digest(bound.as_bytes())))
}

/// Eval arms are built from the global tool block (`specs()`), not the
/// model-specific one its threads are offered (`specs_for`). A verdict on a
/// model with its own edit format would therefore cover tools its threads
/// never see, so none is started or reported until the arms evaluate the
/// model's own tool block.
fn refuse_model_specific_tools(model: &Model) -> Result<()> {
    match model.config.edit_format {
        None => Ok(()),
        Some(format) => Err(Error::Invalid(format!(
            "model {} sets edit_format = \"{}\": evals do not evaluate model-specific \
             tool blocks yet, so no verdict can cover it",
            model.config.name,
            format.as_str()
        ))),
    }
}

/// The tools with a configuration's descriptions, or its whole tool set.
fn configured_tools(tools: &[ToolDefinition], config: &Configuration) -> Vec<ToolDefinition> {
    if let Some(set) = &config.tool_set {
        return set.iter().map(eval::ToolText::definition).collect();
    }
    tools
        .iter()
        .map(|tool| {
            let mut tool = tool.clone();
            if let Some(description) = config.tools.get(&tool.name) {
                tool.description = description.clone();
            }
            tool
        })
        .collect()
}

/// The tools a candidate offers where a thread was offered `offered`, out of
/// the control plane's configured tools (`configured`, their names). With a
/// tool set, the thread's selection still applies: a configured tool is
/// offered when the thread was offered it, under the set's name or as the
/// tool a renamed one is graded as. A tool new to the set is offered in
/// every case, and one outside the configuration (`skill`) stays as it was.
fn candidate_tools(
    offered: &[ToolDefinition],
    configured: &[&str],
    config: &Configuration,
) -> Vec<ToolDefinition> {
    let Some(set) = &config.tool_set else {
        return configured_tools(offered, config);
    };
    let was_offered = |name: &str| offered.iter().any(|t| t.name == name);
    let reaches = |name: &str| !configured.contains(&name) || was_offered(name);
    let mut tools: Vec<ToolDefinition> = set
        .iter()
        .filter(|tool| match config.grade_as.get(&tool.name) {
            _ if configured.contains(&tool.name.as_str()) => was_offered(&tool.name),
            Some(grade) => reaches(&grade.tool),
            None => true,
        })
        .map(eval::ToolText::definition)
        .collect();
    for tool in offered {
        if !configured.contains(&tool.name.as_str()) && !tools.iter().any(|t| t.name == tool.name) {
            tools.push(tool.clone());
        }
    }
    tools
}

/// What one arm sends at a decision point: the baseline's and the replica's
/// request is the rebuilt one; the candidate's has its system text, view
/// doc and tools.
fn arm_request(
    thread: &Thread,
    rebuilt: &Rebuilt,
    arm: Arm,
    config: &Configuration,
    configured: &[&str],
) -> (Vec<ChatMessage>, Vec<ToolDefinition>) {
    if arm != Arm::Candidate {
        return (rebuilt.messages.clone(), rebuilt.tools.clone());
    }
    let notes = arm_block(thread, arm, config);
    let mut messages = rebuilt.messages.clone();
    messages[0] = ChatMessage::text(
        ChatRole::System,
        thread.system_with(
            config.system.as_deref().unwrap_or(SYSTEM),
            config.view_doc.as_deref().unwrap_or(prompts::VIEW_DOC),
            notes.as_deref(),
        ),
    );
    let mut tools = candidate_tools(&rebuilt.tools, configured, config);
    if config.skill.is_some() && !tools.iter().any(|t| t.name == "skill") {
        tools.extend(tools::definitions(&[tools::skill_spec()]));
    }
    (messages, tools)
}

/// The frozen block one arm sends: the thread's own for the baseline and the
/// replica; for the candidate, with its team note and its skill.
fn arm_block(thread: &Thread, arm: Arm, config: &Configuration) -> Option<String> {
    if arm != Arm::Candidate {
        return thread.notes.clone();
    }
    let notes = match &config.team_note {
        Some(note) => Some(crate::notes::with_team_entry(thread.notes.as_deref(), note)),
        None => thread.notes.clone(),
    };
    match &config.skill {
        Some(skill) => Some(crate::skills::with_candidate(
            notes.as_deref(),
            &skill.name,
            &skill.description,
        )),
        None => notes,
    }
}

/// The skill a reply loads, when it loads one the arm's own index lists: its
/// only tool call is `skill`, in a request that offers the tool. Any other
/// reply, a second load included, is graded as it stands.
fn loaded_skill(
    tools: &[ToolDefinition],
    index: &[String],
    reply: &crate::models::Reply,
) -> Option<(hearth_agent_transport::ProviderToolCall, String)> {
    if !tools.iter().any(|t| t.name == "skill") {
        return None;
    }
    let [call] = reply.tool_calls.as_slice() else {
        return None;
    };
    if call.name != "skill" {
        return None;
    }
    let arguments: Value = serde_json::from_str(&call.arguments).ok()?;
    let name = crate::skills::requested_name(&arguments).to_owned();
    index.contains(&name).then(|| (call.clone(), name))
}

/// The request a reply loading `name` would lead to, for the budget
/// estimate: the same construction as [`after_load`]. The loading reply's
/// own text and reasoning are not in it; the estimate adds them as one more
/// `output`.
fn load_request(messages: &[ChatMessage], name: &str, body: Option<&str>) -> Vec<ChatMessage> {
    let call = hearth_agent_transport::ProviderToolCall {
        id: "estimate".into(),
        name: "skill".into(),
        arguments: json!({"name": name}).to_string(),
    };
    let reply = crate::models::Reply {
        text: String::new(),
        tool_calls: vec![call.clone()],
        usage: crate::models::Usage::default(),
        truncated: false,
        stop: None,
        reasoning: Vec::new(),
    };
    after_load(
        messages,
        &reply,
        &call,
        &crate::skills::tool_output(name, body),
    )
}

/// One eval model call as an arm asks it: the request and the idempotency
/// key its attempts extend.
struct Ask<'a> {
    messages: &'a [ChatMessage],
    tools: &'a [ToolDefinition],
    key: String,
}

/// The request after a reply that loaded a skill: the first request, the
/// assistant's call and the `skill` tool's own output, made the way a thread
/// makes them from its journal (`run_messages`), so the arm is graded on the
/// request a thread would send.
fn after_load(
    messages: &[ChatMessage],
    reply: &crate::models::Reply,
    call: &hearth_agent_transport::ProviderToolCall,
    outcome: &crate::tools::Outcome,
) -> Vec<ChatMessage> {
    let event = |seq: i64, kind: &str, payload: Value| super::StoredEvent {
        seq,
        at_unix: 0,
        actor_kind: "system".into(),
        actor_user: None,
        kind: kind.into(),
        payload,
        machine_seq: seq,
    };
    let assistant = event(
        1,
        "assistant.message",
        json!({
            "text": reply.text,
            "tool_calls": reply.tool_calls.iter().map(|c| json!({
                "id": c.id, "name": c.name, "arguments": c.arguments,
            })).collect::<Vec<_>>(),
        }),
    );
    let result = event(
        2,
        "tool.result",
        json!({"call_id": call.id, "is_error": outcome.is_error, "output": outcome.text}),
    );
    let mut state = HashMap::new();
    if !reply.reasoning.is_empty() {
        state.insert(1, reply.reasoning.clone());
    }
    let mut follow = messages.to_vec();
    follow.extend(super::run::run_messages(&[assistant, result], &state));
    follow
}

/// `reason` cut to the [`REASON_CHARS`] a stored result keeps: whole
/// characters, the last one `…` when it was cut.
fn stored_reason(reason: &str) -> String {
    if reason.chars().count() <= REASON_CHARS {
        return reason.to_owned();
    }
    let mut cut: String = reason.chars().take(REASON_CHARS - 1).collect();
    cut.push('…');
    cut
}

fn configuration_digest(tools: &[ToolDefinition], config: &Configuration) -> String {
    eval::configuration_digest_with(
        config.system.as_deref().unwrap_or(SYSTEM),
        config.view_doc.as_deref().unwrap_or(prompts::VIEW_DOC),
        &configured_tools(tools, config),
        config.team_note.as_deref(),
        config.skill.as_ref(),
    )
}

/// The code's own configuration digest: its system text, view doc and
/// built-in tools. `docs/verification/evals/CONFIGURATION` records it; a
/// change to it needs a passing `improve` verdict (eval harness, phase 3).
pub fn code_configuration_digest() -> String {
    eval::configuration_digest(
        SYSTEM,
        prompts::VIEW_DOC,
        &tools::definitions(&tools::builtin()),
    )
}

/// The code's own configuration as a candidate (`hearth-control eval
/// candidate`): its system text, view doc and built-in tools as a tool set.
/// It digests to [`code_configuration_digest`], so run on a control plane
/// built from the code before a change, it measures that change.
pub fn code_candidate() -> Configuration {
    let tool_set = tools::definitions(&tools::builtin())
        .into_iter()
        .map(|tool| eval::ToolText {
            name: tool.name,
            description: tool.description,
            parameters: tool.parameters,
        })
        .collect();
    Configuration {
        system: Some(SYSTEM.into()),
        view_doc: Some(prompts::VIEW_DOC.into()),
        tool_set: Some(tool_set),
        ..Configuration::default()
    }
}

/// A model's reply as graders see it.
fn graded(reply: &crate::models::Reply) -> eval::Reply {
    eval::Reply {
        text: reply.text.clone(),
        calls: reply
            .tool_calls
            .iter()
            .map(|call| Call {
                name: call.name.clone(),
                arguments: serde_json::from_str(&call.arguments)
                    .unwrap_or_else(|_| Value::String(call.arguments.clone())),
            })
            .collect(),
    }
}

/// A run's row.
struct RunRow {
    id: Uuid,
    case_ids: Vec<i64>,
    overrides: Configuration,
    model: String,
    binding: String,
    repeats: i32,
    mode: Mode,
    started_by: Uuid,
    tools: eval::ToolTokens,
}

impl RunRow {
    /// A reply as `arm`'s graders see it: the candidate's calls translated by
    /// its `grade_as`, the other arms' as they stand.
    fn graded(&self, arm: Arm, reply: &crate::models::Reply) -> eval::Reply {
        match arm {
            Arm::Candidate => self.overrides.graded(graded(reply)),
            Arm::Baseline | Arm::Replica => graded(reply),
        }
    }
}

impl Threads {
    /// The tools this control plane configures, by name: what a candidate's
    /// tool set stands in for ([`candidate_tools`]).
    fn configured_names(&self) -> Vec<&'static str> {
        self.specs().iter().map(|s| s.name).collect()
    }

    /// Create an empty suite in a team.
    pub async fn create_eval_suite<R: HostRpc>(
        &self,
        control: &Control<R>,
        who: &Principal,
        team: &str,
        name: &str,
    ) -> Result<SuiteView> {
        let user = person(who)?;
        let team = control.team_for(who, team, Action::ViewTeam).await?;
        if !suite_name_ok(name) {
            return Err(Error::Invalid(
                "a suite's name is 1 to 40 of a-z, 0-9 and '-', starting with a letter".into(),
            ));
        }
        let client = self.inner.pool.get().await?;
        let id = Uuid::new_v4();
        let salt = Uuid::new_v4().as_bytes().to_vec();
        let created = client
            .execute(
                "INSERT INTO eval_suites (id, team_id, name, split_salt, created_by)
                 VALUES ($1, $2, $3, $4, $5) ON CONFLICT (team_id, name) DO NOTHING",
                &[&id, &team.id, &name, &salt, &user],
            )
            .await?;
        if created == 0 {
            return Err(Error::Conflict(format!("eval suite {name} exists")));
        }
        suite_view(&*client, id).await
    }

    /// The team's suites.
    pub async fn eval_suites<R: HostRpc>(
        &self,
        control: &Control<R>,
        who: &Principal,
        team: &str,
    ) -> Result<Vec<SuiteView>> {
        let team = control.team_for(who, team, Action::ViewTeam).await?;
        let client = self.inner.pool.get().await?;
        let ids: Vec<Uuid> = client
            .query(
                "SELECT id FROM eval_suites WHERE team_id = $1 ORDER BY name",
                &[&team.id],
            )
            .await?
            .iter()
            .map(|row| row.get(0))
            .collect();
        let mut out = Vec::new();
        for id in ids {
            out.push(suite_view(&*client, id).await?);
        }
        Ok(out)
    }

    /// Add a case. It must name a decision point the caller may rebuild in
    /// the suite's team, and its tested replies must prove its grader. Its
    /// side of the split comes from its thread's chain and is not returned.
    pub async fn add_eval_case<R: HostRpc>(
        &self,
        control: &Control<R>,
        who: &Principal,
        team: &str,
        suite: &str,
        case: &Case,
    ) -> Result<SuiteView> {
        let user = person(who)?;
        let team = control.team_for(who, team, Action::ViewTeam).await?;
        if case.name.chars().count() > 100 || case.name.chars().any(char::is_control) {
            return Err(Error::Invalid(
                "a case's name is at most 100 characters, on one line".into(),
            ));
        }
        let problems = case.problems();
        if !problems.is_empty() {
            return Err(Error::Invalid(format!(
                "the case does not prove its grader: {}",
                problems.join("; ")
            )));
        }
        self.eval_case(control, who, case.thread, case.turn, case.step)
            .await?;
        if self.thread(case.thread).await?.team_id != team.id {
            return Err(Error::Invalid(
                "the case's thread is in another team".into(),
            ));
        }
        let mut client = self.inner.pool.get().await?;
        let root = chain_root(&*client, case.thread).await?;
        let tx = client.transaction().await?;
        let row = suite_row(&tx, team.id, suite, true).await?;
        let split = eval::split_for(&row.salt, root);
        let grader =
            serde_json::to_value(&case.grader).map_err(|e| Error::Internal(e.to_string()))?;
        let replies =
            serde_json::to_value(&case.replies).map_err(|e| Error::Internal(e.to_string()))?;
        let added = tx
            .execute(
                "INSERT INTO eval_cases (suite_id, name, thread_id, turn_seq, step, split,
                                         must_pass, grader, replies, added_by)
                 VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10) ON CONFLICT DO NOTHING",
                &[
                    &row.id,
                    &case.name,
                    &case.thread,
                    &case.turn,
                    &(case.step as i32),
                    &split.as_str(),
                    &case.must_pass,
                    &grader,
                    &replies,
                    &user,
                ],
            )
            .await?;
        if added == 0 {
            return Err(Error::Conflict(format!(
                "the suite has a case named {} or at that decision point",
                case.name
            )));
        }
        tx.execute(
            "UPDATE eval_suites SET version = version + 1 WHERE id = $1",
            &[&row.id],
        )
        .await?;
        tx.commit().await?;
        suite_view(&*client, row.id).await
    }

    /// The suite's dev cases whose threads the caller may view. Held-out
    /// cases are only counted: nothing here reads them.
    pub async fn eval_cases<R: HostRpc>(
        &self,
        control: &Control<R>,
        who: &Principal,
        team: &str,
        suite: &str,
    ) -> Result<DevCases> {
        let team = control.team_for(who, team, Action::ViewTeam).await?;
        let client = self.inner.pool.get().await?;
        let row = suite_row(&*client, team.id, suite, false).await?;
        let rows = client
            .query(
                &format!(
                    "SELECT {CASE_COLUMNS} FROM eval_cases
                      WHERE suite_id = $1 AND removed_at IS NULL AND split = 'dev' ORDER BY id"
                ),
                &[&row.id],
            )
            .await?;
        drop(client);
        let mut cases = Vec::new();
        for row in &rows {
            let case = case_row(row)?;
            if self
                .authorized(control, who, case.thread, Action::ViewThread)
                .await
                .is_ok()
            {
                cases.push(case.case()?);
            }
        }
        let client = self.inner.pool.get().await?;
        let view = suite_view(&*client, row.id).await?;
        Ok(DevCases {
            version: view.version,
            cases,
            held_out_cases: view.held_out_cases,
        })
    }

    /// Remove a case the caller may view.
    pub async fn remove_eval_case<R: HostRpc>(
        &self,
        control: &Control<R>,
        who: &Principal,
        team: &str,
        suite: &str,
        name: &str,
    ) -> Result<SuiteView> {
        let user = person(who)?;
        let team = control.team_for(who, team, Action::ViewTeam).await?;
        let mut client = self.inner.pool.get().await?;
        let tx = client.transaction().await?;
        let row = suite_row(&tx, team.id, suite, true).await?;
        let missing = || Error::NotFound(format!("no case {name} in suite {suite}"));
        let thread: Uuid = tx
            .query_opt(
                "SELECT thread_id FROM eval_cases
                  WHERE suite_id = $1 AND name = $2 AND removed_at IS NULL",
                &[&row.id, &name],
            )
            .await?
            .ok_or_else(missing)?
            .get(0);
        if self
            .authorized(control, who, thread, Action::ViewThread)
            .await
            .is_err()
        {
            return Err(missing());
        }
        tx.execute(
            "UPDATE eval_cases SET removed_at = clock_timestamp(), removed_by = $3
              WHERE suite_id = $1 AND name = $2 AND removed_at IS NULL",
            &[&row.id, &name, &user],
        )
        .await?;
        tx.execute(
            "UPDATE eval_suites SET version = version + 1 WHERE id = $1",
            &[&row.id],
        )
        .await?;
        tx.commit().await?;
        suite_view(&*client, row.id).await
    }

    /// Start a run of every case of the suite. Each case is rebuilt as the
    /// caller first, so a run never starts on a case its starter may not
    /// view, and its size is estimated and refused over its budget.
    pub async fn start_eval_run<R: HostRpc>(
        &self,
        control: &Control<R>,
        who: &Principal,
        team: &str,
        suite: &str,
        new: NewRun,
    ) -> Result<RunView> {
        let user = person(who)?;
        let team_row = control.team_for(who, team, Action::ViewTeam).await?;
        if !(1..=10).contains(&new.repeats) {
            return Err(Error::Invalid("repeats is 1 to 10".into()));
        }
        if new.budget_tokens <= 0 {
            return Err(Error::Invalid(
                "the budget is a positive number of tokens".into(),
            ));
        }
        let name = new
            .model
            .clone()
            .or_else(|| self.inner.models.default_name().map(str::to_owned))
            .ok_or_else(|| Error::Invalid("name a model: none is the default".into()))?;
        let model = self
            .inner
            .models
            .get(&name)
            .ok_or_else(|| Error::Invalid(format!("model {name} is not configured")))?;
        refuse_model_specific_tools(&model)?;
        let tools = tools::definitions(&self.specs());
        let configured = self.configured_names();
        if let Some(unknown) = new
            .candidate
            .tools
            .keys()
            .find(|name| !tools.iter().any(|t| &t.name == *name))
        {
            return Err(Error::Invalid(format!("no tool {unknown} to describe")));
        }
        let problems = new.candidate.problems();
        if !problems.is_empty() {
            return Err(Error::Invalid(problems.join("; ")));
        }
        if let Some(note) = &new.candidate.team_note
            && crate::notes::check_entry(note)? != *note
        {
            return Err(Error::Invalid(
                "a candidate's team note is written as it would be added: trimmed, on one line"
                    .into(),
            ));
        }
        if let Some(skill) = &new.candidate.skill
            && crate::skills::check_draft(&skill.name, &skill.description, &skill.body)? != *skill
        {
            return Err(Error::Invalid(
                "a candidate's skill is written as it would be stored: its description trimmed, \
                 its body without trailing space"
                    .into(),
            ));
        }
        let client = self.inner.pool.get().await?;
        let row = suite_row(&*client, team_row.id, suite, false).await?;
        let cases = client
            .query(
                &format!(
                    "SELECT {CASE_COLUMNS} FROM eval_cases
                      WHERE suite_id = $1 AND removed_at IS NULL ORDER BY id"
                ),
                &[&row.id],
            )
            .await?
            .iter()
            .map(case_row)
            .collect::<Result<Vec<_>>>()?;
        drop(client);
        if cases.is_empty() {
            return Err(Error::Invalid(format!("suite {suite} has no cases")));
        }
        let output = u64::from(model.config.max_output_tokens);
        let mut estimate = 0_u64;
        let mut sizes = eval::ToolTokens::default();
        for case in &cases {
            let rebuilt = self
                .eval_case(control, who, case.thread, case.turn, case.step as usize)
                .await
                .map_err(|e| {
                    Error::Denied(format!(
                        "case {} cannot be rebuilt: {}",
                        case.name,
                        e.message()
                    ))
                })?;
            let thread = self.thread(case.thread).await?;
            for arm in Arm::ALL {
                let (messages, tools) =
                    arm_request(&thread, &rebuilt, arm, &new.candidate, &configured);
                estimate += request_estimate(&messages, &tools)? + output;
                if case.split == Split::HeldOut {
                    // The tool block alone: an empty request with these tools.
                    let size = request_estimate(&[], &tools)?;
                    match arm {
                        Arm::Baseline => sizes.baseline += size,
                        Arm::Candidate => sizes.candidate += size,
                        Arm::Replica => {}
                    }
                }
                // An arm that may load a skill may make a second call: count
                // it, with the largest output its index could load. That call
                // also sends back the loading reply, whose text and reasoning
                // may take up to `output`, before making a reply of its own.
                if tools.iter().any(|t| t.name == "skill") {
                    let block = arm_block(&thread, arm, &new.candidate);
                    let mut loads = Vec::new();
                    for name in crate::skills::index_names(block.as_deref()) {
                        let body = self
                            .arm_skill_body(&thread, arm, &new.candidate, &name)
                            .await?;
                        loads.push((name, body));
                    }
                    if let Some((name, body)) = crate::skills::heaviest_load(loads) {
                        let follow = load_request(&messages, &name, body.as_deref());
                        estimate += request_estimate(&follow, &tools)? + 2 * output;
                    }
                }
            }
        }
        let estimate = estimate * new.repeats as u64;
        if estimate > new.budget_tokens as u64 {
            return Err(Error::Invalid(format!(
                "the run would use about {estimate} tokens, over its budget of {}",
                new.budget_tokens
            )));
        }
        let id = Uuid::new_v4();
        let overrides =
            serde_json::to_value(&new.candidate).map_err(|e| Error::Internal(e.to_string()))?;
        let client = self.inner.pool.get().await?;
        client
            .execute(
                "INSERT INTO eval_runs (id, suite_id, suite_version, case_ids, case_set, baseline,
                                        candidate, overrides, model, binding, grader_version,
                                        repeats, mode, budget_tokens, estimate_tokens, started_by,
                                        grading, baseline_tool_tokens, candidate_tool_tokens)
                 VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11, $12, $13, $14, $15, $16,
                         $17, $18, $19)",
                &[
                    &id,
                    &row.id,
                    &row.version,
                    &cases.iter().map(|c| c.id).collect::<Vec<_>>(),
                    &case_set_digest(&cases),
                    &configuration_digest(&tools, &Configuration::default()),
                    &configuration_digest(&tools, &new.candidate),
                    &overrides,
                    &name,
                    &binding(&model),
                    &GRADER_VERSION,
                    &new.repeats,
                    &new.mode.as_str(),
                    &new.budget_tokens,
                    &(estimate as i64),
                    &user,
                    &new.candidate.grading_digest(),
                    &(sizes.baseline as i64),
                    &(sizes.candidate as i64),
                ],
            )
            .await?;
        drop(client);
        self.eval_run_view(control, who, id).await
    }

    /// A run of one of the team's suites.
    pub async fn eval_run<R: HostRpc>(
        &self,
        control: &Control<R>,
        who: &Principal,
        team: &str,
        run: Uuid,
    ) -> Result<RunView> {
        let team = control.team_for(who, team, Action::ViewTeam).await?;
        let client = self.inner.pool.get().await?;
        let ours = client
            .query_opt(
                "SELECT 1 FROM eval_runs r JOIN eval_suites s ON s.id = r.suite_id
                  WHERE r.id = $1 AND s.team_id = $2",
                &[&run, &team.id],
            )
            .await?
            .is_some();
        drop(client);
        if !ours {
            return Err(Error::NotFound(format!("no eval run {run}")));
        }
        self.eval_run_view(control, who, run).await
    }

    /// The latest passing run whose verdict still holds for `candidate` (a
    /// configuration digest) on `model`, graded with `grading` (the digest of
    /// its `grade_as`; `None` when it translates no call): the suite's
    /// version and cases, the baseline, the model's binding and the graders
    /// unchanged since.
    #[allow(clippy::too_many_arguments)]
    pub async fn eval_verdict<R: HostRpc>(
        &self,
        control: &Control<R>,
        who: &Principal,
        team: &str,
        suite: &str,
        candidate: &str,
        model: &str,
        grading: Option<&str>,
    ) -> Result<Option<RunView>> {
        let team = control.team_for(who, team, Action::ViewTeam).await?;
        let Some(configured) = self.inner.models.get(model) else {
            return Ok(None);
        };
        refuse_model_specific_tools(&configured)?;
        let tools = tools::definitions(&self.specs());
        let client = self.inner.pool.get().await?;
        let row = suite_row(&*client, team.id, suite, false).await?;
        let cases = client
            .query(
                &format!(
                    "SELECT {CASE_COLUMNS} FROM eval_cases
                      WHERE suite_id = $1 AND removed_at IS NULL ORDER BY id"
                ),
                &[&row.id],
            )
            .await?
            .iter()
            .map(case_row)
            .collect::<Result<Vec<_>>>()?;
        let found: Option<Uuid> = client
            .query_opt(
                "SELECT id FROM eval_runs
                  WHERE suite_id = $1 AND state = 'passed' AND suite_version = $2
                    AND case_set = $3 AND baseline = $4 AND candidate = $5 AND model = $6
                    AND binding = $7 AND grader_version = $8 AND grading IS NOT DISTINCT FROM $9
                  ORDER BY finished_at DESC LIMIT 1",
                &[
                    &row.id,
                    &row.version,
                    &case_set_digest(&cases),
                    &configuration_digest(&tools, &Configuration::default()),
                    &candidate,
                    &model,
                    &binding(&configured),
                    &GRADER_VERSION,
                    &grading,
                ],
            )
            .await?
            .map(|row| row.get(0));
        drop(client);
        match found {
            Some(id) => Ok(Some(self.eval_run_view(control, who, id).await?)),
            None => Ok(None),
        }
    }

    /// Recheck a suite's verdicts after a model change (eval-tool-sets.md,
    /// phase 3). A verdict is stale when its model is still configured under
    /// another binding and no run of the same candidate, grading and mode has
    /// been started on the new one. Unless `dry_run`, each stale verdict's
    /// candidate is run again as the caller, with the old run's repeats and
    /// budget, against today's baseline. A person asks: a control plane never
    /// spends on its own.
    pub async fn recheck_evals<R: HostRpc>(
        &self,
        control: &Control<R>,
        who: &Principal,
        team: &str,
        suite: &str,
        dry_run: bool,
    ) -> Result<Recheck> {
        person(who)?;
        let team_row = control.team_for(who, team, Action::ViewTeam).await?;
        let client = self.inner.pool.get().await?;
        let row = suite_row(&*client, team_row.id, suite, false).await?;
        let latest = client
            .query(
                "SELECT DISTINCT ON (candidate, grading, mode, model)
                        id, mode, model, candidate, grading, binding, overrides, repeats,
                        budget_tokens
                   FROM eval_runs WHERE suite_id = $1 AND state = 'passed'
                  ORDER BY candidate, grading, mode, model, finished_at DESC",
                &[&row.id],
            )
            .await?;
        let mut stale = Vec::new();
        for run in &latest {
            let name: String = run.get(2);
            let Some(model) = self.inner.models.get(&name) else {
                continue;
            };
            let now = binding(&model);
            if run.get::<_, String>(5) == now {
                continue;
            }
            let (mode, candidate, grading): (String, String, Option<String>) =
                (run.get(1), run.get(3), run.get(4));
            let started = client
                .query_opt(
                    "SELECT 1 FROM eval_runs
                      WHERE suite_id = $1 AND candidate = $2 AND grading IS NOT DISTINCT FROM $3
                        AND mode = $4 AND model = $5 AND binding = $6
                      LIMIT 1",
                    &[&row.id, &candidate, &grading, &mode, &name, &now],
                )
                .await?
                .is_some();
            if started {
                continue;
            }
            let rerun = NewRun {
                candidate: serde_json::from_value(run.get(6))
                    .map_err(|e| Error::Internal(format!("stored overrides: {e}")))?,
                model: Some(name.clone()),
                repeats: run.get(7),
                mode: stored_mode(mode)?,
                budget_tokens: run.get(8),
            };
            // Still reported stale; not queued while its model cannot be
            // evaluated (refuse_model_specific_tools), which would refuse it.
            let evaluable = refuse_model_specific_tools(&model).is_ok();
            stale.push((
                StaleVerdict {
                    run: run.get(0),
                    mode: rerun.mode,
                    model: name,
                    candidate,
                    grading,
                },
                rerun,
                evaluable,
            ));
        }
        drop(client);
        let mut recheck = Recheck {
            stale: Vec::new(),
            queued: Vec::new(),
        };
        for (verdict, rerun, evaluable) in stale {
            if !dry_run && evaluable {
                recheck.queued.push(
                    self.start_eval_run(control, who, team, suite, rerun)
                        .await?,
                );
            }
            recheck.stale.push(verdict);
        }
        Ok(recheck)
    }

    async fn eval_run_view<R: HostRpc>(
        &self,
        control: &Control<R>,
        who: &Principal,
        id: Uuid,
    ) -> Result<RunView> {
        let client = self.inner.pool.get().await?;
        let row = client
            .query_one(
                "SELECT s.name, r.state, r.mode, r.repeats, r.model, r.baseline, r.candidate,
                        r.estimate_tokens, r.budget_tokens, cardinality(r.case_ids),
                        r.verdict, r.reason, r.case_ids, r.overrides, r.grading,
                        r.baseline_tool_tokens, r.candidate_tool_tokens
                   FROM eval_runs r JOIN eval_suites s ON s.id = r.suite_id WHERE r.id = $1",
                &[&id],
            )
            .await?;
        let repeats: i32 = row.get(3);
        let case_ids: Vec<i64> = row.get(12);
        let results = client
            .query(
                "SELECT case_id, arm, pass, reason FROM eval_results WHERE run_id = $1",
                &[&id],
            )
            .await?;
        let cases = client
            .query(
                &format!("SELECT {CASE_COLUMNS} FROM eval_cases WHERE id = ANY($1) ORDER BY id"),
                &[&case_ids],
            )
            .await?
            .iter()
            .map(case_row)
            .collect::<Result<Vec<_>>>()?;
        drop(client);
        let overrides: Configuration = serde_json::from_value(row.get(13))
            .map_err(|e| Error::Internal(format!("stored overrides: {e}")))?;
        let configured = self.configured_names();
        let drops = |case: &CaseRow| {
            case.grader
                .expected_tools()
                .into_iter()
                .any(|tool| overrides.drops(tool, &configured))
        };
        let mut dropped = Dropped {
            dev: Vec::new(),
            held_out: cases
                .iter()
                .filter(|c| c.split == Split::HeldOut && drops(c))
                .count() as i64,
        };
        let mut shown = Vec::new();
        for case in cases.into_iter().filter(|c| c.split == Split::Dev) {
            if self
                .authorized(control, who, case.thread, Action::ViewThread)
                .await
                .is_err()
            {
                continue;
            }
            if drops(&case) {
                dropped.dev.push(case.name.clone());
            }
            let mut result = DevResult {
                case: case.name.clone(),
                baseline: 0,
                replica: 0,
                candidate: 0,
                reasons: Vec::new(),
            };
            for r in results.iter().filter(|r| r.get::<_, i64>(0) == case.id) {
                let arm: String = r.get(1);
                if r.get::<_, Option<bool>>(2) == Some(true) {
                    match arm.as_str() {
                        "baseline" => result.baseline += 1,
                        "replica" => result.replica += 1,
                        _ => result.candidate += 1,
                    }
                }
                if arm == "candidate"
                    && let Some(reason) = r.get::<_, Option<String>>(3)
                    && (r.get::<_, Option<bool>>(2) != Some(true)
                        || reason.starts_with("skill.loaded:"))
                    && !result.reasons.contains(&reason)
                {
                    result.reasons.push(reason);
                }
            }
            shown.push(result);
        }
        Ok(RunView {
            id,
            suite: row.get(0),
            state: row.get(1),
            mode: stored_mode(row.get(2))?,
            repeats,
            model: row.get(4),
            baseline: row.get(5),
            candidate: row.get(6),
            estimate_tokens: row.get(7),
            budget_tokens: row.get(8),
            grading: row.get(14),
            baseline_tool_tokens: row.get(15),
            candidate_tool_tokens: row.get(16),
            dropped,
            done: results.len() as i64,
            total: i64::from(row.get::<_, i32>(9)) * 3 * i64::from(repeats),
            dev: shown,
            verdict: row
                .get::<_, Option<Value>>(10)
                .map(serde_json::from_value)
                .transpose()
                .map_err(|e| Error::Internal(format!("stored verdict: {e}")))?,
            reason: row.get(11),
        })
    }

    /// Advance a queued run or this control plane's live run. Expired runs
    /// remain uncertain and are not reclaimed. It records at most
    /// [`CALLS_PER_TICK`] results and settles the run once all are in.
    /// Returns how many results it recorded; 0 when nothing was due.
    pub async fn advance_evals<R: HostRpc>(&self, control: &Control<R>) -> Result<usize> {
        let owner = self.inner.instance.clone();
        let client = self.inner.pool.get().await?;
        client.execute(
            "UPDATE eval_runs SET state = 'uncertain', reason = 'run lease expired; model outcome is uncertain and requires reconciliation', finished_at = clock_timestamp(), lease_owner = NULL, lease_expires_at = NULL WHERE state = 'running' AND (lease_expires_at IS NULL OR lease_expires_at < clock_timestamp())",
            &[],
        ).await?;
        let claimed: Option<Uuid> = client
            .query_opt(
                "UPDATE eval_runs SET state = 'running', lease_owner = $1,
                        lease_expires_at = clock_timestamp() + make_interval(secs => $2)
                  WHERE id = (SELECT id FROM eval_runs
                               WHERE state = 'queued'
                                  OR (state = 'running'
                                      AND lease_owner = $1 AND lease_expires_at >= clock_timestamp())
                               ORDER BY created_at LIMIT 1 FOR UPDATE SKIP LOCKED)
                  RETURNING id",
                &[&owner, &LEASE_SECS],
            )
            .await?
            .map(|row| row.get(0));
        drop(client);
        let Some(id) = claimed else {
            return Ok(0);
        };
        self.advance_eval_run(control, id, &owner).await
    }

    /// One eval model call, asked twice at most when the provider fails. Each
    /// attempt is on the ledger as `eval`. The reply is `None` when both
    /// failed: the result is unjudged and the run may end incomplete, never a
    /// candidate failure.
    ///
    /// Before each attempt the run's lease is extended to cover it. `None`
    /// when another control plane holds the run by then, or it was settled:
    /// no call is made, and nothing is recorded for the case.
    async fn eval_call(
        &self,
        model: &Model,
        thread: &Thread,
        run: &RunRow,
        owner: &str,
        ask: Ask<'_>,
    ) -> Result<Option<(Option<crate::models::Reply>, i64)>> {
        let mut last = None;
        let cover = model.config.timeout_secs as f64 + LEASE_SECS;
        for attempt in 0..2 {
            if !self.hold_eval_run(run.id, owner, cover).await? {
                return Ok(None);
            }
            let call = {
                let client = self.inner.pool.get().await?;
                ledger::start(
                    &*client,
                    CallFor {
                        thread: thread.id,
                        team: thread.team_id,
                        machine: thread.machine_id,
                        user: run.started_by,
                        purpose: "eval",
                        model: &run.model,
                        owner,
                    },
                )
                .await?
            };
            let key = format!("{}:{attempt}", ask.key);
            let reply = crate::models::with_evaluation_scope(
                crate::evaluation_funding::Scope {
                    thread: thread.id,
                    team: thread.team_id,
                    machine: thread.machine_id,
                    user: run.started_by,
                    purpose: crate::evaluation_funding::Purpose::Eval,
                    eval_run: Some(run.id),
                },
                model.converse(ask.messages.to_vec(), ask.tools.to_vec(), &key, &mut |_| {}),
            )
            .await;
            let client = self.inner.pool.get().await?;
            match reply {
                Ok(reply)
                    if !matches!(
                        reply.stop,
                        Some(hearth_agent_transport::OutputStop::Interrupted(_))
                    ) =>
                {
                    ledger::finish(
                        &*client,
                        call,
                        ledger::Outcome::Ok,
                        Some(&reply.usage),
                        None,
                    )
                    .await?;
                    return Ok(Some((Some(reply), call)));
                }
                Ok(reply) => {
                    ledger::finish(
                        &*client,
                        call,
                        ledger::Outcome::Error,
                        Some(&reply.usage),
                        Some("the provider interrupted the call"),
                    )
                    .await?;
                }
                Err(error) => {
                    ledger::finish(
                        &*client,
                        call,
                        ledger::Outcome::Error,
                        error.usage.as_deref(),
                        Some(&error.message),
                    )
                    .await?;
                    if error.boundary == hearth_agent_transport::BoundaryOutcome::Ambiguous {
                        client.execute(
                            "UPDATE eval_runs SET state = 'uncertain', reason = 'model outcome is uncertain and requires reconciliation', finished_at = clock_timestamp(), lease_owner = NULL, lease_expires_at = NULL WHERE id = $1 AND state = 'running' AND lease_owner = $2",
                            &[&run.id, &owner],
                        ).await?;
                        return Ok(None);
                    }
                    if self.inner.models.evaluation_grants_required() && !error.retryable {
                        return Ok(Some((None, call)));
                    }
                }
            }
            last = Some(call);
        }
        Ok(Some((None, last.expect("two attempts"))))
    }

    /// Extend the run's lease by `secs` from now. `false` when this control
    /// plane no longer holds it: another took it over, or it was settled.
    async fn hold_eval_run(&self, run: Uuid, owner: &str, secs: f64) -> Result<bool> {
        let client = self.inner.pool.get().await?;
        let held = client
            .execute(
                "UPDATE eval_runs SET lease_expires_at = clock_timestamp() + make_interval(secs => $3)
                  WHERE id = $1 AND lease_owner = $2 AND state = 'running' AND lease_expires_at >= clock_timestamp()",
                &[&run, &owner, &secs],
            )
            .await?;
        Ok(held == 1)
    }

    /// The body an arm's `skill` load gets: the candidate's own skill in the
    /// candidate arm, otherwise the version the thread's index named.
    async fn arm_skill_body(
        &self,
        thread: &Thread,
        arm: Arm,
        config: &Configuration,
        name: &str,
    ) -> Result<Option<String>> {
        if arm == Arm::Candidate
            && let Some(skill) = &config.skill
            && skill.name == name
        {
            return Ok(Some(skill.body.clone()));
        }
        let client = self.inner.pool.get().await?;
        crate::skills::thread_body(&*client, thread.id, name).await
    }

    async fn advance_eval_run<R: HostRpc>(
        &self,
        control: &Control<R>,
        id: Uuid,
        owner: &str,
    ) -> Result<usize> {
        let client = self.inner.pool.get().await?;
        let row = client
            .query_one(
                "SELECT case_ids, overrides, model, binding, repeats, mode, started_by,
                        baseline_tool_tokens, candidate_tool_tokens
                   FROM eval_runs WHERE id = $1",
                &[&id],
            )
            .await?;
        let run = RunRow {
            id,
            case_ids: row.get(0),
            overrides: serde_json::from_value(row.get(1))
                .map_err(|e| Error::Internal(format!("stored overrides: {e}")))?,
            model: row.get(2),
            binding: row.get(3),
            repeats: row.get(4),
            mode: stored_mode(row.get(5))?,
            started_by: row.get(6),
            tools: eval::ToolTokens {
                baseline: row.get::<_, i64>(7) as u64,
                candidate: row.get::<_, i64>(8) as u64,
            },
        };
        let configured = self.configured_names();
        let cases = client
            .query(
                &format!("SELECT {CASE_COLUMNS} FROM eval_cases WHERE id = ANY($1) ORDER BY id"),
                &[&run.case_ids],
            )
            .await?
            .iter()
            .map(case_row)
            .collect::<Result<Vec<_>>>()?;
        let recorded: Vec<(i64, String, i32, Option<bool>)> = client
            .query(
                "SELECT case_id, arm, repeat, pass FROM eval_results WHERE run_id = $1",
                &[&id],
            )
            .await?
            .iter()
            .map(|row| (row.get(0), row.get(1), row.get(2), row.get(3)))
            .collect();
        drop(client);
        let model = match self.inner.models.get(&run.model) {
            Some(model) if binding(&model) == run.binding => model,
            _ => {
                return self
                    .settle_eval_run(
                        &run,
                        &cases,
                        Some("the model binding changed since the run started"),
                    )
                    .await
                    .map(|()| 0);
            }
        };
        let total = cases.len() * 3 * run.repeats as usize;
        let mut unjudged = recorded.iter().filter(|r| r.3.is_none()).count();
        let mut pending = Vec::new();
        for (place, case) in cases.iter().enumerate() {
            for repeat in 0..run.repeats as usize {
                for arm in eval::arm_order(place, repeat) {
                    let done = recorded
                        .iter()
                        .any(|r| r.0 == case.id && r.1 == arm.as_str() && r.2 == repeat as i32);
                    if !done {
                        pending.push((case, repeat, arm));
                    }
                }
            }
        }
        let who = Principal::User {
            id: run.started_by,
            instance_admin: false,
        };
        let mut rebuilt: HashMap<i64, (Thread, Rebuilt)> = HashMap::new();
        let mut made = 0;
        for (case, repeat, arm) in pending.iter().take(CALLS_PER_TICK) {
            if unjudged as f64 > UNJUDGED_SHARE * total as f64 {
                break;
            }
            if let Entry::Vacant(slot) = rebuilt.entry(case.id) {
                let request = match self
                    .eval_case(control, &who, case.thread, case.turn, case.step as usize)
                    .await
                {
                    Ok(request) => request,
                    Err(e) => {
                        let why = format!("case {} cannot be rebuilt: {}", case.name, e.message());
                        self.settle_eval_run(&run, &cases, Some(&why)).await?;
                        return Ok(made);
                    }
                };
                slot.insert((self.thread(case.thread).await?, request));
            }
            let (thread, request) = &rebuilt[&case.id];
            let (messages, tools) = arm_request(thread, request, *arm, &run.overrides, &configured);
            let key = format!("eval-{}:{}:{}:{repeat}", run.id, case.id, arm.as_str());
            let first = Ask {
                messages: &messages,
                tools: &tools,
                key: key.clone(),
            };
            let Some((reply, call)) = self.eval_call(&model, thread, &run, owner, first).await?
            else {
                return Ok(made);
            };
            let (pass, reason, call) = match reply {
                None => (None, Some("provider.error".to_owned()), call),
                Some(reply) => {
                    let index = crate::skills::index_names(
                        arm_block(thread, *arm, &run.overrides).as_deref(),
                    );
                    match loaded_skill(&tools, &index, &reply) {
                        None => {
                            let reason = case.grader.grade(&run.graded(*arm, &reply));
                            (Some(reason.is_none()), reason, call)
                        }
                        // Load, then grade: the arm gets the skill's body from
                        // the shipped tool's own function, once, and its next
                        // reply is graded.
                        Some((load, name)) => {
                            let body = self
                                .arm_skill_body(thread, *arm, &run.overrides, &name)
                                .await?;
                            let outcome = crate::skills::tool_output(&name, body.as_deref());
                            let follow = after_load(&messages, &reply, &load, &outcome);
                            let second = Ask {
                                messages: &follow,
                                tools: &tools,
                                key: format!("{key}:load"),
                            };
                            let Some((reply, call)) =
                                self.eval_call(&model, thread, &run, owner, second).await?
                            else {
                                return Ok(made);
                            };
                            match reply {
                                None => (None, Some("provider.error".to_owned()), call),
                                Some(reply) => {
                                    let loaded = format!("skill.loaded:{name}");
                                    let reason = case.grader.grade(&run.graded(*arm, &reply));
                                    let pass = reason.is_none();
                                    let reason = match reason {
                                        Some(why) => format!("{loaded}; {why}"),
                                        None => loaded,
                                    };
                                    (Some(pass), Some(reason), call)
                                }
                            }
                        }
                    }
                }
            };
            if pass.is_none() {
                unjudged += 1;
            }
            // A reason can carry a name the model chose, of any length.
            let reason = reason.map(|r| stored_reason(&r));
            let client = self.inner.pool.get().await?;
            let inserted = client
                .execute(
                    "WITH held AS (SELECT id FROM eval_runs WHERE id = $1 AND state = 'running' AND lease_owner = $8 AND lease_expires_at >= clock_timestamp() FOR UPDATE)
                     INSERT INTO eval_results (run_id, case_id, arm, repeat, pass, reason, model_call)
                     SELECT $1, $2, $3, $4, $5, $6, $7 FROM held ON CONFLICT DO NOTHING",
                    &[&run.id, &case.id, &arm.as_str(), &(*repeat as i32), &pass, &reason, &call, &owner],
                )
                .await?;
            if inserted == 0 {
                return Ok(made);
            }
            made += 1;
            drop(client);
            if !self.hold_eval_run(run.id, owner, LEASE_SECS).await? {
                // Another control plane took the run over, or it was settled.
                return Ok(made);
            }
        }
        if made == pending.len() || unjudged as f64 > UNJUDGED_SHARE * total as f64 {
            let stopped = (made < pending.len())
                .then(|| format!("the provider failed {unjudged} of {total} calls"));
            self.settle_eval_run(&run, &cases, stopped.as_deref())
                .await?;
        }
        Ok(made)
    }

    /// Settle a run: its verdict from the results it has, or, given a reason,
    /// stopped before it finished (and judged incomplete).
    async fn settle_eval_run(
        &self,
        run: &RunRow,
        cases: &[CaseRow],
        stopped: Option<&str>,
    ) -> Result<()> {
        let client = self.inner.pool.get().await?;
        let results: Vec<(i64, String, Option<bool>)> = client
            .query(
                "SELECT case_id, arm, pass FROM eval_results WHERE run_id = $1",
                &[&run.id],
            )
            .await?
            .iter()
            .map(|row| (row.get(0), row.get(1), row.get(2)))
            .collect();
        let tallies: Vec<Tally> = cases
            .iter()
            .map(|case| {
                let of = |arm: Arm| {
                    results
                        .iter()
                        .filter(|r| r.0 == case.id && r.1 == arm.as_str() && r.2 == Some(true))
                        .count() as u32
                };
                let judged = results
                    .iter()
                    .filter(|r| r.0 == case.id && r.2.is_some())
                    .count() as u32;
                Tally {
                    split: case.split,
                    must_pass: case.must_pass,
                    repeats: run.repeats as u32,
                    baseline: of(Arm::Baseline),
                    replica: of(Arm::Replica),
                    candidate: of(Arm::Candidate),
                    unjudged: 3 * run.repeats as u32 - judged,
                }
            })
            .collect();
        let mut verdict = eval::gate_sized(run.mode, &tallies, run.tools);
        // What the provider counted, beside the verdict and never in it. An
        // arm that loaded a skill names its last call only.
        let measured = client
            .query(
                "SELECT r.arm, avg(m.input_tokens)::float8, count(m.input_tokens), count(*)
                   FROM eval_results r
                   JOIN eval_cases c ON c.id = r.case_id
                   LEFT JOIN model_calls m ON m.id = r.model_call
                  WHERE r.run_id = $1 AND c.split = 'held_out'
                  GROUP BY r.arm",
                &[&run.id],
            )
            .await?;
        if !measured.is_empty() {
            let mut input = eval::MeasuredInput::default();
            for row in &measured {
                let mean = row.get::<_, Option<f64>>(1).map(|m| m.round() as u64);
                match row.get::<_, &str>(0) {
                    "baseline" => input.baseline = mean,
                    "replica" => input.replica = mean,
                    _ => input.candidate = mean,
                }
                input.reported += row.get::<_, i64>(2) as u32;
                input.calls += row.get::<_, i64>(3) as u32;
            }
            verdict.measured_input = Some(input);
        }
        let state = match (stopped, verdict.pass) {
            (Some(_), _) => "stopped",
            (None, true) => "passed",
            (None, false) => "failed",
        };
        let reason = stopped
            .map(str::to_owned)
            .or_else(|| verdict.reason.clone());
        let verdict = serde_json::to_value(&verdict).map_err(|e| Error::Internal(e.to_string()))?;
        client
            .execute(
                "UPDATE eval_runs SET state = $2, verdict = $3, reason = $4,
                        finished_at = clock_timestamp(), lease_owner = NULL, lease_expires_at = NULL
                  WHERE id = $1 AND state IN ('queued', 'running')",
                &[&run.id, &state, &verdict, &reason],
            )
            .await?;
        Ok(())
    }
}

impl Threads {
    /// The eval gate on a team note (docs/plans/notes.md, phase 3). A team
    /// keeping no eval suite with cases adds the note unevaluated. Otherwise
    /// it needs a passing `hold` run, of one of the team's suites, whose
    /// candidate adds this text to every case's notes and whose verdict
    /// still holds: the suite's version and cases, the baseline, the model's
    /// binding and the graders unchanged since.
    /// The eval gate on a skill version (docs/plans/skills.md, the gate): a
    /// passing `improve` run of one of the team's suites whose candidate adds
    /// this draft. Unlike a note, a skill is never unevaluated: a team that
    /// keeps no suite with cases cannot publish one.
    pub async fn skill_check<R: HostRpc>(
        &self,
        control: &Control<R>,
        who: &Principal,
        team: &str,
        id: Uuid,
    ) -> Result<crate::skills::SkillCheck> {
        // Only those who may publish ask: a member is refused before the gate.
        let team_row = control.team_for(who, team, Action::ManageSkills).await?;
        let client = self.inner.pool.get().await?;
        let (draft, state) = crate::skills::version(&*client, team_row.id, id).await?;
        if state != "draft" {
            return Err(Error::Conflict(format!(
                "only a draft is published; this version is {state}"
            )));
        }
        let tools = tools::definitions(&self.specs());
        let config = Configuration {
            skill: Some(draft),
            ..Configuration::default()
        };
        let candidate = configuration_digest(&tools, &config);
        let baseline = configuration_digest(&tools, &Configuration::default());
        let suites: Vec<(Uuid, i32)> = client
            .query(
                "SELECT s.id, s.version FROM eval_suites s
                  WHERE s.team_id = $1
                    AND EXISTS (SELECT 1 FROM eval_cases c
                                 WHERE c.suite_id = s.id AND c.removed_at IS NULL)
                  ORDER BY s.name",
                &[&team_row.id],
            )
            .await?
            .iter()
            .map(|row| (row.get(0), row.get(1)))
            .collect();
        if suites.is_empty() {
            return Err(Error::Conflict(format!(
                "team {team} keeps no eval suite with cases, and a skill is published only on a \
                 passing `improve` run: add cases for the skill's task first"
            )));
        }
        for (suite, version) in &suites {
            let cases = client
                .query(
                    &format!(
                        "SELECT {CASE_COLUMNS} FROM eval_cases
                          WHERE suite_id = $1 AND removed_at IS NULL ORDER BY id"
                    ),
                    &[suite],
                )
                .await?
                .iter()
                .map(case_row)
                .collect::<Result<Vec<_>>>()?;
            let runs = client
                .query(
                    "SELECT id, model, binding FROM eval_runs
                      WHERE suite_id = $1 AND state = 'passed' AND mode = 'improve'
                        AND suite_version = $2 AND case_set = $3 AND baseline = $4
                        AND candidate = $5 AND grader_version = $6
                      ORDER BY finished_at DESC",
                    &[
                        suite,
                        version,
                        &case_set_digest(&cases),
                        &baseline,
                        &candidate,
                        &GRADER_VERSION,
                    ],
                )
                .await?;
            for run in &runs {
                let model: String = run.get(1);
                let bound: String = run.get(2);
                if self
                    .inner
                    .models
                    .get(&model)
                    .is_some_and(|m| binding(&m) == bound)
                {
                    return Ok(crate::skills::SkillCheck {
                        id,
                        run: run.get(0),
                        candidate,
                    });
                }
            }
        }
        Err(Error::Conflict(format!(
            "a skill is published only on a passing `improve` run: \
             `hearth eval run {team} <suite> --mode improve --budget <tokens> --candidate <file>`, \
             the file holding {{\"skill\": {{\"name\", \"description\", \"body\"}}}} as this version has them \
             (candidate {candidate})"
        )))
    }

    pub async fn team_note_check<R: HostRpc>(
        &self,
        control: &Control<R>,
        who: &Principal,
        team: &str,
        text: &str,
    ) -> Result<TeamNoteCheck> {
        let team_row = control.team_for(who, team, Action::ViewTeam).await?;
        let text = crate::notes::check_entry(text)?;
        let tools = tools::definitions(&self.specs());
        let config = Configuration {
            team_note: Some(text.clone()),
            ..Configuration::default()
        };
        let candidate = configuration_digest(&tools, &config);
        let baseline = configuration_digest(&tools, &Configuration::default());
        let client = self.inner.pool.get().await?;
        let suites: Vec<(Uuid, i32)> = client
            .query(
                "SELECT s.id, s.version FROM eval_suites s
                  WHERE s.team_id = $1
                    AND EXISTS (SELECT 1 FROM eval_cases c
                                 WHERE c.suite_id = s.id AND c.removed_at IS NULL)
                  ORDER BY s.name",
                &[&team_row.id],
            )
            .await?
            .iter()
            .map(|row| (row.get(0), row.get(1)))
            .collect();
        if suites.is_empty() {
            return Ok(TeamNoteCheck { text, run: None });
        }
        for (suite, version) in &suites {
            let cases = client
                .query(
                    &format!(
                        "SELECT {CASE_COLUMNS} FROM eval_cases
                          WHERE suite_id = $1 AND removed_at IS NULL ORDER BY id"
                    ),
                    &[suite],
                )
                .await?
                .iter()
                .map(case_row)
                .collect::<Result<Vec<_>>>()?;
            let runs = client
                .query(
                    "SELECT id, model, binding FROM eval_runs
                      WHERE suite_id = $1 AND state = 'passed' AND mode = 'hold'
                        AND suite_version = $2 AND case_set = $3 AND baseline = $4
                        AND candidate = $5 AND grader_version = $6
                      ORDER BY finished_at DESC",
                    &[
                        suite,
                        version,
                        &case_set_digest(&cases),
                        &baseline,
                        &candidate,
                        &GRADER_VERSION,
                    ],
                )
                .await?;
            for run in &runs {
                let model: String = run.get(1);
                let bound: String = run.get(2);
                if self
                    .inner
                    .models
                    .get(&model)
                    .is_some_and(|m| binding(&m) == bound)
                {
                    return Ok(TeamNoteCheck {
                        text,
                        run: Some(run.get(0)),
                    });
                }
            }
        }
        Err(Error::Conflict(format!(
            "team {team} keeps eval suites, so a team note needs a passing `hold` run first: \
             `hearth eval run {team} <suite> --mode hold --budget <tokens> --candidate <file>`, \
             the file holding {{\"team_note\": <this note>}} (candidate {candidate})"
        )))
    }

    /// The gate on accepting a proposed team note: none for a removal; for
    /// an addition or a replacement, [`Self::team_note_check`] of the text
    /// that would be added (the person's edit, or the proposal's own).
    pub async fn team_proposal_check<R: HostRpc>(
        &self,
        control: &Control<R>,
        who: &Principal,
        team: &str,
        id: i64,
        edited: Option<&str>,
    ) -> Result<Option<TeamNoteCheck>> {
        let team_row = control.team_for(who, team, Action::ViewTeam).await?;
        let client = self.inner.pool.get().await?;
        let row = client
            .query_opt(
                "SELECT op, text FROM note_proposals
                  WHERE id = $1 AND kind = 'team' AND team_id = $2",
                &[&id, &team_row.id],
            )
            .await?
            .ok_or_else(|| Error::NotFound(format!("no team note proposal {id}")))?;
        drop(client);
        let op: String = row.get(0);
        if op == "remove" {
            return Ok(None);
        }
        let text = match edited {
            Some(edited) => edited.to_owned(),
            None => row.get::<_, Option<String>>(1).unwrap_or_default(),
        };
        self.team_note_check(control, who, team, &text)
            .await
            .map(Some)
    }
}

#[cfg(test)]
mod edit_format_tests {
    use super::*;
    use crate::improvement::EditFormat;
    use crate::models::ModelConfig;

    fn model(edit_format: Option<&str>) -> Arc<Model> {
        let extra = edit_format
            .map(|f| format!("edit_format = '{f}'\n"))
            .unwrap_or_default();
        let config: ModelConfig = toml::from_str(&format!(
            "name = 'chat'\nkind = 'openai-compatible'\nbase_url = 'http://127.0.0.1:9/v1'\nmodel = 'm'\n{extra}"
        ))
        .unwrap();
        Models::from_config(&[config], None, None)
            .unwrap()
            .get("chat")
            .unwrap()
    }

    #[test]
    fn a_binding_without_an_edit_format_is_the_one_recorded_before() {
        let recorded = format!(
            "sha256:{}",
            hex(&Sha256::digest(b"OpenaiCompatible|http://127.0.0.1:9/v1|m"))
        );
        assert_eq!(binding(&model(None)), recorded);
    }

    #[test]
    fn an_edit_format_changes_the_binding_and_refuses_evaluation() {
        let plain = model(None);
        let narrowed = model(Some("string_replace"));
        assert_eq!(narrowed.config.edit_format, Some(EditFormat::StringReplace));
        assert_ne!(
            binding(&plain),
            binding(&narrowed),
            "earlier verdicts go stale"
        );
        assert!(refuse_model_specific_tools(&plain).is_ok());
        assert!(matches!(
            refuse_model_specific_tools(&narrowed),
            Err(Error::Invalid(why)) if why.contains("edit_format")
        ));
    }
}
