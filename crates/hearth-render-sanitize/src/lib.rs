//! A rendered `html_render` page made safe to show as a still page
//! (docs/plans/html-render-static-snapshots.md, section 3).
//!
//! The agent's scripts ran once, in a renderer with no network. What the
//! reader is served is the DOM they left, through an allowlist: no script,
//! nothing that navigates the frame, and nothing that loads anything but a
//! `data:` URL. Links open in a new tab.
//!
//! The result exists only if every step passes:
//!
//! 1. [ammonia] keeps the allowed elements and attributes and drops the rest.
//! 2. That cleaning is repeated until a pass changes nothing ([`PASSES`]).
//! 3. The page that will be served is parsed again, as a browser would parse
//!    it, and every element, attribute and URL in it is checked. A page that
//!    fails is refused, never served: the check guards against the allowlist
//!    being wrong, and against parses that differ between the steps.

use std::borrow::Cow;
use std::cell::RefCell;
use std::collections::HashSet;
use std::rc::Rc;

use ammonia::{Builder, UrlRelative};
use html5ever::interface::{ElementFlags, NodeOrText, QuirksMode, TreeSink};
use html5ever::tendril::{StrTendril, TendrilSink};
use html5ever::{Attribute, ExpandedName, ParseOpts, QualName, parse_document};

/// Which allowlist made a snapshot; stored beside it.
pub const POLICY: &str = "static-v1";

/// HTML elements kept.
const HTML_TAGS: &[&str] = &[
    "a",
    "abbr",
    "address",
    "article",
    "aside",
    "b",
    "bdi",
    "bdo",
    "blockquote",
    "br",
    "caption",
    "cite",
    "code",
    "col",
    "colgroup",
    "data",
    "dd",
    "del",
    "details",
    "dfn",
    "div",
    "dl",
    "dt",
    "em",
    "figcaption",
    "figure",
    "footer",
    "h1",
    "h2",
    "h3",
    "h4",
    "h5",
    "h6",
    "header",
    "hgroup",
    "hr",
    "i",
    "img",
    "ins",
    "kbd",
    "li",
    "main",
    "mark",
    "meter",
    "nav",
    "ol",
    "p",
    "pre",
    "progress",
    "q",
    "rp",
    "rt",
    "ruby",
    "s",
    "samp",
    "section",
    "small",
    "span",
    "strong",
    "style",
    "sub",
    "summary",
    "sup",
    "table",
    "tbody",
    "td",
    "tfoot",
    "th",
    "thead",
    "time",
    "title",
    "tr",
    "u",
    "ul",
    "var",
    "wbr",
];

/// SVG elements kept: shapes, text, paint servers, clipping, masking and
/// filters. Not `foreignObject` (HTML inside SVG), `script`, the animation
/// elements (they can rewrite attributes such as `href`) or `feImage`.
const SVG_TAGS: &[&str] = &[
    "svg",
    "g",
    "defs",
    "symbol",
    "use",
    "desc",
    "path",
    "rect",
    "circle",
    "ellipse",
    "line",
    "polyline",
    "polygon",
    "text",
    "tspan",
    "textPath",
    "marker",
    "linearGradient",
    "radialGradient",
    "stop",
    "pattern",
    "clipPath",
    "mask",
    "filter",
    "feBlend",
    "feColorMatrix",
    "feComponentTransfer",
    "feComposite",
    "feDropShadow",
    "feFlood",
    "feFuncA",
    "feFuncB",
    "feFuncG",
    "feFuncR",
    "feGaussianBlur",
    "feMerge",
    "feMergeNode",
    "feMorphology",
    "feOffset",
    "image",
];

/// Elements removed with everything inside them, rather than unwrapped.
const DROPPED_WITH_CONTENT: &[&str] = &[
    "script",
    "noscript",
    "template",
    "iframe",
    "frame",
    "frameset",
    "noframes",
    "object",
    "embed",
    "noembed",
    "xmp",
    "plaintext",
    "textarea",
    "select",
    "foreignObject",
    "math",
];

