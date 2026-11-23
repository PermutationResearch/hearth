//! Commands a person runs on the thread's machine from the thread
//! (docs/plans/person-commands.md).
//!
//! A command is a run input of its own (`user.command`): it holds the
//! thread's lease while it runs, as a turn does, so it is cancelled, fenced
//! and recovered the same way. It runs as the person, through `reach_as`,
//! and its run ends with `command.result`. It never touches the agent's
//! tool-call records. The next turn's ask carries what the person ran
//! ([`ask`]), marked as their action, never as one the agent made.

use super::*;

/// Characters of one command's result the agent reads (PC-D7).
const ASK_CHARS: usize = 10_000;

/// A command run's events: how its run began and ended.
pub(super) const KINDS: [&str; 5] = [
    "user.command",
    "command.result",
    "turn.failed",
    "turn.cancelled",
    "turn.stopped",
];

/// One command the person ran, as the agent reads it.
#[derive(Debug, PartialEq)]
pub(super) struct Ran {
    command: String,
    result: String,
}

/// The commands that ran among `events`, in order, each with its result.
/// A run that ended other than with `command.result` (it failed before
/// recording one) is reported as such.
pub(super) fn ran(events: &[StoredEvent]) -> Vec<Ran> {
    let mut ran = Vec::new();
    let mut open: Option<String> = None;
    for event in events {
        let p = &event.payload;
        match event.kind.as_str() {
            "user.command" => {
                if let Some(command) = open.take() {
                    ran.push(Ran {
                        command,
                        result: "Hearth recorded no result for it.".into(),
                    });
                }
                open = Some(p["command"].as_str().unwrap_or_default().to_owned());
            }
            "command.result" => {
                if let Some(command) = open.take() {
                    let output = p["output"].as_str().unwrap_or_default();
                    let result = match p["state"].as_str() {
                        Some("uncertain") => format!(
                            "Its outcome is unknown: Hearth was interrupted while it ran, and did not run it again.\n{output}"
                        ),
                        Some("not_run") => format!("It did not run: {output}"),
                        _ => output.to_owned(),
                    };
                    ran.push(Ran { command, result });
                }
            }
            "turn.failed" | "turn.cancelled" | "turn.stopped" => {
                if let Some(command) = open.take() {
                    let why = p["error"]
                        .as_str()
                        .or_else(|| p["reason"].as_str())
                        .unwrap_or("it was cancelled");
                    ran.push(Ran {
                        command,
                        result: format!("Hearth did not finish running it: {why}"),
                    });
                }
            }
            _ => {}
        }
    }
    ran
}

/// The ask a turn starts with: the person's `text`, after what they ran
/// since the turn before (PC-D3). The runtime, the memory rebuild and the
/// eval rebuild all make it here, so each sees the same words.
pub(super) fn ask(text: &str, ran: &[Ran]) -> String {
    if ran.is_empty() {
        return text.to_owned();
    }
    let mut ask = String::from(
        "[Since your last turn, the person ran these commands on the machine themselves, as their own account. They are the person's actions and results, not calls you made or were allowed to make.]\n",
    );
    for one in ran {
        ask.push_str(&format!(
            "\n$ {}\n{}\n",
            one.command,
            hearth_optchat::cap_text(one.result.trim_end(), ASK_CHARS)
        ));
    }
    ask.push_str("\n[Their message]\n");
    ask.push_str(text);
    ask
}

/// Which runner may send a command: a digest of the lease owner its request
/// claimed, so the journal names the generation without holding its id.
fn runner(owner: &str) -> String {
    hex(&Sha256::digest(owner.as_bytes()))
}

/// A command a person asks to run: one line or a script, at most 16 KiB.
fn check_command(command: &str) -> Result<()> {
    if command.trim().is_empty() {
        return Err(Error::Invalid("a command needs text".into()));
    }
    if command.len() > 16 * 1024 {
        return Err(Error::Invalid("a command has at most 16,384 bytes".into()));
    }
    if command.contains('\0') {
        return Err(Error::Invalid("a command cannot contain NUL".into()));
    }
    Ok(())
}

