//! Authenticated native worker IO; the canonical machine is never a fallback target.
use super::*;
use crate::fleet::heartbox::HeartboxExecution;
use crate::sshexec::Output;
use tokio::time::{Instant, timeout_at};

impl Threads {
    pub(crate) async fn execute_heartbox(
        &self,
        request: HeartboxExecution,
        cancel: &mut watch::Receiver<bool>,
    ) -> Result<Output> {
        validate_execution(&request)?;
        let machine = format!("hb-{}", request.resource.simple());
        self.execute_person_machine(request, &machine, cancel).await
    }

    pub(crate) async fn execute_canonical(
        &self,
        request: crate::heartbox::publication_io::PublicationExecution,
        cancel: &mut watch::Receiver<bool>,
    ) -> Result<Output> {
        let machine: String = self.inner.pool.get().await?.query_opt(
            "SELECT m.name FROM machines m JOIN teams t ON t.id=m.team_id WHERE m.id=$1 AND t.slug=$2",
            &[&request.machine,&request.team],
        ).await?.ok_or_else(||Error::Denied("canonical machine binding no longer exists".into()))?.get(0);
        let argv = crate::heartbox::scripts::frame(
            &[
                "bash".into(),
                "--noprofile".into(),
                "--norc".into(),
                "-c".into(),
                request.script,
            ],
            &request.repository,
        )?;
        let request = HeartboxExecution {
            user: request.user,
            team: request.team,
            resource: request.machine,
            attempt: request.operation,
            login: request.login,
            expected_uid: request.expected_uid,
            workdir: request.repository,
            argv,
            input: request.input,
            timeout: request.timeout,
        };
        validate_person_execution(&request)?;
        self.execute_person_machine(request, &machine, cancel).await
    }