/// Attributes kept on any element. `href` and `src` are kept here and
/// filtered by value in [`url_allowed`].
const ATTRIBUTES: &[&str] = &[
    // HTML
    "id",
    "class",
    "style",
    "title",
    "lang",
    "dir",
    "role",
    "width",
    "height",
    "alt",
    "colspan",
    "rowspan",
    "scope",
    "headers",
    "span",
    "start",
    "reversed",
    "value",
    "min",
    "max",
    "low",
    "high",
    "optimum",
    "datetime",
    "cite",
    "open",
    "abbr",
    "href",
    "src",
    // SVG geometry and text
    "x",
    "y",
    "x1",
    "x2",
    "y1",
    "y2",
    "cx",
    "cy",
    "r",
    "rx",
    "ry",
    "d",
    "points",
    "dx",
    "dy",
    "rotate",
    "textLength",
    "lengthAdjust",
    "startOffset",
    "method",
    "spacing",
    "side",
    "path",
    "viewBox",
    "preserveAspectRatio",
    "transform",
    // SVG presentation
    "fill",
    "fill-opacity",
    "fill-rule",
    "stroke",
    "stroke-width",
    "stroke-opacity",
    "stroke-dasharray",
    "stroke-dashoffset",
    "stroke-linecap",
    "stroke-linejoin",
    "stroke-miterlimit",
    "opacity",
    "font-family",
    "font-size",
    "font-weight",
    "font-style",
    "text-anchor",
    "dominant-baseline",
    "alignment-baseline",
    "baseline-shift",
    "letter-spacing",
    "word-spacing",
    "text-decoration",
    "visibility",
    "display",
    "color",
    "clip-path",
    "clip-rule",
    "mask",
    "filter",
    "shape-rendering",
    "text-rendering",
    "paint-order",
    "vector-effect",
    "overflow",
    "marker-start",
    "marker-mid",
    "marker-end",
    // Paint servers, markers, clips, masks and filters
    "offset",
    "stop-color",
    "stop-opacity",
    "gradientUnits",
    "gradientTransform",
    "spreadMethod",
    "fx",
    "fy",
    "fr",
    "patternUnits",
    "patternContentUnits",
    "patternTransform",
    "markerWidth",
    "markerHeight",
    "markerUnits",
    "refX",
    "refY",
    "orient",
    "clipPathUnits",
    "maskUnits",
    "maskContentUnits",
    "filterUnits",
    "primitiveUnits",
    "in",
    "in2",
    "result",
    "stdDeviation",
    "mode",
    "operator",
    "k1",
    "k2",
    "k3",
    "k4",
    "values",
    "type",
    "flood-color",
    "flood-opacity",
    "tableValues",
    "slope",
    "intercept",
    "amplitude",
    "exponent",
    "radius",
];

/// A page that passed both steps: the only form a snapshot is stored or
/// served in.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Snapshot {
    page: String,
}

impl Snapshot {
    /// The document to serve, as served: `<!doctype html>` and the kept
    /// content in its body.
    pub fn page(&self) -> &str {
        &self.page
    }

    /// Consume the snapshot and return its complete sanitized document.
    pub fn into_page(self) -> String {
        self.page
    }
}

/// Why a page was refused.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Refused {
    /// What the second step found after the first: each entry names one
    /// element, attribute or URL.
    Unsafe(Vec<String>),
    /// Cleaning it again kept changing it (see [`PASSES`]).
    Unsettled,
}

impl std::fmt::Display for Refused {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Unsafe(found) => write!(f, "the sanitized page still had: {}", found.join("; ")),
            Self::Unsettled => write!(f, "the page changed each time it was cleaned again"),
        }
    }
}

impl std::error::Error for Refused {}

/// How many times a page is cleaned, at most, before it must stop changing.
///
/// A DOM built by script can hold trees no parser would build (an `<a>`
/// inside an `<a>`, a `<div>` inside a `<p>`). Written out and read back,
/// such a tree takes another shape, so one pass is not always stable. Pages
/// are cleaned until a pass changes nothing; the snapshot is that fixed
/// point, so cleaning a served page again gives the same page.
pub const PASSES: usize = 4;

