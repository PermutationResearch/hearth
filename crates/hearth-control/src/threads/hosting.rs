//! `publish_port` for a thread (docs/plans/permanent-hosting.md): the route and its
//! `host.published` event commit together, so the journal never misses a public
//! name. The link's secret reaches the call's result and no event.
use super::*;
use crate::hosting::{self, HostingSite, NewRoute, Route, Visibility};
use crate::tools::publish_port;

/// How long a publish's own link lasts: long enough to share a demo.
const LINK_MINUTES: i32 = 7 * 24 * 60;

impl Threads {
    /// Offer `publish_port`, with apps served at `site` (`[hosting]` in the config).
    pub fn with_hosting(self, site: HostingSite) -> Self {
        self.configure(|i| i.hosting = Some(site))
    }

    pub fn hosting_site(&self) -> Option<&HostingSite> {
        self.inner.hosting.as_ref()
    }

    pub(super) async fn publish_port(
        &self,
        thread: &Thread,
        call_id: &str,
        arguments: &Value,
    ) -> Result<Outcome> {
        let Some(site) = &self.inner.hosting else {
            return Ok(Outcome::error("There is no tool called publish_port."));
        };
        let asked = match publish_port::arguments(arguments) {
            Ok(asked) => asked,
            Err(why) => return Ok(Outcome::error(why)),
        };
        if self.fleet_command(thread.id).await?.is_some() {
            return Ok(Outcome::error(
                "publish_port opens a port of the thread's machine; a fleet worker's ports are not published.",
            ));
        }
        let (_, machine) = self.names(thread).await?;
        let mut client = self.inner.pool.get().await?;
        let tx = client.transaction().await?;
        lock(&tx, thread.id).await?;
        let route = match hosting::create(
            &tx,
            &NewRoute {
                name: &asked.name,
                team_id: thread.team_id,
                machine_id: thread.machine_id,
                thread_id: Some(thread.id),
                call_id: Some(call_id),
                port: asked.port,
                owner_id: thread.started_by,
                visibility: asked.visibility,
                expires_in_hours: asked.expires_in_hours,
            },
        )
        .await
        {
            Ok(route) => route,
            Err(Error::Conflict(why)) => return Ok(Outcome::error(why)),
            Err(err) => return Err(err),
        };
        let base = site.url(&route.name);
        let url = match route.visibility {
            Visibility::Public => base.clone(),
            Visibility::Link => {
                let secret = hosting::mint_link(&tx, route.id, None, LINK_MINUTES).await?;
                format!("{base}?{}={secret}", hosting::LINK_PARAM)
            }
        };
        let event = insert_event(
            &tx,
            thread.id,
            &Principal::System,
            "host.published",
            json!({
                "call_id": call_id,
                "route": route.id,
                "name": route.name,
                "port": route.port,
                "url": base,
                "visibility": route.visibility,
                "expires_at_unix": route.expires_at_unix,
                "owner": thread.started_by,
                "machine": thread.machine_id,
            }),
        )
        .await?;
        tx.commit().await?;
        self.publish(thread.id, Live::Event(event));
        Ok(Outcome::ok(publish_port::render(&machine, &route, &url)))
    }

    /// For a `publish_port` call a restart cut short: whether it published.
    pub(super) async fn lost_route(&self, thread: &Thread, call_id: &str) -> String {
        let found = match self.inner.pool.get().await {
            Ok(client) => hosting::by_call(&client, thread.id, call_id).await,
            Err(err) => Err(err.into()),
        };
        match (found, &self.inner.hosting) {
            (Ok(Some(route)), Some(site)) => format!(
                " It published {}, which stays up until revoked from the machine's page.",
                site.url(&route.name)
            ),
            (Ok(Some(route)), None) => format!(" It published the route {}.", route.name),
            (Ok(None), _) => " It published nothing.".into(),
            (Err(err), _) => format!(" Whether it published anything is not known: {err}."),
        }
    }

    /// Ends a route and journals `host.revoked` in the thread that opened it, if
    /// that thread remains. `None` when it had already ended.
    pub async fn revoke_route(&self, route: &Route, by: &Principal) -> Result<Option<Route>> {
        let user = by
            .user_id()
            .ok_or_else(|| Error::Denied("only people revoke published apps".into()))?;
        let mut client = self.inner.pool.get().await?;
        let tx = client.transaction().await?;
        if let Some(thread) = route.thread_id {
            lock(&tx, thread).await?;
        }
        let Some(revoked) = hosting::revoke(&tx, route.id, user).await? else {
            return Ok(None);
        };
        let event = match route.thread_id {
            Some(thread) => Some((
                thread,
                insert_event(
                    &tx,
                    thread,
                    by,
                    "host.revoked",
                    json!({"route": route.id, "name": route.name, "port": route.port}),
                )
                .await?,
            )),
            None => None,
        };
        tx.commit().await?;
        if let Some((thread, event)) = event {
            self.publish(thread, Live::Event(event));
        }
        Ok(Some(revoked))
    }
}
