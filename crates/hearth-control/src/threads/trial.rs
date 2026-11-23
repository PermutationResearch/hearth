//! `try_in_clone` for a thread (docs/plans/machine-aware-tools.md, slice 2):
//! copy the thread's machine, start the copy, run the command there as the
//! thread's starter, read what it changed, and delete the copy before the
//! result is recorded. The copy is found by its call (`machines.trial_call`),
//! so recovery deletes a copy whose call a restart cut short.
use super::*;
use crate::tools::try_in_clone;

impl Threads {
    pub(super) async fn try_in_clone(
        &self,
        permit: &tools::Permit,
        thread: &Thread,
        arguments: &Value,
        cancelled: &mut watch::Receiver<Option<Principal>>,
    ) -> Result<Outcome> {
        let call_id = permit.call().as_str();
        let (command, timeout) = match try_in_clone::arguments(arguments) {
            Ok(parsed) => parsed,
            Err(why) => return Ok(Outcome::error(why)),
        };
        if self.fleet_command(thread.id).await?.is_some() {
            return Ok(Outcome::error(
                "try_in_clone copies the thread's machine; a fleet worker has none to copy",
            ));
        }
        let access = self
            .inner
            .access
            .get()
            .and_then(Weak::upgrade)
            .ok_or_else(|| Error::Internal("the thread service has no machine access".into()))?;
        let (team, machine) = self.names(thread).await?;
        let starter = thread.starter();
        let trial = match access
            .start_trial(&starter, &team, &machine, thread.id, call_id)
            .await
        {
            Ok(trial) => trial,
            Err(err) => {
                return Ok(match access.trial_of_call(thread.id, call_id).await {
                    Ok(Some(trial)) => Outcome::uncertain(format!(
                        "the copy {trial} is reserved, but its creation could not be confirmed ({err}); reconciliation is required before continuing"
                    )),
                    Ok(None) => {
                        Outcome::error(format!("no copy of {machine} could be made: {err}"))
                    }
                    Err(lookup) => Outcome::uncertain(format!(
                        "the copy of {machine} could not be confirmed ({err}); its reservation could not be checked ({lookup}); reconciliation is required before continuing"
                    )),
                });
            }
        };
        let ran = self
            .run_in_trial(
                permit, thread, &starter, &trial, &command, timeout, cancelled,
            )
            .await;
        // The copy goes whatever happened in it. One already gone (its
        // source was deleted, which removes its trials first) is done.
        let ended = match access.end_trial(&starter, &team, &trial).await {
            Err(Error::NotFound(_)) => Ok(()),
            other => other,
        };
        let mut outcome = match ran {
            Ok((result, probe)) => {
                let text = try_in_clone::render(
                    &machine,
                    &trial,
                    &result.text,
                    probe.as_deref().map_err(String::as_str),
                    &result.changes,
                );
                Outcome {
                    text: hearth_optchat::cap_text(&text, tools::RESULT_CHARS),
                    // The files it wrote were the copy's, not this machine's:
                    // they are not this call's changes.
                    changes: Vec::new(),
                    changes_unlisted: None,
                    // Whatever the command left unfinished, it left in the
                    // copy, which is gone.
                    reconciliation_required: false,
                    ..result
                }
            }
            Err(outcome) => outcome,
        };
        if let Err(err) = ended {
            outcome = Outcome::uncertain(format!(
                "the copy {trial} could not be deleted ({err}); it still counts toward the team's quota. {}",
                outcome.text
            ));
        }
        Ok(outcome)
    }

    /// Reach the trial and run the command there, then the changes probe.
    /// `Err` is the call's outcome when the trial could not be reached.
    #[allow(clippy::too_many_arguments)]
    async fn run_in_trial(
        &self,
        permit: &tools::Permit,
        thread: &Thread,
        starter: &Principal,
        trial: &str,
        command: &str,
        timeout: u64,
        cancelled: &watch::Receiver<Option<Principal>>,
    ) -> std::result::Result<(Outcome, std::result::Result<String, String>), Outcome> {
        let reached = self
            .reach_machine(thread, starter, Some(trial), permit.call(), cancelled)
            .await
            .map_err(|err| tools::runner_failed(&err.to_string()))?;
        let mut session = match reached {
            Reach::Ready(session) => session,
            Reach::Unreachable(outcome) => return Err(outcome),
            Reach::AccessLost(why) => {
                return Err(Outcome::error(format!(
                    "the copy {trial} could not be reached: {why}"
                )));
            }
        };
        let result = tools::run_machine_tool_with(
            permit,
            &self.inner.tool_setup,
            &session.key,
            &session.target,
            &thread.workdir,
            "bash",
            &json!({"command": command, "timeout_secs": timeout}),
            &mut session.flag,
        )
        .await;
        let probe = if result.cancelled {
            Err("the call was cancelled".to_owned())
        } else {
            let probe = tools::run_pinned_bash(
                permit,
                &session.key,
                &session.target,
                &thread.workdir,
                &json!({"command": try_in_clone::CHANGES_PROBE}),
                &mut session.flag,
            )
            .await;
            if probe.is_error {
                Err(tools::cut(&probe.text, 300))
            } else {
                Ok(probe.text)
            }
        };
        session.close().await;
        Ok((result, probe))
    }

    /// For a `try_in_clone` call a restart cut short: delete the copy it
    /// made, if any, and say what happened, for its uncertain result.
    pub(super) async fn end_lost_trial(&self, thread: &Thread, call_id: &str) -> String {
        let Some(access) = self.inner.access.get().and_then(Weak::upgrade) else {
            return " Its copy, if it made one, was not looked for: no machine access.".into();
        };
        let trial = match access.trial_of_call(thread.id, call_id).await {
            Ok(Some(trial)) => trial,
            Ok(None) => return " It left no copy.".into(),
            Err(err) => return format!(" Its copy was not looked for: {err}."),
        };
        let team = match self.names(thread).await {
            Ok((team, _)) => team,
            Err(err) => return format!(" Its copy {trial} was not deleted: {err}."),
        };
        match access.end_trial(&thread.starter(), &team, &trial).await {
            Ok(()) | Err(Error::NotFound(_)) => format!(" Its copy {trial} was deleted."),
            Err(err) => format!(" Its copy {trial} could not be deleted: {err}."),
        }
    }
}
