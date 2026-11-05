//! Retained specification snapshots; viewers never acquire a machine session.
use super::*;
use crate::specs;

impl Threads {
    /// Return the latest retained snapshot after ordinary thread-view authorization.
    pub async fn recorded_specs<R: HostRpc>(
        &self,
        control: &Control<R>,
        who: &Principal,
        id: Uuid,
    ) -> Result<Value> {
        self.authorized(control, who, id, Action::ViewThread)
            .await?;
        Ok(json!({"snapshot":self.latest_specs(id).await?}))
    }

    async fn latest_specs(&self, id: Uuid) -> Result<Option<Value>> {
        let client = self.inner.pool.get().await?;
        let row = client.query_opt(
            "SELECT seq, extract(epoch FROM at)::bigint, actor_user, payload FROM thread_events WHERE thread_id = $1 AND kind = 'specs.snapshot' ORDER BY seq DESC LIMIT 1",
            &[&id],
        ).await?;
        row.map(|row| {
            let payload: Value = row.get(3);
            let snapshot = specs::check_snapshot(&payload)?;
            Ok(json!({"seq":row.get::<_,i64>(0),"at":row.get::<_,i64>(1),"byPerson":row.get::<_,Option<Uuid>>(2),"snapshot":snapshot}))
        }).transpose()
    }

    /// Query the last retained snapshot from the agent loop, without remote I/O.
    pub(super) async fn spec_tool(
        &self,
        thread: &Thread,
        tool: &str,
        args: &Value,
    ) -> Result<Outcome> {
        let Some(stored) = self.latest_specs(thread.id).await? else {
            return Ok(Outcome::error(
                "No project spec snapshot is retained. Call spec_refresh explicitly to read the current project files.",
            ));
        };
        let snapshot = specs::check_snapshot(&stored["snapshot"])?;
        match specs::query(&snapshot, tool, args) {
            Ok(value) => Ok(Outcome::structured(serde_json::to_string(
                &json!({"seq":stored["seq"],"at":stored["at"],"retained":true,"note":"Retained snapshot; call spec_refresh explicitly after project files change.","result":value}),
            )?)),
            Err(error) => Ok(Outcome::error(error.to_string())),
        }
    }

    /// Refresh as the initiating editor, close the session, then append validated data.
    pub async fn refresh_specs<R: HostRpc>(
        &self,
        control: &Control<R>,
        who: &Principal,
        id: Uuid,
    ) -> Result<StoredEvent> {
        if who.user_id().is_none() {
            return Err(Error::Denied("only people refresh project specs".into()));
        }
        let thread = self
            .authorized(control, who, id, Action::RefreshChanges)
            .await?;
        let (_tx, quiet) = watch::channel(None);
        let call = format!("specs-{}", Uuid::new_v4().simple());
        let mut session = match self.reach_as(&thread, who, &call, &quiet).await? {
            Reach::Ready(session) => session,
            Reach::Unreachable(outcome) => return Err(Error::Host(outcome.text)),
            Reach::AccessLost(why) => return Err(Error::Denied(why)),
        };
        let command = crate::sshexec::group_script("/", &specs::script(&thread.workdir));
        let ran = session
            .key
            .run(
                &session.target,
                &command,
                None,
                specs::TIMEOUT,
                &mut session.flag,
            )
            .await;
        session.close().await;
        let snapshot = specs::from_output(&ran?)?;
        let event = self
            .append(
                thread.id,
                who,
                "specs.snapshot",
                serde_json::to_value(snapshot)?,
            )
            .await?;
        control
            .record_ok(
                who,
                Action::RefreshChanges,
                Some(thread.team_id),
                Some(thread.machine_id),
                json!({"thread":id,"seq":event.seq,"kind":"specs.snapshot"}),
            )
            .await?;
        Ok(event)
    }
}
