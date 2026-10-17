import { describe, expect, it } from "vitest";
import { MAX_SVG_BYTES, drawable, isSvg, segments, svgTitle } from "../src/visuals";

const NS = 'xmlns="http://www.w3.org/2000/svg"';

const CHART = `<svg viewBox="0 0 120 80" xmlns="http://www.w3.org/2000/svg">
  <title>Build time by day</title>
  <!-- bars -->
  <g fill="#4a7" stroke="#222" data-note="a > b">
    <rect x="10" y="40" width="20" height="40"/>
    <rect x="40" y="20" width="20" height="60"/>
  </g>
  <text x="10" y="10">Mon &amp; Tue</text>
</svg>`;

function parses(svg: string): boolean {
  const doc = new DOMParser().parseFromString(svg, "image/svg+xml");
  return doc.getElementsByTagName("parsererror").length === 0 && doc.documentElement.nodeName === "svg";
}

describe("segments", () => {
  it("splits a reply into text and fenced blocks, and knows a block still being written", () => {
    const reply = "Here is the chart:\n```svg\n<svg></svg>\n```\nAnd the code:\n```rust\nfn main() {";
    expect(segments(reply)).toEqual([
      { kind: "text", text: "Here is the chart:" },
      { kind: "code", lang: "svg", code: "<svg></svg>", closed: true },
      { kind: "text", text: "And the code:" },
      { kind: "code", lang: "rust", code: "fn main() {", closed: false },
    ]);
  });

  it("treats an xml block that is an svg as a picture", () => {
    const [xml] = segments("```xml\n<svg viewBox='0 0 1 1'/>\n```");
    expect(isSvg(xml)).toBe(true);
    const [other] = segments("```xml\n<config/>\n```");
    expect(isSvg(other)).toBe(false);
  });
});

describe("drawing while it streams", () => {
  it("closes what is open at the last complete tag", () => {
    expect(drawable("<svg viewBox='0 0 10 10'><rect x='1'")).toBe(`<svg ${NS} viewBox='0 0 10 10'></svg>`);
    expect(drawable("<svg><g><circle r='2'/><rect")).toBe(`<svg ${NS}><g><circle r='2'/></g></svg>`);
    expect(drawable("<svg><text>Hel")).toBe(`<svg ${NS}><text>Hel</text></svg>`);
    expect(drawable("<svg><text>a &am")).toBe(`<svg ${NS}><text>a </text></svg>`);
    expect(drawable("<svg><!-- a note")).toBe(`<svg ${NS}></svg>`);
  });

  it("waits for the opening tag, and leaves non-pictures alone", () => {
    expect(drawable("<sv")).toBeNull();
    expect(drawable("<svg viewBox='0 0")).toBeNull();
    expect(drawable("hello")).toBeNull();
    expect(drawable(`<svg>${"x".repeat(MAX_SVG_BYTES)}</svg>`)).toBeNull();
  });

  it("stops at the end of the picture and keeps a namespace it already has", () => {
    expect(drawable(`<svg ${NS}><rect/></svg>\nmore text <b>`)).toBe(`<svg ${NS}><rect/></svg>`);
  });

  it("gives a well-formed picture at every point of the stream", () => {
    let drawn = 0;
    for (let n = 0; n <= CHART.length; n++) {
      const svg = drawable(CHART.slice(0, n));
      if (svg == null) continue;
      drawn += 1;
      expect(parses(svg), `prefix of ${n} characters gave:\n${svg}`).toBe(true);
    }
    const opened = CHART.indexOf(">") + 1;
    expect(drawn, "every prefix from the end of the opening tag on").toBe(CHART.length - opened + 1);
    expect(drawable(CHART)).toBe(CHART);
  });

  it("uses the picture's own title as its text alternative", () => {
    expect(svgTitle(CHART)).toBe("Build time by day");
    expect(svgTitle("<svg/>")).toBeNull();
  });
});
