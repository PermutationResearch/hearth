//! Pages agents show with `html_render`, as static snapshots
//! (docs/plans/html-render-static-snapshots.md).
//!
//! A page is drawn once, when it is published, by the renderer
//! (`hearth-render@.service`, which has no network), in the light and the
//! dark scheme. What its scripts left is cleaned into a snapshot
//! (`hearth-render-sanitize`) and stored. The reader is served that
//! snapshot, under a CSP that allows no script, and never the page itself.
//! Pages published before snapshots existed are served as inert plain
//! text.

use std::path::PathBuf;
use std::time::Duration;

use axum::http::{HeaderMap, HeaderValue, header};
use hearth_render::{Reply, Request, Scheme};
use hearth_render_sanitize::Refused;

/// The largest page an agent may publish.
pub const MAX_HTML_BYTES: usize = 512 * 1024;
pub const MIN_HEIGHT: i32 = 80;
pub const MAX_HEIGHT: i32 = 2000;

/// The largest snapshot kept for one scheme: drawn SVG is larger than the
/// script that drew it.
pub const MAX_SNAPSHOT_BYTES: usize = 2 * 1024 * 1024;

/// The widths a page is drawn at, in CSS pixels: the reply column on a
/// desktop, and a phone's (a 360 px screen less its 16 px gutters is 328).
/// A frame narrower than the desktop width shows the phone drawing.
pub const WIDTHS: [u32; 2] = [728, 320];

/// The CSP of a page served as source.
pub const CSP: &str = "sandbox; default-src 'none'; frame-ancestors 'self'";

/// The CSP of a snapshot: no script, nothing loaded but `data:` images and
/// fonts, and links may open a new tab outside the sandbox.
pub const STATIC_CSP: &str = "sandbox allow-popups allow-popups-to-escape-sandbox; \
default-src 'none'; script-src 'none'; style-src 'unsafe-inline'; img-src data:; \
font-src data:; frame-ancestors 'self'";

/// d3 v7.9.0 (ISC), unchanged from npm (assets/d3/README.md).
const D3: &str = include_str!("../assets/d3/d3.v7.9.0.min.js");

/// What a page writes to get d3, in either quote style.
const D3_TAGS: [&str; 2] = [
    r#"<script src="hearth:d3"></script>"#,
    "<script src='hearth:d3'></script>",
];

/// The console's colours for one scheme, under the names T3 Code gives its
/// pages (which models already use), the old `--hearth-*` names as
/// aliases, and a base stylesheet. Each scheme gets only its own colours:
/// the snapshot is shown in the scheme it was drawn in, whatever the
/// reader's browser prefers.
macro_rules! theme {
    ($scheme:literal, $colours:literal) => {
        concat!(
            "<style id=\"hearth-theme\">\n:root { color-scheme: ",
            $scheme,
            ";\n",
            $colours,
            r#"
  --radius: 10px;
  --font-sans: -apple-system, BlinkMacSystemFont, "Segoe UI", system-ui, sans-serif;
  --font-mono: "SF Mono", SFMono-Regular, Menlo, Consolas, "Liberation Mono", monospace;
  --hearth-text: var(--foreground); --hearth-muted: var(--muted-foreground); --hearth-border: var(--border);
  --hearth-surface: var(--card); --hearth-accent: var(--accent); --hearth-chart-1: var(--chart-1);
  --hearth-chart-2: var(--chart-2); --hearth-chart-3: var(--chart-3); --hearth-chart-4: var(--chart-4);
  --hearth-chart-5: var(--chart-5); --hearth-chart-6: var(--chart-6);
  --hearth-font: var(--font-sans); --hearth-mono: var(--font-mono); }
html { background: var(--background); color: var(--foreground); font-family: var(--font-sans); font-size: 14px;
  line-height: 1.5; -webkit-font-smoothing: antialiased; -webkit-text-size-adjust: 100%; scrollbar-width: none; }
html::-webkit-scrollbar { display: none; }
body { margin: 0; }
code, kbd, pre, samp { font-family: var(--font-mono); }
a { color: var(--foreground); text-decoration: underline; text-decoration-color: var(--input); text-underline-offset: 2px; }
a:hover { text-decoration-color: var(--muted-foreground); }
:focus-visible { outline: 2px solid var(--ring); outline-offset: -2px; }
</style>
"#
        )
    };
}

