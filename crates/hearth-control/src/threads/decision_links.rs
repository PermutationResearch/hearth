//! Where a CLI token is sent when it asks to approve: one decision, one use, a
//! short life (docs/decisions/decisions-need-a-browser.md). Opening a link
//! changes nothing, and the link carries no authority: the browser session
//! using it has to be allowed to make this decision itself.
use super::*;
use crate::secret::{random_token, sha256_hex};

/// How long a person has to open the link.
const LINK_MINUTES: i32 = 15;

const GONE: &str = "this link was already used or has expired; decide in the thread";

/// What a link decides.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DecisionKind {
    ToolCall,
    ProviderPermission,
}

impl DecisionKind {
    fn as_str(self) -> &'static str {
        match self {
            DecisionKind::ToolCall => "tool_call",
            DecisionKind::ProviderPermission => "provider_permission",
        }
    }
}

impl Threads {
    /// A link for a decision that is waiting now, for someone allowed to see it.
    /// A newer link replaces an unused older one for the same decision.
    pub async fn mint_decision_link<R: HostRpc>(
        &self,
        control: &Control<R>,
        who: &Principal,
        thread: Uuid,
        kind: DecisionKind,
        target: &str,
    ) -> Result<String> {
        self.authorized(control, who, thread, Action::ApproveTool)
            .await?;
        let user = who
            .user_id()
            .ok_or_else(|| Error::Denied("only people decide".into()))?;
        let client = self.inner.pool.get().await?;
        describe_decision(&*client, thread, kind, target).await?;
        client
            .execute(
                "DELETE FROM decision_links
                  WHERE expires_at < clock_timestamp()
                     OR (thread_id = $1 AND kind = $2 AND target = $3 AND used_at IS NULL)",
                &[&thread, &kind.as_str(), &target],
            )
            .await?;
        let token = random_token(32)?;
        client
            .execute(
                "INSERT INTO decision_links
                    (id, token_sha256, thread_id, kind, target, requested_by, expires_at)
                 VALUES ($1, $2, $3, $4, $5, $6,
                         clock_timestamp() + make_interval(mins => $7))",
                &[
                    &Uuid::new_v4(),
                    &sha256_hex(&token),
                    &thread,
                    &kind.as_str(),
                    &target,
                    &user,
                    &LINK_MINUTES,
                ],
            )
            .await?;
        Ok(token)
    }

    /// What the link would decide. Reading it uses nothing up.
    pub async fn decision_link<R: HostRpc>(
        &self,
        control: &Control<R>,
        who: &Principal,
        token: &str,
    ) -> Result<Value> {
        who.require_browser("Opening a decision link")?;
        let link = self.live_link(token).await?;
        self.authorized(control, who, link.thread, Action::ApproveTool)
            .await?;
        let client = self.inner.pool.get().await?;
        let about = describe_decision(&*client, link.thread, link.kind, &link.target).await?;
        let row = client
            .query_one(
                "SELECT t.title, m.name, team.slug, u.email,
                        extract(epoch FROM l.expires_at)::bigint
                   FROM decision_links l
                   JOIN threads t ON t.id = l.thread_id
                   JOIN machines m ON m.id = t.machine_id
                   JOIN teams team ON team.id = t.team_id
                   JOIN users u ON u.id = l.requested_by
                  WHERE l.id = $1",
                &[&link.id],
            )
            .await?;
        Ok(json!({
            "kind": link.kind.as_str(),
            "thread": link.thread,
            "thread_title": row.get::<_, Option<String>>(0),
            "machine": row.get::<_, String>(1),
            "team": row.get::<_, String>(2),
            "requested_by": row.get::<_, Option<String>>(3),
            "expires_at_unix": row.get::<_, i64>(4),
            "tool": about.tool,
            "arguments": about.arguments,
            "arguments_sha256": sha256_hex(&about.arguments.to_string()),
        }))
    }