/// A rendered page (Chromium's DOM after the page's scripts ran) as a
/// snapshot, or refused.
pub fn sanitize(rendered: &str) -> Result<Snapshot, Refused> {
    let builder = builder();
    let mut kept = builder.clean(rendered).to_string();
    let mut settled = false;
    for _ in 1..PASSES {
        let again = builder.clean(&kept).to_string();
        if again == kept {
            settled = true;
            break;
        }
        kept = again;
    }
    if !settled {
        return Err(Refused::Unsettled);
    }
    let page = format!("<!doctype html><html><head></head><body>{kept}</body></html>");
    let found = violations(&page);
    if found.is_empty() {
        Ok(Snapshot { page })
    } else {
        Err(Refused::Unsafe(found))
    }
}

fn builder() -> Builder<'static> {
    let mut b = Builder::empty();
    b.tags(HTML_TAGS.iter().chain(SVG_TAGS).copied().collect())
        .clean_content_tags(DROPPED_WITH_CONTENT.iter().copied().collect())
        .generic_attributes(ATTRIBUTES.iter().copied().collect())
        .generic_attribute_prefixes(["aria-", "data-"].into_iter().collect())
        .url_schemes(["http", "https", "data"].into_iter().collect())
        // `#id` references (`<use href="#mark">`) are relative; the filter
        // below decides which relative URLs stay.
        .url_relative(UrlRelative::PassThrough)
        .attribute_filter(|element, attribute, value| {
            if matches!(attribute, "href" | "src") && !url_allowed(element, attribute, value) {
                None
            } else {
                Some(value.into())
            }
        })
        .set_tag_attribute_value("a", "target", "_blank")
        .link_rel(Some("noopener noreferrer"))
        .strip_comments(true);
    b
}

/// The URLs a snapshot may hold: links to web pages, references to an
/// element of the same SVG, and images only as `data:` (so nothing loads
/// from anywhere).
fn url_allowed(element: &str, attribute: &str, value: &str) -> bool {
    let v = value.trim_start().to_ascii_lowercase();
    match (element, attribute) {
        ("a", "href") => v.starts_with("https://") || v.starts_with("http://"),
        ("use", "href") => v.starts_with('#'),
        ("img" | "image", "src" | "href") => v.starts_with("data:image/"),
        _ => false,
    }
}

/// What a served page holds that a snapshot must not, as a browser parses
/// it. Empty for a safe page. It uses the same lists of elements, attributes
/// and URLs as the first step, but none of ammonia's code: an element or
/// attribute ammonia let through by mistake, or one that only appears when
/// the output is parsed again, is found here.
///
/// Every element the parser creates is checked, in the order it creates
/// them, including any it later moves or drops: stricter than the final
/// tree, and it needs no DOM.
pub fn violations(page: &str) -> Vec<String> {
    let created = parse_document(Recorder::default(), ParseOpts::default())
        .from_utf8()
        .one(page.as_bytes());
    let allowed: HashSet<&str> = HTML_TAGS
        .iter()
        .chain(SVG_TAGS)
        .chain(&["html", "head", "body"])
        .copied()
        .collect();
    let attributes: HashSet<&str> = ATTRIBUTES.iter().copied().collect();
    let mut found = Vec::new();
    for node in &created {
        let Some(name) = &node.name else { continue };
        check(
            &name.local,
            &node.attrs.borrow(),
            &allowed,
            &attributes,
            &mut found,
        );
    }
    found
}

fn check(
    element: &str,
    attrs: &[Attribute],
    allowed: &HashSet<&str>,
    attributes: &HashSet<&str>,
    found: &mut Vec<String>,
) {
    if !allowed.contains(element) {
        found.push(format!("element <{element}>"));
    }
    for a in attrs {
        let attribute = &*a.name.local;
        let value = &*a.value;
        let known = attributes.contains(attribute)
            || attribute.starts_with("aria-")
            || attribute.starts_with("data-")
            || (element == "a" && matches!(attribute, "target" | "rel"));
        if attribute.to_ascii_lowercase().starts_with("on") {
            found.push(format!("event handler {attribute} on <{element}>"));
        } else if !known {
            found.push(format!("attribute {attribute} on <{element}>"));
        } else if matches!(attribute, "href" | "src") && !url_allowed(element, attribute, value) {
            found.push(format!("{attribute}={value:?} on <{element}>"));
        }
    }
    if element == "a" && attrs.iter().any(|a| &*a.name.local == "href") {
        let blank = attrs
            .iter()
            .any(|a| &*a.name.local == "target" && &*a.value == "_blank");
        if !blank {
            found.push("a link without target=_blank".to_owned());
        }
    }
}