const LIGHT: &str = theme!(
    "light",
    r#"  --background: #ffffff; --foreground: #303035; --muted: #f3f3f5; --muted-foreground: #62626a;
  --card: #ffffff; --card-foreground: #303035; --popover: #ffffff; --popover-foreground: #303035;
  --secondary: #f3f3f5; --secondary-foreground: #303035; --border: rgba(0, 0, 0, 0.12); --input: rgba(0, 0, 0, 0.22);
  --ring: #5b43e8; --primary: #232328; --primary-foreground: #ffffff; --accent: #5b43e8; --accent-foreground: #ffffff;
  --success: #15803d; --warning: #855613; --destructive: #b91c1c; --info: #1d4ed8;
  --code-background: rgba(0, 0, 0, 0.03); --code-foreground: #303035;
  --chart-1: #2a78d6; --chart-2: #eb6834; --chart-3: #1baf7a; --chart-4: #eda100;
  --chart-5: #e87ba4; --chart-6: #008300; --chart-7: #6250d6; --chart-8: #e34948;"#
);

const DARK: &str = theme!(
    "dark",
    r#"  --background: #060606; --foreground: #e8e8ea; --muted: #141416; --muted-foreground: #a9a9ae;
  --card: #0e0e0e; --card-foreground: #e8e8ea; --popover: #1b1b1c; --popover-foreground: #e8e8ea;
  --secondary: #141416; --secondary-foreground: #e8e8ea; --border: rgba(255, 255, 255, 0.10); --input: rgba(255, 255, 255, 0.18);
  --ring: #8b7cf6; --primary: #ebebef; --primary-foreground: #000000; --accent: #8b7cf6; --accent-foreground: #000000;
  --success: #34d399; --warning: #facc15; --destructive: #f87171; --info: #60a5fa;
  --code-background: rgba(255, 255, 255, 0.035); --code-foreground: #e8e8ea;
  --chart-1: #3987e5; --chart-2: #d95926; --chart-3: #199e70; --chart-4: #c98500;
  --chart-5: #d55181; --chart-6: #008300; --chart-7: #9085e9; --chart-8: #e66767;"#
);

/// Animation frames on timers, before any of the page's scripts. The
/// renderer runs a page under virtual time, which fires timers but not
/// animation frames, so a d3 transition (or any `requestAnimationFrame`
/// loop) would be caught at its first frame. On timers it runs to its end
/// within the budget. The snapshot keeps no script, this one included.
const FRAMES_ON_TIMERS: &str = r#"<script>(function () {
  window.requestAnimationFrame = function (f) { return setTimeout(function () { f(performance.now()); }, 16); };
  window.cancelAnimationFrame = function (id) { clearTimeout(id); };
})();</script>
"#;

/// The page as the renderer draws it in `scheme` at `width`: that scheme's
/// theme, the page's width and animation frames on timers first in its head
/// (or first of all), and d3 inlined where it asks for it.
///
/// The width is set on the page itself, not left to the window: headless
/// Chrome 156 on macOS lays out no narrower than 500 px whatever
/// `--window-size` asks, so a phone drawing came out 470 px wide. Content
/// sized from its container lays out at `width` either way.
pub fn page_for(html: &str, scheme: Scheme, width: u32) -> String {
    let theme = match scheme {
        Scheme::Light => LIGHT,
        Scheme::Dark => DARK,
    };
    let theme = format!(
        "{theme}<style id=\"hearth-width\">html {{ width: {width}px; }}</style>\n{FRAMES_ON_TIMERS}"
    );
    let html = with_d3(html);
    let lower = html.to_ascii_lowercase();
    match lower.find("<head") {
        Some(at) => match lower[at..].find('>') {
            Some(close) => {
                let cut = at + close + 1;
                format!("{}{theme}{}", &html[..cut], &html[cut..])
            }
            None => format!("{theme}{html}"),
        },
        None => format!("{theme}{html}"),
    }
}

/// Each `<script src="hearth:d3"></script>` replaced by the vendored d3. Any
/// other `src` is left as written; the renderer has no network to load it.
fn with_d3(html: &str) -> String {
    let mut out = html.to_owned();
    for tag in D3_TAGS {
        if out.contains(tag) {
            out = out.replace(tag, &format!("<script>{D3}</script>"));
        }
    }
    out
}

/// Where the renderer listens (`hearth-render.socket`), and how long one
/// drawing may take.
#[derive(Clone, Debug)]
pub struct Renderer {
    pub socket: PathBuf,
    pub timeout: Duration,
}

/// A page as the reader sees it in one scheme.
#[derive(Clone, Debug)]
pub struct Shot {
    pub scheme: Scheme,
    /// One of [`WIDTHS`].
    pub width: i32,
    /// The cleaned snapshot, a whole document.
    pub html: String,
    /// Its height in CSS pixels, within [`MIN_HEIGHT`]..=[`MAX_HEIGHT`].
    pub height: i32,
}

