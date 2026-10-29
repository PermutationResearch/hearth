//! What a snapshot keeps and what it drops, one rule per test.

use hearth_render_sanitize::{sanitize, violations};

/// The body of the served page.
fn body(rendered: &str) -> String {
    let page = sanitize(rendered).expect("sanitized").into_page();
    let start = page.find("<body>").expect("body") + "<body>".len();
    let end = page.rfind("</body>").expect("end of body");
    page[start..end].to_owned()
}

#[test]
fn a_d3_chart_is_kept_as_drawn() {
    // What d3 leaves after drawing a bar chart, with SVG's mixed-case names.
    let chart = r##"<style>.bar { fill: var(--chart-1); }</style><svg viewBox="0 0 200 100" preserveAspectRatio="xMidYMid meet" width="200" height="100"><defs><linearGradient id="g" gradientUnits="userSpaceOnUse"><stop offset="0" stop-color="#fff"></stop></linearGradient><clipPath id="c"><rect width="200" height="100"></rect></clipPath></defs><g transform="translate(10,0)" clip-path="url(#c)"><rect class="bar" x="0" y="20" width="30" height="80" fill="url(#g)"></rect><text x="15" y="15" text-anchor="middle" font-size="10">42</text><use href="#c"></use></g></svg>"##;
    assert_eq!(body(chart), chart);
}

#[test]
fn a_table_and_text_are_kept() {
    let html = r#"<div class="report" data-row="1" aria-label="Q3"><h2>Q3</h2><table><thead><tr><th scope="col">Team</th></tr></thead><tbody><tr><td colspan="2">Ops <strong>up</strong></td></tr></tbody></table><details open=""><summary>More</summary><p>Text</p></details></div>"#;
    assert_eq!(body(html), html);
}

#[test]
fn scripts_and_their_text_are_gone() {
    assert_eq!(
        body("<p>a</p><script>fetch('https://x')</script><p>b</p>"),
        "<p>a</p><p>b</p>"
    );
    assert_eq!(
        body("<svg><script>alert(1)</script><rect></rect></svg>"),
        "<svg><rect></rect></svg>"
    );
    assert_eq!(body("<noscript><p>x</p></noscript>ok"), "ok");
}

#[test]
fn event_handlers_are_gone() {
    assert_eq!(
        body(
            r#"<div onclick="x()" onmouseover="y()">a</div><svg onload="z()"><rect onfocus="w()"></rect></svg>"#
        ),
        "<div>a</div><svg><rect></rect></svg>"
    );
}

#[test]
fn nothing_that_navigates_the_frame_is_kept() {
    // A refresh, a new base for links, and a form that would submit.
    assert_eq!(
        body(
            r#"<meta http-equiv="refresh" content="0;url=https://e.test/?d=1"><base href="https://e.test/"><form action="https://e.test/"><input formaction="https://e.test/"><button>Go</button></form>"#
        ),
        "Go"
    );
}

#[test]
fn frames_objects_and_foreign_content_are_gone() {
    assert_eq!(
        body(
            r#"<iframe srcdoc="<script>x</script>" src="https://e.test/"></iframe><object data="https://e.test/"></object><embed src="https://e.test/">ok"#
        ),
        "ok"
    );
    assert_eq!(
        body(
            r#"<svg><foreignObject><img src="https://e.test/"></foreignObject><rect></rect></svg>"#
        ),
        "<svg><rect></rect></svg>"
    );
    assert_eq!(body("<math><mi>x</mi></math>ok"), "ok");
}

#[test]
fn svg_animation_cannot_rewrite_a_link() {
    let out = body(
        r#"<svg><a href="https://ok.test/"><set attributeName="href" to="javascript:alert(1)"></set><animate attributeName="href" values="javascript:x"></animate><text>t</text></a></svg>"#,
    );
    assert!(
        !out.contains("set") && !out.contains("animate") && !out.contains("javascript"),
        "{out}"
    );
}

#[test]
fn links_open_in_a_new_tab_and_only_to_the_web() {
    assert_eq!(
        body(r#"<a href="https://example.com/x">x</a>"#),
        r#"<a href="https://example.com/x" target="_blank" rel="noopener noreferrer">x</a>"#
    );
    // A target the page chose is replaced.
    assert_eq!(
        body(r#"<a href="http://example.com/" target="_self">x</a>"#),
        r#"<a href="http://example.com/" target="_blank" rel="noopener noreferrer">x</a>"#
    );
    for href in [
        "javascript:alert(1)",
        " JaVaScRiPt:x",
        "data:text/html,x",
        "/api/v1/me",
        "#top",
        "//e.test/",
        "mailto:a@b",
    ] {
        let out = body(&format!(r#"<a href="{href}">x</a>"#));
        assert!(!out.contains("href"), "{href} was kept: {out}");
    }
}

#[test]
fn images_load_only_from_data_urls() {
    let png = "data:image/png;base64,iVBORw0KGgo=";
    assert_eq!(
        body(&format!(r#"<img src="{png}" alt="dot">"#)),
        format!(r#"<img src="{png}" alt="dot">"#)
    );
    assert_eq!(
        body(r#"<img src="https://e.test/p.png" alt="p">"#),
        r#"<img alt="p">"#
    );
    assert_eq!(body(r#"<img srcset="https://e.test/p.png 2x">"#), "<img>");
    assert_eq!(
        body(r#"<svg><image href="https://e.test/p.png"></image></svg>"#),
        "<svg><image></image></svg>"
    );
    assert_eq!(
        body(r#"<svg><use href="https://e.test/s.svg#a"></use></svg>"#),
        "<svg><use></use></svg>"
    );
}

#[test]
fn style_in_svg_cannot_become_markup() {
    // Inside <svg>, <style> holds markup, not raw text. Its text, written
    // back out, must stay escaped, or a browser would read an <img> with a
    // handler.
    let out = body(r#"<svg><style>&lt;img src=x onerror=alert(1)&gt;</style></svg>"#);
    assert_eq!(
        out,
        "<svg><style>&lt;img src=x onerror=alert(1)&gt;</style></svg>"
    );
    // A real <img> there leaves the SVG (it is one of the tags that break
    // out of foreign content) and is cleaned like any other.
    assert_eq!(
        body(r#"<svg><style><img src=x onerror=alert(1)></style></svg>"#),
        "<svg><style></style></svg><img>"
    );
}

#[test]
fn comments_are_gone() {
    assert_eq!(body("a<!-- secret -->b"), "ab");
}

#[test]
fn the_check_finds_what_the_allowlist_would_have_dropped() {
    // The second step on its own, on a page that skipped the first.
    let page = r#"<!doctype html><html><head><meta http-equiv="refresh" content="0"></head><body><p onclick="x">a</p><a href="https://e.test/">b</a><img src="https://e.test/i.png"><script>1</script></body></html>"#;
    assert_eq!(
        violations(page),
        vec![
            "element <meta>".to_owned(),
            "attribute http-equiv on <meta>".to_owned(),
            "attribute content on <meta>".to_owned(),
            "event handler onclick on <p>".to_owned(),
            "a link without target=_blank".to_owned(),
            r#"src="https://e.test/i.png" on <img>"#.to_owned(),
            "element <script>".to_owned(),
        ]
    );
}
