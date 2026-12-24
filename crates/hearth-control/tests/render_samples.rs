//! Proof P6's samples (docs/plans/html-render-static-snapshots.md): three
//! pages drawn by a real Chromium through the path publication takes
//! (`renders::page_for`, `hearth_render::draw`, `hearth_render_sanitize`),
//! written out for the console's screenshot spec
//! (`web/console/e2e/static-render.spec.ts`).
//!
//! Ignored: it needs a browser. Run it with
//! `HEARTH_RENDER_CHROMIUM=<chromium or chrome> HEARTH_RENDER_SAMPLES=<dir>
//! cargo test -p hearth-control --test it_tools render_samples:: -- --ignored`.
//! It writes `<name>-<scheme>-<width>.html` and `heights.json` to that
//! directory.
//! Nothing here limits the network: the sample pages make no requests.

use std::collections::BTreeMap;
use std::path::PathBuf;

use hearth_control::renders::{MAX_HEIGHT, MIN_HEIGHT, WIDTHS, page_for, scheme_name};
use hearth_render::{Chromium, Reply, Request, Scheme, draw};

/// A d3 bar chart drawn with a transition, so it only looks finished if
/// virtual time ran its timers.
const CHART: &str = r##"<!doctype html><html><head><style>
.axis text { fill: var(--muted-foreground); font: 12px var(--font-sans); }
.axis path, .axis line { stroke: var(--border); }
h3 { margin: 0 0 8px; font-size: 14px; font-weight: 600; }
</style></head><body>
<h3>Build time by day (minutes)</h3>
<svg id="chart" width="100%" height="260"></svg>
<script src="hearth:d3"></script>
<script>
const data = [["Mon", 12], ["Tue", 9], ["Wed", 14], ["Thu", 21], ["Fri", 11]];
const svg = d3.select("#chart"), w = svg.node().getBoundingClientRect().width, h = 260;
const m = { t: 8, r: 8, b: 24, l: 32 };
const x = d3.scaleBand().domain(data.map(d => d[0])).range([m.l, w - m.r]).padding(0.25);
const y = d3.scaleLinear().domain([0, 24]).range([h - m.b, m.t]);
svg.append("g").attr("class", "axis").attr("transform", `translate(0,${h - m.b})`).call(d3.axisBottom(x));
svg.append("g").attr("class", "axis").attr("transform", `translate(${m.l},0)`).call(d3.axisLeft(y).ticks(4));
svg.selectAll("rect").data(data).join("rect")
  .attr("x", d => x(d[0])).attr("width", x.bandwidth()).attr("y", y(0)).attr("height", 0)
  .attr("rx", 3).attr("fill", "var(--chart-1)")
  .transition().duration(600).attr("y", d => y(d[1])).attr("height", d => y(0) - y(d[1]));
</script></body></html>"##;

/// A dashboard of tiles and a table, CSS only.
const DASHBOARD: &str = r##"<!doctype html><html><head><style>
.tiles { display: grid; grid-template-columns: repeat(auto-fit, minmax(150px, 1fr)); gap: 12px; margin-bottom: 16px; }
.tile { background: var(--card); border: 1px solid var(--border); border-radius: var(--radius); padding: 16px; }
.tile b { display: block; font-size: 22px; } .tile span { color: var(--muted-foreground); font-size: 12px; }
table { width: 100%; border-collapse: collapse; font-variant-numeric: tabular-nums; }
th, td { text-align: left; padding: 6px 8px; border-bottom: 1px solid var(--border); }
th { color: var(--muted-foreground); font-weight: 500; } td.n { text-align: right; }
.bad { color: var(--destructive); } .good { color: var(--success); }
</style></head><body>
<div class="tiles">
  <div class="tile"><b>41</b><span>builds this week</span></div>
  <div class="tile"><b class="good">93%</b><span>passed</span></div>
  <div class="tile"><b class="bad">3</b><span>flaky tests</span></div>
  <div class="tile"><b>13.4 min</b><span>median build</span></div>
</div>
<table><thead><tr><th>Branch</th><th>Builds</th><th class="n">Median</th><th class="n">Failed</th></tr></thead>
<tbody>
<tr><td>slice-2/control-plane</td><td>18</td><td class="n">12.1 min</td><td class="n">1</td></tr>
<tr><td>feat/render-snapshots</td><td>9</td><td class="n">14.8 min</td><td class="n bad">2</td></tr>
<tr><td>feat/subagent-wake</td><td>14</td><td class="n">13.0 min</td><td class="n">0</td></tr>
</tbody></table>
<p><a href="https://example.org/builds">All builds</a> · <details style="display:inline"><summary>Notes</summary>Medians exclude cached builds.</details></p>
</body></html>"##;

