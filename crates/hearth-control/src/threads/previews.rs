//! `expose_port` for a thread (docs/plans/machine-aware-tools.md, slice 3):
//! record a preview of a guest port and its `port.exposed` event in one
//! transaction, so a call either made a preview the journal shows or made
//! none. The preview is served by `preview_proxy.rs`.
use super::*;
use crate::previews::{self, NewPreview, Site};
use crate::tools::expose_port;

impl Threads {
    /// Offer `expose_port`, with previews served at `site` (`[preview]` in
    /// the config).
    pub fn with_previews(self, site: Site) -> Self {
        self.configure(|i| i.previews = Some(site))
    }

    pub(super) async fn expose_port(
        &self,
        permit: &tools::Permit,
        thread: &Thread,
        arguments: &Value,
    ) -> Result<Outcome> {
        let call_id = permit.call().as_str();
        let Some(site) = &self.inner.previews else {
            return Ok(Outcome::error("There is no tool called expose_port."));
        };
        let (port, minutes) = match expose_port::arguments(arguments) {
            Ok(parsed) => parsed,
            Err(why) => return Ok(Outcome::error(why)),
        };
        if self.fleet_command(thread.id).await?.is_some() {
            return Ok(Outcome::error(
                "expose_port opens a port of the thread's machine; a fleet worker's ports are not served",
            ));
        }
        let (_, machine) = self.names(thread).await?;
        let mut client = self.inner.pool.get().await?;
        let tx = client.transaction().await?;
        lock(&tx, thread.id).await?;
        let preview = match previews::create(
            &tx,
            &NewPreview {
                team_id: thread.team_id,
                machine_id: thread.machine_id,
                thread_id: thread.id,
                call_id,
                port,
                started_by: thread.started_by,
                minutes,
            },
        )
        .await
        {
            Ok(preview) => preview,
            Err(Error::Conflict(why)) => return Ok(Outcome::error(why)),
            Err(err) => return Err(err),
        };
        let url = site.url(&preview.token);
        let event = insert_event(
            &tx,
            thread.id,
            &Principal::System,
            "port.exposed",
            json!({
                "call_id": call_id,
                "preview": preview.id,
                "port": port,
                "url": url,
                "expires_at_unix": preview.expires_at_unix,
                "started_by": thread.started_by,
            }),
        )
        .await?;
        tx.commit().await?;
        self.publish(thread.id, Live::Event(event));
        Ok(Outcome::ok(expose_port::render(&machine, &preview, &url)))
    }

    /// For an `expose_port` call a restart cut short: whether it made a
    /// preview, for its uncertain result. A preview and its event commit
    /// together, so one that exists is shown in the thread already.
    pub(super) async fn lost_preview(&self, thread: &Thread, call_id: &str) -> String {
        let found = match self.inner.pool.get().await {
            Ok(client) => previews::by_call(&client, thread.id, call_id).await,
            Err(err) => Err(err.into()),
        };
        match (found, &self.inner.previews) {
            (Ok(Some(preview)), Some(site)) => format!(
                " It made the preview {}, open until it expires or is revoked from the machine's page.",
                site.url(&preview.token)
            ),
            (Ok(Some(_)), None) => " It made a preview, which is not served now.".into(),
            (Ok(None), _) => " It made no preview.".into(),
            (Err(err), _) => format!(" Whether it made a preview is not known: {err}."),
        }
    }

    /// End a live preview and record `port.revoked` in the journal of the
    /// thread that opened it, together. `None` when it had already ended.
    pub async fn revoke_preview(
        &self,
        preview: &previews::Preview,
        by: &Principal,
    ) -> Result<Option<previews::Preview>> {
        let user = by
            .user_id()
            .ok_or_else(|| Error::Denied("only people revoke previews".into()))?;
        let mut client = self.inner.pool.get().await?;
        let tx = client.transaction().await?;
        lock(&tx, preview.thread_id).await?;
        let Some(revoked) = previews::revoke(&tx, preview.id, user).await? else {
            return Ok(None);
        };
        let event = insert_event(
            &tx,
            preview.thread_id,
            by,
            "port.revoked",
            json!({"preview": preview.id, "call_id": preview.call_id, "port": preview.port}),
        )
        .await?;
        tx.commit().await?;
        self.publish(preview.thread_id, Live::Event(event));
        Ok(Some(revoked))
    }

    /// Where previews are served, when they are.
    pub fn preview_site(&self) -> Option<&Site> {
        self.inner.previews.as_ref()
    }
}