/// The scheme's name in the database and in URLs.
pub fn scheme_name(scheme: Scheme) -> &'static str {
    match scheme {
        Scheme::Light => "light",
        Scheme::Dark => "dark",
    }
}

/// Draw `html` in both schemes at each of [`WIDTHS`] and clean each
/// drawing. Any failure is the reason, for the agent; nothing is kept. Two
/// drawings at a time: the renderer takes four connections, so two pages
/// can be drawn at once.
pub async fn draw(renderer: &Renderer, html: &str) -> Result<Vec<Shot>, String> {
    let mut shots = Vec::with_capacity(2 * WIDTHS.len());
    for width in WIDTHS {
        let (light, dark) = tokio::join!(
            draw_one(renderer, html, Scheme::Light, width),
            draw_one(renderer, html, Scheme::Dark, width)
        );
        shots.push(light?);
        shots.push(dark?);
    }
    Ok(shots)
}

async fn draw_one(
    renderer: &Renderer,
    html: &str,
    scheme: Scheme,
    width: u32,
) -> Result<Shot, String> {
    let request = Request::new(page_for(html, scheme, width), width, vec![scheme])?;
    let (socket, timeout) = (renderer.socket.clone(), renderer.timeout);
    let reply =
        tokio::task::spawn_blocking(move || hearth_render::request(&socket, &request, timeout))
            .await
            .map_err(|e| format!("the renderer client stopped: {e}"))?
            .map_err(|e| format!("the renderer did not answer: {e}"))?;
    let drawn = match reply {
        Reply::Drawn(mut drawn) if drawn.len() == 1 && drawn[0].scheme == scheme => drawn.remove(0),
        Reply::Drawn(_) => return Err("the renderer answered for another scheme".into()),
        Reply::Error(reason) => return Err(reason),
    };
    let measured = i32::try_from(drawn.height).unwrap_or(MAX_HEIGHT);
    let cleaned = tokio::task::spawn_blocking(move || hearth_render_sanitize::sanitize(&drawn.dom))
        .await
        .map_err(|e| format!("cleaning the drawn page stopped: {e}"))?;
    let html = match cleaned {
        Ok(snapshot) => snapshot.into_page(),
        Err(Refused::Unsafe(found)) => {
            return Err(format!(
                "the drawn page kept what a still page may not: {}",
                found.join("; ")
            ));
        }
        Err(Refused::Unsettled) => {
            return Err("the drawn page changed each time it was cleaned".into());
        }
    };
    if html.len() > MAX_SNAPSHOT_BYTES {
        return Err(format!(
            "the drawn page is {} bytes; a still page holds at most {MAX_SNAPSHOT_BYTES}",
            html.len()
        ));
    }
    Ok(Shot {
        scheme,
        width: i32::try_from(width).map_err(|e| e.to_string())?,
        html,
        height: measured.clamp(MIN_HEIGHT, MAX_HEIGHT),
    })
}

/// What a reader is served for a page.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Served {
    /// Its snapshot, as HTML.
    Snapshot(String),
    /// What the agent wrote, as text: a page from before snapshots, or one
    /// whose stored snapshot no longer passes the check.
    Source(String),
}

/// Whether a stored snapshot is still one the sanitizer would let out. A
/// snapshot is checked again each time it is served, so a row changed
/// after publication (by hand, or by a redaction cutting through markup)
/// is never served as HTML.
pub fn still_clean(snapshot: &str) -> bool {
    hearth_render_sanitize::violations(snapshot).is_empty()
}

/// Response headers for a page served as source.
pub fn headers(headers: &mut HeaderMap) {
    headers.insert(
        header::CONTENT_TYPE,
        HeaderValue::from_static("text/plain; charset=utf-8"),
    );
    headers.insert(
        header::CONTENT_SECURITY_POLICY,
        HeaderValue::from_static(CSP),
    );
    common_headers(headers);
}

/// Response headers for a snapshot.
pub fn static_headers(headers: &mut HeaderMap) {
    headers.insert(
        header::CONTENT_TYPE,
        HeaderValue::from_static("text/html; charset=utf-8"),
    );
    headers.insert(
        header::CONTENT_SECURITY_POLICY,
        HeaderValue::from_static(STATIC_CSP),
    );
    common_headers(headers);
}

fn common_headers(headers: &mut HeaderMap) {
    headers.insert(
        header::X_CONTENT_TYPE_OPTIONS,
        HeaderValue::from_static("nosniff"),
    );
    headers.insert(
        header::REFERRER_POLICY,
        HeaderValue::from_static("no-referrer"),
    );
    // Content is immutable, but authorization and the signed-in person can change.
    headers.insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
}