    async fn execute_person_machine(
        &self,
        request: HeartboxExecution,
        machine: &str,
        cancel: &mut watch::Receiver<bool>,
    ) -> Result<Output> {
        if *cancel.borrow() || cancel.has_changed().is_err() {
            return Ok(Output {
                cancelled: true,
                ..Output::default()
            });
        }
        let deadline = Instant::now() + request.timeout;
        let identity = tokio::select! {
            result=timeout_at(deadline,async {
                self.inner.pool.get().await?.query_opt(
                    "SELECT unix_name,unix_uid FROM users WHERE id=$1", &[&request.user],
                ).await.map_err(Error::from)
            })=>match result {
                Ok(identity)=>identity?.ok_or_else(|| Error::Denied("Heartbox initiating person no longer exists".into()))?,
                Err(_)=>return Ok(Output {timed_out:true,..Output::default()}),
            },
            _=wait_cancel(cancel)=>return Ok(Output {cancelled:true,..Output::default()}),
        };
        if identity.get::<_, Option<String>>(0).as_deref() != Some(request.login.as_str())
            || identity
                .get::<_, Option<i32>>(1)
                .and_then(|uid| u32::try_from(uid).ok())
                != Some(request.expected_uid)
        {
            return Err(Error::Denied(
                "Heartbox command identity differs from the admitted person".into(),
            ));
        }
        let access = self.access()?;
        let key = self
            .inner
            .agent_key
            .clone()
            .ok_or_else(|| Error::Invalid("this control plane has no agent key".into()))?;
        let who = Principal::User {
            id: request.user,
            instance_admin: false,
            via: crate::principal::Via::Internal,
        };
        let ticket = tokio::select! {
            result=timeout_at(deadline,access.open(&who,&request.team,machine)) => {
                match result {
                    Ok(ticket) => ticket?,
                    Err(_) => return Ok(Output {timed_out:true,..Output::default()}),
                }
            },
            _=wait_cancel(cancel) => return Ok(Output {cancelled:true,..Output::default()}),
        };
        if ticket.machine_id != request.resource {
            ticket.close().await;
            return Err(Error::Conflict(
                "Heartbox tunnel reached a different native machine".into(),
            ));
        }
        let key = key.with_activity(ticket.guest_activity(request.attempt));
        let public_key = match key.public_key() {
            Ok(key) => key,
            Err(error) => {
                ticket.close().await;
                return Err(error);
            }
        };
        let call = format!("heartbox-{}", Uuid::new_v4().simple());
        let certificate = tokio::select! {
            result=timeout_at(deadline,access.certificate(&who,&request.team,machine,&public_key,request.attempt,&call)) => {
                match result {
                    Ok(Ok(certificate))=>certificate,
                    Ok(Err(error))=>{ticket.close().await;return Err(error);},
                    Err(_)=>{ticket.close().await;return Ok(Output {timed_out:true,..Output::default()});}
                }
            },
            _=wait_cancel(cancel) => {ticket.close().await;return Ok(Output {cancelled:true,..Output::default()});}
        };
        if certificate.login != request.login {
            ticket.close().await;
            return Err(Error::Denied(
                "Heartbox certificate login differs from the admitted person".into(),
            ));
        }
        let target = match &self.inner.ssh_override {
            Some(overridden) => SshTarget {
                addr: overridden.addr,
                user: overridden.user.clone(),
                host_key: overridden.host_key.clone(),
                certificate: certificate.certificate,
            },
            None => SshTarget {
                addr: ticket.guest_addr,
                user: certificate.login,
                host_key: certificate.host_key.unwrap_or_default(),
                certificate: certificate.certificate,
            },
        };
        let home = crate::people::home(&request.login);
        let argv = request
            .argv
            .iter()
            .map(|arg| crate::sshexec::quote(arg))
            .collect::<Vec<_>>()
            .join(" ");
        // The guest account/certificate chooses the UID. The runtime check
        // refuses mismatches before any supplied command can execute.
        let command = format!(
            r#"PATH=/run/current-system/sw/bin:/usr/local/bin:/usr/bin:/bin; export PATH; [ "$(command id -u)" = {} ] || {{ printf 'heartbox: admitted UID mismatch\n' >&2; exit 86; }}; cd -- {} || exit 87; exec setpriv --no-new-privs env -i HOME={} USER={} LOGNAME={} PATH=/run/current-system/sw/bin:/usr/local/bin:/usr/bin:/bin LANG=C.UTF-8 {}"#,
            request.expected_uid,
            crate::sshexec::quote(&home),
            crate::sshexec::quote(&home),
            crate::sshexec::quote(&request.login),
            crate::sshexec::quote(&request.login),
            argv,
        );
        // The admitted home exists before workspace bootstrap. Framed tool
        // scripts supply their own single setsid marker; an outer group would
        // hide it from AgentKey and let the inner tool escape cancellation.
        let (signal, mut flag) = watch::channel(false);
        let mut lost = ticket.activity_lost();
        if *cancel.borrow() || cancel.has_changed().is_err() || *lost.borrow() {
            ticket.close().await;
            return Ok(Output {
                cancelled: true,
                ..Output::default()
            });
        }
        let remaining = deadline.saturating_duration_since(Instant::now());
        if remaining.is_zero() {
            ticket.close().await;
            return Ok(Output {
                timed_out: true,
                ..Output::default()
            });
        }
        let (result, interrupted) = {
            let run = key.run(&target, &command, Some(request.input), remaining, &mut flag);
            tokio::pin!(run);
            tokio::select! {
                biased;
                _=async {tokio::select! {_=wait_cancel(cancel)=>{},_=wait_cancel(&mut lost)=>{}}}=>{
                    let _=signal.send(true);
                    (run.await,true)
                },
                result=&mut run=>(result,false),
            }
        };
        let active = ticket.require_activity().await;
        let cancelled = interrupted || *cancel.borrow() || cancel.has_changed().is_err();
        let lost = *lost.borrow() || lost.has_changed().is_err() || active.is_err();
        ticket.close().await;
        let mut output = result?;
        if cancelled || lost {
            output.status = None;
            output.cancelled |= cancelled;
        }
        if !output.group_started
            && output.status == Some(86)
            && output
                .stderr
                .starts_with(b"heartbox: admitted UID mismatch")
        {
            return Err(Error::Denied(
                "Heartbox guest UID differs from the admitted person; no worker command ran".into(),
            ));
        }
        Ok(output)
    }
}

fn validate_execution(request: &HeartboxExecution) -> Result<()> {
    if request.resource != request.attempt {
        return Err(Error::Invalid(
            "Heartbox execution requires its exact disposable resource".into(),
        ));
    }
    validate_person_execution(request)
}

fn validate_person_execution(request: &HeartboxExecution) -> Result<()> {
    let valid_login = !request.login.is_empty()
        && request.login.len() <= 32
        && request.login != "root"
        && request
            .login
            .bytes()
            .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || matches!(c, b'_' | b'-'));
    if request.user.is_nil()
        || request.resource.is_nil()
        || request.attempt.is_nil()
        || request.expected_uid == 0
        || !valid_login
        || request.argv.is_empty()
        || request.argv.len() > 256
        || request.argv.iter().map(String::len).sum::<usize>() > 65536
        || request.argv.iter().any(|arg| arg.contains('\0'))
        || request.input.len() > 64 * 1024 * 1024
        || request.timeout.is_zero()
        || request.timeout > Duration::from_secs(3610)
        || !request.workdir.starts_with('/')
        || request.workdir == "/"
        || request.workdir == "/root"
        || request.workdir.starts_with("/root/")
        || request.workdir.len() > 4096
        || request.workdir.chars().any(char::is_control)
        || request
            .workdir
            .split('/')
            .any(|part| matches!(part, "." | ".."))
    {
        return Err(Error::Invalid("Heartbox execution needs a bound native resource, unprivileged identity and bounded command".into()));
    }
    Ok(())
}

async fn wait_cancel(cancel: &mut watch::Receiver<bool>) {
    let _ = cancel.wait_for(|value| *value).await;
}