    /// Approve what the link names. Only by POST, once, as the person whose
    /// browser session this is. A link burned by a failed decision is not
    /// retried: the same decision can still be made in the thread.
    pub async fn approve_decision_link<R: HostRpc>(
        &self,
        control: &Control<R>,
        who: &Principal,
        token: &str,
    ) -> Result<Uuid> {
        who.require_browser("Using a decision link")?;
        let link = self.live_link(token).await?;
        // Before it is used up, so someone not allowed cannot burn it.
        let thread = self
            .authorized(control, who, link.thread, Action::ApproveTool)
            .await?;
        let client = self.inner.pool.get().await?;
        let claimed = client
            .execute(
                "UPDATE decision_links SET used_at = clock_timestamp(), used_by = $2
                  WHERE id = $1 AND used_at IS NULL AND expires_at > clock_timestamp()",
                &[&link.id, &who.user_id()],
            )
            .await?;
        drop(client);
        if claimed != 1 {
            return Err(Error::Conflict(GONE.into()));
        }
        match link.kind {
            DecisionKind::ToolCall => {
                self.decide(control, who, link.thread, &link.target, true)
                    .await?;
            }
            DecisionKind::ProviderPermission => {
                let permission = Uuid::parse_str(&link.target)
                    .map_err(|_| Error::Internal("a decision link has a bad target".into()))?;
                self.provider_sessions()?
                    .decide_permission(control, who, link.thread, permission, true)
                    .await?;
            }
        }
        control
            .audit(
                who,
                Action::ApproveTool,
                crate::audit::Outcome::Ok,
                crate::service::Target {
                    team: Some(thread.team_id),
                    machine: Some(thread.machine_id),
                    host: None,
                },
                json!({
                    "thread": link.thread,
                    "decision_link": link.id,
                    "requested_by": link.requested_by,
                    "target": link.target,
                }),
            )
            .await?;
        Ok(link.thread)
    }

    async fn live_link(&self, token: &str) -> Result<LiveLink> {
        let client = self.inner.pool.get().await?;
        let row = client
            .query_opt(
                "SELECT id, thread_id, kind, target, requested_by FROM decision_links
                  WHERE token_sha256 = $1 AND used_at IS NULL
                    AND expires_at > clock_timestamp()",
                &[&sha256_hex(token)],
            )
            .await?
            .ok_or_else(|| Error::NotFound(GONE.into()))?;
        let kind: String = row.get(2);
        Ok(LiveLink {
            id: row.get(0),
            thread: row.get(1),
            kind: if kind == "tool_call" {
                DecisionKind::ToolCall
            } else {
                DecisionKind::ProviderPermission
            },
            target: row.get(3),
            requested_by: row.get(4),
        })
    }
}

struct LiveLink {
    id: Uuid,
    thread: Uuid,
    kind: DecisionKind,
    target: String,
    requested_by: Uuid,
}

struct Decision {
    tool: String,
    arguments: Value,
}

/// The waiting decision, or the reason there is none to link to.
async fn describe_decision(
    client: &impl crate::db::GenericClient,
    thread: Uuid,
    kind: DecisionKind,
    target: &str,
) -> Result<Decision> {
    match kind {
        DecisionKind::ToolCall => {
            let row = client
                .query_opt(
                    "SELECT tool, arguments, state FROM thread_tool_calls
                      WHERE thread_id = $1 AND call_id = $2",
                    &[&thread, &target],
                )
                .await?
                .ok_or_else(|| Error::NotFound(format!("no tool call {target} in this thread")))?;
            let (tool, state): (String, String) = (row.get(0), row.get(2));
            if state != "pending_approval" {
                return Err(Error::Conflict(format!(
                    "tool call {target} is not waiting for a decision (it is {state})"
                )));
            }
            if tool == "ask" {
                return Err(Error::Conflict(format!(
                    "tool call {target} is a question; answer it or decline it"
                )));
            }
            Ok(Decision {
                tool,
                arguments: row.get(1),
            })
        }
        DecisionKind::ProviderPermission => {
            let id = Uuid::parse_str(target)
                .map_err(|_| Error::Invalid("not a provider permission".into()))?;
            let row = client
                .query_opt(
                    "SELECT p.call_id, p.request_payload
                       FROM provider_native_permissions p
                       JOIN provider_runtime_sessions s ON s.id = p.session_id
                      WHERE p.id = $1 AND s.thread_id = $2",
                    &[&id, &thread],
                )
                .await?
                .ok_or_else(|| Error::NotFound("no such permission in this thread".into()))?;
            Ok(Decision {
                tool: format!("provider permission for {}", row.get::<_, String>(0)),
                arguments: row.get(1),
            })
        }
    }
}