/// A node as the parser made it: an element's name and attributes, or
/// nothing for the document, comments and other nodes.
#[derive(Debug, Default)]
struct Node {
    name: Option<QualName>,
    attrs: RefCell<Vec<Attribute>>,
}

/// A tree sink that records the nodes the parser creates and builds no
/// tree. The parser keeps its own stack of open elements; all it asks the
/// sink is an element's name and whether it is a MathML integration point.
#[derive(Default)]
struct Recorder {
    created: RefCell<Vec<Rc<Node>>>,
}

impl Recorder {
    fn node(&self, name: Option<QualName>, attrs: Vec<Attribute>) -> Rc<Node> {
        let node = Rc::new(Node {
            name,
            attrs: RefCell::new(attrs),
        });
        self.created.borrow_mut().push(node.clone());
        node
    }
}

impl TreeSink for Recorder {
    type Handle = Rc<Node>;
    type Output = Vec<Rc<Node>>;
    type ElemName<'a> = ExpandedName<'a>;

    fn finish(self) -> Self::Output {
        self.created.into_inner()
    }

    fn parse_error(&self, _msg: Cow<'static, str>) {}

    fn get_document(&self) -> Rc<Node> {
        self.node(None, Vec::new())
    }

    fn elem_name<'a>(&'a self, target: &'a Rc<Node>) -> ExpandedName<'a> {
        target
            .name
            .as_ref()
            .expect("the parser asks only for elements' names")
            .expanded()
    }

    fn create_element(
        &self,
        name: QualName,
        attrs: Vec<Attribute>,
        _flags: ElementFlags,
    ) -> Rc<Node> {
        self.node(Some(name), attrs)
    }

    fn create_comment(&self, _text: StrTendril) -> Rc<Node> {
        self.node(None, Vec::new())
    }

    fn create_pi(&self, _target: StrTendril, _data: StrTendril) -> Rc<Node> {
        self.node(None, Vec::new())
    }

    fn append(&self, _parent: &Rc<Node>, _child: NodeOrText<Rc<Node>>) {}

    fn append_based_on_parent_node(
        &self,
        _element: &Rc<Node>,
        _prev: &Rc<Node>,
        _child: NodeOrText<Rc<Node>>,
    ) {
    }

    fn append_doctype_to_document(
        &self,
        _name: StrTendril,
        _public_id: StrTendril,
        _system_id: StrTendril,
    ) {
    }

    fn get_template_contents(&self, _target: &Rc<Node>) -> Rc<Node> {
        self.node(None, Vec::new())
    }

    fn same_node(&self, x: &Rc<Node>, y: &Rc<Node>) -> bool {
        Rc::ptr_eq(x, y)
    }

    fn set_quirks_mode(&self, _mode: QuirksMode) {}

    fn append_before_sibling(&self, _sibling: &Rc<Node>, _new_node: NodeOrText<Rc<Node>>) {}

    /// A second `<html>` or `<body>` tag adds its attributes to the first.
    fn add_attrs_if_missing(&self, target: &Rc<Node>, attrs: Vec<Attribute>) {
        let mut existing = target.attrs.borrow_mut();
        for a in attrs {
            if !existing.iter().any(|e| e.name == a.name) {
                existing.push(a);
            }
        }
    }

    fn remove_from_parent(&self, _target: &Rc<Node>) {}

    fn reparent_children(&self, _node: &Rc<Node>, _new_parent: &Rc<Node>) {}

    fn is_mathml_annotation_xml_integration_point(&self, handle: &Rc<Node>) -> bool {
        handle.attrs.borrow().iter().any(|a| {
            &*a.name.local == "encoding"
                && (a.value.eq_ignore_ascii_case("text/html")
                    || a.value.eq_ignore_ascii_case("application/xhtml+xml"))
        })
    }
}