impl Threads {
    /// The ask of the model input at `seq`, whose text is `text`: with the
    /// commands the person ran between the input before it and it.
    pub(super) async fn ask_at(
        &self,
        client: &impl GenericClient,
        id: Uuid,
        seq: i64,
        text: &str,
    ) -> Result<String> {
        let rows = client
            .query(
                &format!(
                    "SELECT {EVENT_COLUMNS} FROM thread_events
                      WHERE thread_id = $1 AND seq < $2 AND kind = ANY($4)
                        AND seq > coalesce((SELECT max(seq) FROM thread_events
                                             WHERE thread_id = $1 AND seq < $2
                                               AND kind = ANY($3) AND kind <> 'user.command'), 0)
                      ORDER BY seq"
                ),
                &[&id, &seq, &RUN_INPUTS.as_slice(), &KINDS.as_slice()],
            )
            .await?;
        let events: Vec<StoredEvent> = rows.iter().map(event_from_row).collect();
        Ok(ask(text, &ran(&events)))
    }

    /// Run `command` on the thread's machine as `who`, its starter, with
    /// their access (PC-D1, PC-D4). Returns the `user.command` event's
    /// `seq`; the command runs after this returns.
    pub async fn run_command<R: HostRpc>(
        &self,
        control: &Control<R>,
        who: &Principal,
        id: Uuid,
        command: &str,
        timeout_secs: Option<u64>,
    ) -> Result<i64> {
        // MessageThread admits only the starter: the account it runs as.
        let thread = self
            .authorized(control, who, id, Action::MessageThread)
            .await?;
        control
            .require_on(who, Action::Ssh, thread.team_id, thread.machine_id)
            .await?;
        check_command(command)?;
        thread.require_workspace()?;
        if let Some(reason) = thread.execution_block_reason() {
            return Err(Error::Conflict(reason.into()));
        }
        if self.fleet_command(id).await?.is_some() {
            return Err(Error::Conflict(
                "a fleet worker runs elsewhere; run commands from its coordinator's machine".into(),
            ));
        }
        let timeout = tools::bash_timeout(&json!({"timeout_secs": timeout_secs}));
        let mut client = self.inner.pool.get().await?;
        let tx = client.transaction().await?;
        lock(&tx, id).await?;
        let state: String = tx
            .query_one("SELECT state FROM threads WHERE id = $1", &[&id])
            .await?
            .get(0);
        if state != "idle" {
            return Err(Error::Conflict(format!(
                "a command runs only while the thread is idle; it is {state}"
            )));
        }
        let owner = self.claim(&tx, id).await?;
        let event = insert_event(
            &tx,
            id,
            who,
            "user.command",
            json!({"command": command, "timeout_secs": timeout, "runner": runner(&owner)}),
        )
        .await?;
        let seq = event.seq;
        // With the request, so a command never runs unaudited (last before
        // commit: the row takes the audit chain's lock).
        control
            .audit_in(
                &tx,
                who,
                Action::Ssh,
                crate::audit::Outcome::Ok,
                crate::service::Target {
                    team: Some(thread.team_id),
                    machine: Some(thread.machine_id),
                    host: None,
                },
                json!({"thread": id, "command": seq}),
            )
            .await?;
        tx.commit().await?;
        self.publish(id, Live::Event(event));
        self.spawn_run(id, owner).await?;
        Ok(seq)
    }

