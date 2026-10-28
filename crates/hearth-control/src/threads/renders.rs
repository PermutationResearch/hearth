//! `html_render` (C2-D3) as static snapshots
//! (docs/plans/html-render-static-snapshots.md, sections 2 and 4): a page
//! is drawn by the renderer before anything is kept, and is kept, with its
//! snapshots and its `render.shown` event, in one transaction or not at all.
use hearth_render::Scheme;

use super::*;
use crate::renders::{self as pages, Renderer, Served, Shot};

impl Threads {
    /// Offer `html_render`, drawing each page with `renderer` (`[render]` in
    /// the config).
    pub fn with_renderer(self, renderer: Renderer) -> Self {
        self.configure(|i| i.renderer = Some(renderer))
    }

    /// html_render: draw the page, then keep it with the thread and show it
    /// in the journal; the reply should not restate it.
    pub(super) async fn publish_render(&self, thread: &Thread, args: &Value) -> tools::Outcome {
        let Some(renderer) = &self.inner.renderer else {
            return tools::Outcome::error("There is no tool called html_render.");
        };
        let title = args["title"].as_str().unwrap_or("").trim();
        let html = args["html"].as_str().unwrap_or("");
        if title.is_empty() || title.chars().count() > 200 {
            return tools::Outcome::error("title: 1 to 200 characters");
        }
        if html.trim().is_empty() || html.len() > pages::MAX_HTML_BYTES {
            return tools::Outcome::error(format!(
                "html: a whole document of at most {} bytes",
                pages::MAX_HTML_BYTES
            ));
        }
        let shots = match pages::draw(renderer, html).await {
            Ok(shots) => shots,
            Err(reason) => {
                return tools::Outcome::error(format!(
                    "The page could not be drawn, so nothing was shown: {reason}"
                ));
            }
        };
        match self.keep_render(thread, title, html, &shots).await {
            Ok(()) => tools::Outcome::ok(
                "Shown to the reader above your reply. Don't mention or describe the page; reply with only what it doesn't already say.",
            ),
            Err(e) => tools::Outcome::error(e.to_string()),
        }
    }

    /// The page, its snapshots and its `render.shown`, in one transaction.
    async fn keep_render(
        &self,
        thread: &Thread,
        title: &str,
        html: &str,
        shots: &[Shot],
    ) -> Result<()> {
        // The page's own height: its taller desktop drawing.
        let desktop = i32::try_from(pages::WIDTHS[0]).unwrap_or(i32::MAX);
        let height = shots
            .iter()
            .filter(|s| s.width == desktop)
            .map(|s| s.height)
            .max()
            .unwrap_or(pages::MIN_HEIGHT);
        let mut client = self.inner.pool.get().await?;
        let tx = client.transaction().await?;
        lock(&tx, thread.id).await?;
        let id: i64 = tx
            .query_one(
                "INSERT INTO thread_renders (thread_id, title, height, html)
                 VALUES ($1, $2, $3, $4) RETURNING id",
                &[&thread.id, &title, &height, &html],
            )
            .await?
            .get(0);
        let mut sizes = Vec::with_capacity(shots.len());
        for shot in shots {
            let scheme = pages::scheme_name(shot.scheme);
            tx.execute(
                "INSERT INTO thread_render_snapshots
                    (render_id, scheme, width, thread_id, html, height, policy)
                 VALUES ($1, $2, $3, $4, $5, $6, $7)",
                &[
                    &id,
                    &scheme,
                    &shot.width,
                    &thread.id,
                    &shot.html,
                    &shot.height,
                    &hearth_render_sanitize::POLICY,
                ],
            )
            .await?;
            sizes.push(json!({"scheme": scheme, "width": shot.width, "height": shot.height}));
        }
        let event = insert_event(
            &tx,
            thread.id,
            &Principal::System,
            "render.shown",
            json!({
                "render": id,
                "title": title,
                "height": height,
                "static": true,
                "sizes": sizes,
            }),
        )
        .await?;
        tx.commit().await?;
        self.publish(thread.id, Live::Event(event));
        Ok(())
    }

    /// A page an agent showed, for someone who may view its thread: its
    /// snapshot in `scheme` at `width` when it has one that still passes the
    /// check, otherwise its source.
    pub async fn render<R: HostRpc>(
        &self,
        control: &Control<R>,
        who: &Principal,
        id: i64,
        scheme: Scheme,
        width: i32,
    ) -> Result<Served> {
        let client = self.inner.pool.get().await?;
        let row = client
            .query_opt(
                "SELECT r.thread_id, r.html, s.html
                   FROM thread_renders r
                   LEFT JOIN thread_render_snapshots s
                     ON s.render_id = r.id AND s.scheme = $2 AND s.width = $3
                  WHERE r.id = $1",
                &[&id, &pages::scheme_name(scheme), &width],
            )
            .await?
            .ok_or_else(|| Error::NotFound(format!("no render {id}")))?;
        drop(client);
        let (thread, source, snapshot): (Uuid, String, Option<String>) =
            (row.get(0), row.get(1), row.get(2));
        self.authorized(control, who, thread, Action::ViewThread)
            .await?;
        let Some(snapshot) = snapshot else {
            return Ok(Served::Source(source));
        };
        let (clean, snapshot) =
            tokio::task::spawn_blocking(move || (pages::still_clean(&snapshot), snapshot))
                .await
                .map_err(|e| Error::Internal(format!("checking a snapshot stopped: {e}")))?;
        if clean {
            Ok(Served::Snapshot(snapshot))
        } else {
            tracing::warn!(
                render = id,
                "a stored snapshot fails the check; serving its source"
            );
            Ok(Served::Source(source))
        }
    }
}
