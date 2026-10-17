//! Pages agents show in a thread (docs/plans/console-c2-chat.md C2-D3), as
//! T3 Code's html_render does: a self-contained document served from this
//! origin into an `<iframe sandbox="allow-scripts">`.
//!
//! The response's own CSP makes the document sandboxed (an opaque origin:
//! no cookies, storage or API) and network-free (`default-src 'none'`): a
//! model-written page may run its scripts but cannot call out. Hearth adds a
//! small script that tells the console the page's height, and the console's
//! colours as CSS variables.

use axum::http::{HeaderMap, HeaderValue, header};

/// The largest page an agent may publish.
pub const MAX_HTML_BYTES: usize = 512 * 1024;
pub const MIN_HEIGHT: i32 = 80;
pub const MAX_HEIGHT: i32 = 2000;

/// The CSP of a served page.
pub const CSP: &str = "sandbox allow-scripts; default-src 'none'; script-src 'unsafe-inline'; \
                       style-src 'unsafe-inline'; img-src data: blob:; font-src data:; \
                       media-src data: blob:; frame-ancestors 'self'";

/// What Hearth puts at the top of every page: its colours (light and dark,
/// following the reader's preference) and the height reporter.
const BOOTSTRAP: &str = r#"<style id="hearth-theme">
:root { color-scheme: light dark;
  --hearth-text: #1c1d1f; --hearth-muted: #5f6368; --hearth-border: #d9d9d6; --hearth-surface: #ffffff;
  --hearth-accent: #b85a17; --hearth-chart-1: #2563eb; --hearth-chart-2: #16a34a; --hearth-chart-3: #d97706;
  --hearth-chart-4: #9333ea; --hearth-chart-5: #dc2626; --hearth-chart-6: #0891b2;
  --hearth-font: -apple-system, BlinkMacSystemFont, "Segoe UI", system-ui, sans-serif;
  --hearth-mono: "SF Mono", ui-monospace, Menlo, Consolas, monospace; }
@media (prefers-color-scheme: dark) { :root {
  --hearth-text: #e6e7e9; --hearth-muted: #9aa0a6; --hearth-border: #2c2f34; --hearth-surface: #1b1d21;
  --hearth-accent: #e8823a; --hearth-chart-1: #60a5fa; --hearth-chart-2: #4ade80; --hearth-chart-3: #fbbf24;
  --hearth-chart-4: #c084fc; --hearth-chart-5: #f87171; --hearth-chart-6: #22d3ee; } }
html, body { background: transparent; color: var(--hearth-text); font-family: var(--hearth-font); margin: 0; }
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
})();</script>
"#;

/// The page with Hearth's bootstrap first in its head (or first of all).
pub fn with_bootstrap(html: &str) -> String {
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