/// A diagram in SVG, with markers and text, no script.
const DIAGRAM: &str = r##"<!doctype html><html><head><style>
svg text { font: 13px var(--font-sans); fill: var(--foreground); }
.box { fill: var(--card); stroke: var(--border); } .hot { stroke: var(--accent); stroke-width: 2; }
.edge { stroke: var(--muted-foreground); fill: none; marker-end: url(#arrow); }
</style></head><body>
<svg viewBox="0 0 700 180" width="100%" role="img" aria-label="How a page is shown">
<defs><marker id="arrow" viewBox="0 0 10 10" refX="9" refY="5" markerWidth="7" markerHeight="7" orient="auto-start-reverse">
<path d="M0,0 L10,5 L0,10 z" fill="var(--muted-foreground)"/></marker></defs>
<rect class="box" x="10" y="60" width="140" height="56" rx="10"/><text x="80" y="93" text-anchor="middle">agent's page</text>
<rect class="box hot" x="200" y="60" width="140" height="56" rx="10"/><text x="270" y="86" text-anchor="middle">renderer</text>
<text x="270" y="104" text-anchor="middle" style="fill: var(--muted-foreground); font-size: 11px">no network</text>
<rect class="box" x="390" y="60" width="140" height="56" rx="10"/><text x="460" y="93" text-anchor="middle">sanitizer</text>
<rect class="box" x="580" y="60" width="110" height="56" rx="10"/><text x="635" y="93" text-anchor="middle">reader</text>
<path class="edge" d="M150,88 H196"/><path class="edge" d="M340,88 H386"/><path class="edge" d="M530,88 H576"/>
</svg></body></html>"##;

#[test]
#[ignore = "needs a Chromium: HEARTH_RENDER_CHROMIUM and HEARTH_RENDER_SAMPLES"]
fn draws_the_samples() {
    let out =
        PathBuf::from(std::env::var_os("HEARTH_RENDER_SAMPLES").expect("HEARTH_RENDER_SAMPLES"));
    std::fs::create_dir_all(&out).expect("output dir");
    let chromium = Chromium::from_env();
    let mut heights = BTreeMap::new();
    for (name, html) in [
        ("chart", CHART),
        ("dashboard", DASHBOARD),
        ("diagram", DIAGRAM),
    ] {
        for width in WIDTHS {
            for scheme in [Scheme::Light, Scheme::Dark] {
                let key = format!("{name}-{}-{width}", scheme_name(scheme));
                let page = Request::new(page_for(html, scheme, width), width, vec![scheme])
                    .expect("request");
                let work = out.join(format!("work-{key}"));
                std::fs::create_dir_all(&work).expect("work dir");
                let drawn = match draw(&chromium, &page, &work) {
                    Reply::Drawn(mut d) => d.remove(0),
                    Reply::Error(e) => panic!("{key}: {e}"),
                };
                let _ = std::fs::remove_dir_all(&work);
                let snapshot = hearth_render_sanitize::sanitize(&drawn.dom)
                    .unwrap_or_else(|e| panic!("{key}: {e:?}"))
                    .into_page();
                if name == "chart" {
                    let bars: Vec<&str> = snapshot.split("<rect ").skip(1).collect();
                    assert_eq!(bars.len(), 5, "{key}: five bars");
                    // Thursday's bar, drawn by a 600 ms transition: only full
                    // height if animation frames ran under virtual time.
                    let tall = attribute(bars[3], "height");
                    assert!(tall > 100.0, "{key}: the transition ran to its end: {tall}");
                    // Friday's, the last: inside the width it was drawn at.
                    let right = attribute(bars[4], "x") + attribute(bars[4], "width");
                    assert!(right <= f64::from(width), "{key}: the chart fits: {right}");
                }
                let height = i32::try_from(drawn.height)
                    .unwrap_or(MAX_HEIGHT)
                    .clamp(MIN_HEIGHT, MAX_HEIGHT);
                std::fs::write(out.join(format!("{key}.html")), &snapshot).expect("write snapshot");
                heights.insert(key, height);
            }
        }
    }
    std::fs::write(
        out.join("heights.json"),
        serde_json::to_string_pretty(&heights).expect("json"),
    )
    .expect("write heights");
}

/// A number attribute of the element whose attributes `tag` starts with.
fn attribute(tag: &str, name: &str) -> f64 {
    tag.split(&format!(" {name}=\""))
        .nth(1)
        .or_else(|| tag.strip_prefix(&format!("{name}=\"")))
        .and_then(|v| v.split('"').next())
        .and_then(|v| v.parse().ok())
        .unwrap_or_else(|| panic!("no {name} in {tag:.80}"))
}