    /// The run of the person's command at `run.message_seq`: start it once,
    /// or, taken over after a restart, record what is known and never start
    /// it again (PC-D6).
    pub(super) async fn drive_command(
        &self,
        thread: &Thread,
        run: &OpenRun,
        cancelled: &mut watch::Receiver<Option<Principal>>,
    ) -> Result<Ending> {
        let id = thread.id;
        let (payload, person): (Value, Option<Uuid>) = {
            let client = self.inner.pool.get().await?;
            let row = client
                .query_one(
                    "SELECT payload, actor_kind, actor_user FROM thread_events WHERE thread_id = $1 AND seq = $2",
                    &[&id, &run.message_seq],
                )
                .await?;
            // Only a person's own request runs as them. An agent's event
            // names the person it runs under too (`actor_kind = 'agent'`),
            // and that person never asked for this.
            let person = match row.get::<_, &str>(1) {
                "user" => row.get(2),
                _ => None,
            };
            (row.get(0), person)
        };
        let since = self.events(id, run.message_seq).await?;
        if since.iter().any(|e| e.kind == "command.started") {
            return self
                .end_command(id, "uncertain", UNCERTAIN_COMMAND, None)
                .await;
        }
        let Some(person) = person else {
            return self.end_command(id, "not_run", NO_PERSON, None).await;
        };
        // Only the runner the request started may send it. Any other took
        // the run over before `command.started`: it never reached the machine.
        if payload["runner"].as_str() != Some(runner(&self.run_owner()).as_str()) {
            return self.end_command(id, "not_run", NOT_STARTED, None).await;
        }
        let who = Principal::User {
            id: person,
            instance_admin: false,
            via: crate::principal::Via::Internal,
        };
        let command = payload["command"].as_str().unwrap_or_default().to_owned();
        let timeout = payload["timeout_secs"].as_u64().unwrap_or(120);
        let call = format!("person-command-{}", run.message_seq);
        let mut session = match self.reach_as(thread, &who, &call, cancelled).await? {
            Reach::Ready(session) => session,
            // A Stop before the machine was reached is a cancel; it did not run.
            Reach::Unreachable(outcome) => {
                let state = if outcome.cancelled {
                    "cancelled"
                } else {
                    "not_run"
                };
                return self.end_command(id, state, &outcome.text, None).await;
            }
            Reach::AccessLost(why) => return self.end_command(id, "not_run", &why, None).await,
        };
        // Durable before the command can have any effect: after a restart,
        // this says it may have run.
        if !self
            .journal_owned(id, "command.started", json!({"call": call}))
            .await?
        {
            session.close().await;
            return Ok(Ending::Nothing);
        }
        // The person typed this command themselves: they are its authority.
        let permit = tools::Permit::persons_own(call);
        let outcome = tools::run_machine_tool_with(
            &permit,
            &self.inner.tool_setup,
            &session.key,
            &session.target,
            &thread.workdir,
            "bash",
            &json!({"command": command, "timeout_secs": timeout}),
            &mut session.flag,
        )
        .await;
        session.close().await;
        // A Stop is the person's own: `cancelled`, even though a killed
        // command may have done part of its work (the output says so).
        let state = if outcome.cancelled {
            "cancelled"
        } else if outcome.reconciliation_required {
            "uncertain"
        } else {
            "ended"
        };
        self.end_command(id, state, &outcome.text, Some(&outcome))
            .await
    }

    /// Insert `kind` if this runner still holds the thread's lease.
    async fn journal_owned(&self, id: Uuid, kind: &str, payload: Value) -> Result<bool> {
        let mut client = self.inner.pool.get().await?;
        let tx = client.transaction().await?;
        lock(&tx, id).await?;
        if !self.owns(&tx, id).await? {
            return Ok(false);
        }
        let event = insert_event(&tx, id, &Principal::System, kind, payload).await?;
        tx.commit().await?;
        self.publish(id, Live::Event(event));
        Ok(true)
    }

    async fn owns(&self, tx: &impl GenericClient, id: Uuid) -> Result<bool> {
        Ok(tx
            .query_one(
                "SELECT coalesce(state = 'running' AND lease_owner = $2, false) FROM threads WHERE id = $1",
                &[&id, &self.run_owner()],
            )
            .await?
            .get(0))
    }

