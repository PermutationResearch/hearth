//! Properties of the sanitizer over generated pages (plan proof P2).
//!
//! Pages are built from pieces known to trouble HTML sanitizers: scripts and
//! handlers in mixed case, entity-encoded URLs, frames, forms, refreshes,
//! SVG and MathML namespace switches, raw-text elements, comments and
//! CDATA. Two properties, for every page:
//!
//! - it is never refused: the allowlist alone leaves nothing the
//!   independent check (`violations`, which re-parses the served page)
//!   finds;
//! - sanitizing the served page again changes nothing.

use hearth_render_sanitize::{sanitize, violations};
use proptest::prelude::*;

const PIECES: &[&str] = &[
    "<script>alert(1)</script>",
    "<ScRiPt>x</sCrIpT>",
    "<script",
    "</script>",
    "<svg>",
    "</svg>",
    "<math>",
    "</math>",
    "<mtext>",
    "<mglyph>",
    "<annotation-xml encoding=\"text/html\">",
    "<style>",
    "</style>",
    "<title>",
    "</title>",
    "<noscript>",
    "</noscript>",
    "<textarea>",
    "</textarea>",
    "<xmp>",
    "<template>",
    "<table>",
    "<td>",
    "<p title=\"</noscript><img src=x onerror=alert(1)>\">",
    "<img src=x onerror=alert(1)>",
    "<IMG SRC=\"jav&#x09;ascript:alert(1)\">",
    "<img src=\"data:image/png;base64,AA==\">",
    "<a href=\"javascript:alert(1)\">",
    "<a href=\" &#106;avascript:x\">",
    "<a href=\"https://ok.test/\">",
    "<a href=\"//e.test/\">",
    "</a>",
    "<svg><a xlink:href=\"javascript:x\">",
    "<use href=\"https://e.test/x.svg#a\">",
    "<use href=\"#a\">",
    "<image href=\"https://e.test/i.png\">",
    "<set attributeName=\"href\" to=\"javascript:x\">",
    "<animate attributeName=\"xlink:href\" values=\"javascript:x\">",
    "<foreignObject>",
    "</foreignObject>",
    "<meta http-equiv=\"refresh\" content=\"0;url=https://e.test/\">",
    "<base href=\"https://e.test/\">",
    "<link rel=\"stylesheet\" href=\"https://e.test/s.css\">",
    "<iframe srcdoc=\"<script>x</script>\">",
    "<object data=\"https://e.test/\">",
    "<embed src=\"https://e.test/\">",
    "<form action=\"https://e.test/\">",
    "<input formaction=\"https://e.test/\" autofocus onfocus=x>",
    "<button formaction=\"https://e.test/\">",
    "<div onclick=x OnMouseOver=y>",
    "<rect fill=\"url(#g)\" onload=x>",
    "<details open ontoggle=x>",
    "<!--",
    "-->",
    "<![CDATA[",
    "]]>",
    "&lt;script&gt;",
    "&amp;",
    "<",
    ">",
    "\"",
    "'",
    "text",
    "\n",
];

fn page() -> impl Strategy<Value = String> {
    prop::collection::vec(prop::sample::select(PIECES), 0..40).prop_map(|p| p.concat())
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(4096))]

    #[test]
    fn a_generated_page_is_never_refused(page in page()) {
        let snapshot = sanitize(&page);
        prop_assert!(snapshot.is_ok(), "{:?}", snapshot.err());
    }

    #[test]
    fn sanitizing_twice_changes_nothing(page in page()) {
        let once = sanitize(&page).expect("sanitized");
        let twice = sanitize(once.page()).expect("sanitized again");
        prop_assert_eq!(twice.page(), once.page());
    }

    #[test]
    fn any_text_is_never_refused(page in ".{0,300}") {
        let snapshot = sanitize(&page);
        prop_assert!(snapshot.is_ok(), "{:?}", snapshot.err());
        prop_assert!(violations(snapshot.expect("sanitized").page()).is_empty());
    }
}
