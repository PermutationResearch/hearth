//! Pages agents show in a thread (docs/plans/console-c2-chat.md C2-D3, C2-D7),
//! as T3 Code's html_render does: a self-contained document served from this
//! origin into an `<iframe sandbox="allow-scripts">`.
//!
//! The response's own CSP makes the document sandboxed (an opaque origin:
//! no cookies, storage or API) and network-free (`default-src 'none'`): a
//! model-written page may run its scripts but cannot call out. Hearth adds
//! the console's colours as CSS variables under T3's names, a base
//! stylesheet, and a small script that reports the page's height and hands
//! clicked links to the console. A page that asks for d3 gets Hearth's
//! vendored copy inlined, since it cannot load one from a CDN.

use axum::http::{HeaderMap, HeaderValue, header};

/// The largest page an agent may publish.
pub const MAX_HTML_BYTES: usize = 512 * 1024;
pub const MIN_HEIGHT: i32 = 80;
pub const MAX_HEIGHT: i32 = 2000;

/// The CSP of a served page.
pub const CSP: &str = "sandbox allow-scripts; default-src 'none'; script-src 'unsafe-inline'; \
                       style-src 'unsafe-inline'; img-src data: blob:; font-src data:; \
                       media-src data: blob:; frame-ancestors 'self'";

/// d3 v7.9.0 (ISC), unchanged from npm (assets/d3/README.md).
const D3: &str = include_str!("../assets/d3/d3.v7.9.0.min.js");

/// What a page writes to get d3, in either quote style.
const D3_TAGS: [&str; 2] = [
    r#"<script src="hearth:d3"></script>"#,
    "<script src='hearth:d3'></script>",
];

/// What Hearth puts at the top of every page: the console's colours, light
/// and dark, under the names T3 Code gives its pages (which models already
/// use), the old `--hearth-*` names as aliases, a base stylesheet, then the
/// height reporter and the link hand-off.
const BOOTSTRAP: &str = r##"<style id="hearth-theme">
:root { color-scheme: light dark;
  --background: #ffffff; --foreground: #303035; --muted: #f3f3f5; --muted-foreground: #62626a;
  --card: #ffffff; --card-foreground: #303035; --popover: #ffffff; --popover-foreground: #303035;
  --secondary: #f3f3f5; --secondary-foreground: #303035; --border: rgba(0, 0, 0, 0.12); --input: rgba(0, 0, 0, 0.22);
  --ring: #5b43e8; --primary: #232328; --primary-foreground: #ffffff; --accent: #5b43e8; --accent-foreground: #ffffff;
  --success: #15803d; --warning: #855613; --destructive: #b91c1c; --info: #1d4ed8;
  --code-background: rgba(0, 0, 0, 0.03); --code-foreground: #303035;
  --chart-1: #2a78d6; --chart-2: #eb6834; --chart-3: #1baf7a; --chart-4: #eda100;
  --chart-5: #e87ba4; --chart-6: #008300; --chart-7: #6250d6; --chart-8: #e34948;
  --radius: 10px;
  --font-sans: -apple-system, BlinkMacSystemFont, "Segoe UI", system-ui, sans-serif;
  --font-mono: "SF Mono", SFMono-Regular, Menlo, Consolas, "Liberation Mono", monospace;
  --hearth-text: var(--foreground); --hearth-muted: var(--muted-foreground); --hearth-border: var(--border);
  --hearth-surface: var(--card); --hearth-accent: var(--accent); --hearth-chart-1: var(--chart-1);
  --hearth-chart-2: var(--chart-2); --hearth-chart-3: var(--chart-3); --hearth-chart-4: var(--chart-4);
  --hearth-chart-5: var(--chart-5); --hearth-chart-6: var(--chart-6);
  --hearth-font: var(--font-sans); --hearth-mono: var(--font-mono); }