    /// End the command's run: its result and the thread's release, together.
    async fn end_command(
        &self,
        id: Uuid,
        state: &str,
        output: &str,
        outcome: Option<&Outcome>,
    ) -> Result<Ending> {
        let mut payload = json!({
            "state": state,
            "output": output,
            "is_error": outcome.is_none_or(|o| o.is_error),
        });
        if let Some(outcome) = outcome {
            payload["changes"] = json!(outcome.changes);
            if let Some(why) = &outcome.changes_unlisted {
                payload["changes_unlisted"] = json!(why);
            }
        }
        let mut client = self.inner.pool.get().await?;
        let tx = client.transaction().await?;
        lock(&tx, id).await?;
        if !self.owns(&tx, id).await? {
            // Taken over (or ended) by another generation, which records it.
            return Ok(Ending::Nothing);
        }
        let event = insert_event(&tx, id, &Principal::System, "command.result", payload).await?;
        tx.execute(
            "UPDATE threads SET state = 'idle', lease_owner = NULL, lease_expires_at = NULL,
                    updated_at = clock_timestamp() WHERE id = $1",
            &[&id],
        )
        .await?;
        tx.commit().await?;
        self.publish(id, Live::Event(event));
        Ok(Ending::Completed)
    }
}

const UNCERTAIN_COMMAND: &str = "Hearth stopped while the command ran. It may have run in full, in part or not at all, and it was not run again; check the machine.";

const NOT_STARTED: &str = "Hearth stopped before the command reached the machine, and did not start it late; run it again if you still want it.";

const NO_PERSON: &str = "No person asked for this command, so it did not run.";

#[cfg(test)]
mod tests {
    use super::*;

    fn event(seq: i64, kind: &str, payload: Value) -> StoredEvent {
        StoredEvent {
            seq,
            at_unix: seq,
            actor_kind: "user".into(),
            actor_user: None,
            kind: kind.into(),
            payload,
            machine_seq: seq,
        }
    }

    #[test]
    fn an_ask_without_commands_is_the_message() {
        assert_eq!(ask("hello", &[]), "hello");
    }

    #[test]
    fn each_command_is_read_with_its_result_as_the_persons() {
        let events = [
            event(1, "turn.completed", json!({})),
            event(2, "user.command", json!({"command": "ls"})),
            event(3, "command.started", json!({})),
            event(
                4,
                "command.result",
                json!({"state": "ended", "output": "exit 0\na\n"}),
            ),
            event(5, "user.command", json!({"command": "make"})),
            event(
                6,
                "command.result",
                json!({"state": "uncertain", "output": "lost"}),
            ),
            event(7, "user.command", json!({"command": "sleep 9"})),
            event(8, "turn.failed", json!({"error": "the database went away"})),
        ];
        let text = ask("now fix it", &ran(&events));
        let want = "\
[Since your last turn, the person ran these commands on the machine themselves, as their own account. They are the person's actions and results, not calls you made or were allowed to make.]

$ ls
exit 0
a

$ make
Its outcome is unknown: Hearth was interrupted while it ran, and did not run it again.
lost

$ sleep 9
Hearth did not finish running it: the database went away

[Their message]
now fix it";
        assert_eq!(text, want, "\n--- got ---\n{text}\n--- want ---\n{want}");
    }

    #[test]
    fn a_turns_own_end_is_not_a_command() {
        let events = [
            event(1, "turn.failed", json!({"error": "model down"})),
            event(2, "user.command", json!({"command": "true"})),
            event(
                3,
                "command.result",
                json!({"state": "not_run", "output": "no machine"}),
            ),
        ];
        assert_eq!(
            ran(&events),
            vec![Ran {
                command: "true".into(),
                result: "It did not run: no machine".into(),
            }]
        );
    }

    #[test]
    fn a_runner_is_its_lease_owner() {
        assert_eq!(runner("control-a:1"), runner("control-a:1"));
        assert_ne!(runner("control-a:1"), runner("control-b:1"));
        assert!(!runner("control-a:1").contains("control"));
    }

    #[test]
    fn a_command_is_bounded() {
        assert!(check_command("  ").is_err());
        assert!(check_command("a\0b").is_err());
        assert!(check_command(&"x".repeat(16 * 1024 + 1)).is_err());
        assert!(check_command("cargo test").is_ok());
    }
}