@media (prefers-color-scheme: dark) { :root {
  --background: #060606; --foreground: #e8e8ea; --muted: #141416; --muted-foreground: #a9a9ae;
  --card: #0e0e0e; --card-foreground: #e8e8ea; --popover: #1b1b1c; --popover-foreground: #e8e8ea;
  --secondary: #141416; --secondary-foreground: #e8e8ea; --border: rgba(255, 255, 255, 0.10); --input: rgba(255, 255, 255, 0.18);
  --ring: #8b7cf6; --primary: #ebebef; --primary-foreground: #000000; --accent: #8b7cf6; --accent-foreground: #000000;
  --success: #34d399; --warning: #facc15; --destructive: #f87171; --info: #60a5fa;
  --code-background: rgba(255, 255, 255, 0.035); --code-foreground: #e8e8ea;
  --chart-1: #3987e5; --chart-2: #d95926; --chart-3: #199e70; --chart-4: #c98500;
  --chart-5: #d55181; --chart-6: #008300; --chart-7: #9085e9; --chart-8: #e66767; } }
html { background: var(--background); color: var(--foreground); font-family: var(--font-sans); font-size: 14px;
  line-height: 1.5; -webkit-font-smoothing: antialiased; -webkit-text-size-adjust: 100%; scrollbar-width: none; }
html::-webkit-scrollbar { display: none; }
body { margin: 0; }
code, kbd, pre, samp { font-family: var(--font-mono); }
:focus-visible { outline: 2px solid var(--ring); outline-offset: -2px; }
</style>
<script>(function () {
  var last = 0;
  function report() {
    // The content's height, not the frame's: the root's scrollHeight is
    // never less than the frame, so the frame could never shrink to fit.
    var d = document.documentElement, b = document.body;
    var h = Math.ceil(Math.max(d.getBoundingClientRect().height, b ? b.scrollHeight : 0));
    if (h !== last) { last = h; parent.postMessage({ hearth: "render-size", height: h }, "*"); }
  }
  addEventListener("load", report);
  addEventListener("DOMContentLoaded", report);
  if (window.ResizeObserver) {
    var ro = new ResizeObserver(report);
    ro.observe(document.documentElement);
    addEventListener("DOMContentLoaded", function () { if (document.body) ro.observe(document.body); });
  }
  setTimeout(report, 50);
  // A link the reader clicks opens in a new tab of their browser; the page
  // itself never navigates away from the thread.
  document.addEventListener("click", function (e) {
    var a = e.isTrusted && e.target && e.target.closest ? e.target.closest("a[href]") : null, u;
    if (!a) return;
    try { u = new URL(a.getAttribute("href"), document.baseURI); } catch (x) { return; }
    if (u.href.split("#")[0] === location.href.split("#")[0]) return;
    e.preventDefault();
    if (/^https?:$/.test(u.protocol)) parent.postMessage({ hearth: "open-link", url: u.href }, "*");
  }, true);
})();</script>
"##;

/// The page with Hearth's bootstrap first in its head (or first of all), and
/// d3 inlined where it asks for it.
pub fn with_bootstrap(html: &str) -> String {
    let html = with_d3(html);
    let lower = html.to_ascii_lowercase();
    match lower.find("<head") {
        Some(at) => match lower[at..].find('>') {
            Some(close) => {
                let cut = at + close + 1;
                format!("{}{BOOTSTRAP}{}", &html[..cut], &html[cut..])
            }
            None => format!("{BOOTSTRAP}{html}"),
        },
        None => format!("{BOOTSTRAP}{html}"),
    }
}

/// Each `<script src="hearth:d3"></script>` replaced by the vendored d3. Any
/// other `src` is left as written, and the page's CSP blocks it.
fn with_d3(html: &str) -> String {
    let mut out = html.to_owned();
    for tag in D3_TAGS {
        if out.contains(tag) {
            out = out.replace(tag, &format!("<script>{D3}</script>"));
        }
    }
    out
}

/// Response headers for a served page.
pub fn headers(headers: &mut HeaderMap) {
    headers.insert(
        header::CONTENT_TYPE,
        HeaderValue::from_static("text/html; charset=utf-8"),
    );
    headers.insert(
        header::CONTENT_SECURITY_POLICY,
        HeaderValue::from_static(CSP),
    );
    headers.insert(
        header::X_CONTENT_TYPE_OPTIONS,
        HeaderValue::from_static("nosniff"),
    );
    headers.insert(
        header::REFERRER_POLICY,
        HeaderValue::from_static("no-referrer"),
    );
    // A render never changes.
    headers.insert(
        header::CACHE_CONTROL,
        HeaderValue::from_static("private, max-age=86400, immutable"),
    );
}
