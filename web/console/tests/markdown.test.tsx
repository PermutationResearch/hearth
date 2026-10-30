import { cleanup, fireEvent, render, screen, waitFor, within } from "@testing-library/react";
import { afterEach, describe, expect, it, vi } from "vitest";
import { AgentText } from "../src/components/AgentText";
import { HIGHLIGHT_TIMEOUT_MS, highlight } from "../src/highlight";

afterEach(() => {
  cleanup();
  vi.unstubAllGlobals();
  vi.useRealTimers();
});

const fence = "```";

describe("a reply in Markdown", () => {
  it("renders GitHub's Markdown: lists, emphasis, task lists and a table that scrolls", () => {
    const { container } = render(
      <AgentText
        text={"## Result\n\n- **two** files\n- `cargo test` passes\n- [x] done\n\n| file | lines |\n|---|---|\n| a.rs | 12 |\n"}
      />,
    );
    expect(screen.getByRole("heading", { name: "Result" })).toBeTruthy();
    expect(container.querySelector("strong")?.textContent).toBe("two");
    expect(container.querySelector("li code")?.textContent).toBe("cargo test");
    expect((container.querySelector('input[type="checkbox"]') as HTMLInputElement).checked).toBe(true);
    const table = screen.getByRole("region", { name: "Table" });
    expect(table.getAttribute("tabindex"), "a keyboard can scroll it").toBe("0");
    expect(table.querySelector("td")?.textContent).toBe("a.rs");
  });

  it("shows raw HTML as the text it is, never as elements", () => {
    const { container } = render(<AgentText text={'Hi <img src="https://x.test/p.png" onerror="alert(1)"> there\n\n<div class="x">block</div>'} />);
    expect(container.querySelector("img")).toBeNull();
    expect(container.querySelector("div.x")).toBeNull();
    expect(container.textContent).toContain('<img src="https://x.test/p.png" onerror="alert(1)">');
    expect(container.textContent).toContain('<div class="x">block</div>');
  });

  it("opens links in a new tab without a referrer, and shows images as links", () => {
    const { container } = render(<AgentText text={"See [the docs](https://docs.test/a) and ![a chart](https://x.test/c.png)"} />);
    const docs = screen.getByRole("link", { name: "the docs" });
    expect(docs.getAttribute("target")).toBe("_blank");
    expect(docs.getAttribute("rel")).toBe("noreferrer noopener");
    expect(container.querySelector("img"), "not loaded").toBeNull();
    expect(screen.getByRole("link", { name: "Image: a chart" }).getAttribute("href")).toBe("https://x.test/c.png");
  });

  it("drops links that would run script", () => {
    render(<AgentText text={"[click](javascript:alert(1))"} />);
    expect(screen.getByText("click").closest("a")?.getAttribute("href") ?? "").not.toContain("javascript");
  });

  it("highlights code with Shiki, a colour per theme on each token", async () => {
    const { container } = render(<AgentText text={`${fence}rust\nfn main() { let x = 1; }\n${fence}`} />);
    const pre = container.querySelector('pre[data-lang="rust"]') as HTMLElement;
    expect(pre.textContent, "plain until highlighted").toBe("fn main() { let x = 1; }");
    await waitFor(() => expect(pre.querySelector("span")).not.toBeNull(), { timeout: 5000 });
    expect(pre.textContent, "the same text").toBe("fn main() { let x = 1; }");
    const keyword = [...pre.querySelectorAll("span")].find((s) => s.textContent === "fn") as HTMLElement;
    expect(keyword.style.getPropertyValue("--l")).toMatch(/^#[0-9a-f]{6}/i);
    expect(keyword.style.getPropertyValue("--d")).toMatch(/^#[0-9a-f]{6}/i);
    expect(keyword.style.getPropertyValue("--l")).not.toBe(keyword.style.getPropertyValue("--d"));
    expect(screen.getByRole("button", { name: "Copy the rust code" })).toBeTruthy();
  });

  it("leaves a language it does not know as plain text", async () => {
    const { container } = render(<AgentText text={`${fence}cobol\nDISPLAY 'HI'.\n${fence}`} />);
    expect(await highlight("DISPLAY 'HI'.", "cobol")).toBeNull();
    expect(container.querySelector('pre[data-lang="cobol"] span')).toBeNull();
  });
});

describe("highlighting off the page's thread", () => {
  it("stops a worker that takes too long, and leaves the block plain", async () => {
    vi.useFakeTimers();
    const terminated: number[] = [];
    // A worker that never answers, standing for a grammar that backtracks.
    class Stuck {
      static made = 0;
      onmessage: unknown = null;
      constructor() {
        Stuck.made += 1;
      }
      postMessage() {}
      terminate() {
        terminated.push(Stuck.made);
      }
    }
    vi.stubGlobal("Worker", Stuck);
    const pending = highlight("const a = 1;", "ts");
    await vi.advanceTimersByTimeAsync(HIGHLIGHT_TIMEOUT_MS - 1);
    expect(terminated, "still waiting").toEqual([]);
    await vi.advanceTimersByTimeAsync(1);
    expect(await pending).toBeNull();
    expect(terminated).toEqual([1]);
  });
});

describe("charts under numeric tables", () => {
  const screenshot = [
    "| | 0.7.0 cold | 0.7.1 warm |",
    "|---|---|---|",
    "| Wall time | 7m 48s | 5m 14s |",
    "| CPU time (user) | 10,176s | 5,131s |",
    "| Build units | 935 | 40 |",
    "| Avg threads busy (of 40) | 22.6 | 16.8 |",
    "| Peak memory (one process) | 8.9 GB | 9.1 GB |",
    "| tern binary | 809 MB | 810 MB |",
  ].join("\n");

  it("draws the change chart under the table, from its cells", () => {
    const { container } = render(<AgentText text={`The cache saved a third.\n\n${screenshot}\n`} />);
    const chart = screen.getByRole("img", { name: "Change from 0.7.0 cold to 0.7.1 warm, by row, on a log scale" });
    expect(container.querySelector(".md-table + .table-chart"), "right under its table").not.toBeNull();
    const text = chart.textContent ?? "";
    for (const label of ["−33%", "−50%", "23× less", "−26%", "+2%", "same", "7m 48s → 5m 14s", "÷10", "1×"]) {
      expect(text, label).toContain(label);
    }
    expect(chart.querySelectorAll("path.c1"), "one bar per row").toHaveLength(6);
    expect(text, "no empty side for a +2% change").not.toContain("×10");
    expect(chart.querySelector("path title")?.textContent).toBe("Wall time: 7m 48s → 5m 14s (−33%)");
  });

  it("puts each unit on its own plot, with a legend for two or more series", () => {
    render(
      <AgentText
        text={"| Model | p50 | p99 | Cost |\n|---|---|---|---|\n| Gemini 3 Flash | 120 ms | 410 ms | $0.30 |\n| Grok Code Fast | 95 ms | 380 ms | $0.20 |\n| Kimi K2 | 210 ms | 1.2 s | $0.60 |\n"}
      />,
    );
    expect(screen.getByRole("img", { name: "Bar chart of p50, p99 by row" })).toBeTruthy();
    const cost = screen.getByRole("img", { name: "Bar chart of Cost by row" });
    expect(screen.getAllByRole("listitem").map((li) => li.textContent)).toEqual(["p50", "p99"]);
    expect(within(cost).getByText("$0.60"), "the value at the bar's tip").toBeTruthy();
  });

  it("leaves a table of text alone", () => {
    const { container } = render(<AgentText text={"| File | Owner |\n|---|---|\n| a.rs | ann |\n| b.rs | bo |\n| c.rs | cy |\n"} />);
    expect(container.querySelector(".table-chart")).toBeNull();
    expect(screen.getByRole("region", { name: "Table" })).toBeTruthy();
  });
});

describe("a picture in a card", () => {
  it("names its kind, and shows its source and copies it", async () => {
    const { container } = render(
      <AgentText text={`${fence}svg\n<svg viewBox="0 0 10 10"><title>Box</title><rect width="4" height="4"/></svg>\n${fence}`} />,
    );
    for (const img of container.querySelectorAll("img[hidden]")) fireEvent.load(img);
    const card = container.querySelector("figure.picture-card") as HTMLElement;
    expect(card.querySelector(".picture-kind")?.textContent).toBe("svg");
    fireEvent.click(screen.getByRole("button", { name: "Source" }));
    expect(screen.getByLabelText("SVG source").textContent).toContain("<rect");
    expect(screen.getByRole("button", { name: "Picture" })).toBeTruthy();
    expect(screen.getByRole("button", { name: "Copy the SVG source" })).toBeTruthy();
  });

  it("is only ever an image, so its script cannot run and its links cannot load", () => {
    const hostile =
      '<svg viewBox="0 0 10 10" onload="alert(1)"><script>fetch("https://x.test/s")</script>' +
      '<image href="https://x.test/p.png" width="4" height="4"/><rect width="4" height="4"/></svg>';
    const { container } = render(<AgentText text={`${fence}svg\n${hostile}\n${fence}`} />);
    for (const img of container.querySelectorAll("img[hidden]")) fireEvent.load(img);
    const card = container.querySelector("figure.picture-card") as HTMLElement;
    const shown = card.querySelector(".picture-body img:not([hidden])") as HTMLImageElement | null;
    expect(card.querySelector("svg:not([aria-hidden])"), "no SVG in the page's own DOM").toBeNull();
    expect(card.querySelector("script, image, [onload]"), "none of the picture's markup is live").toBeNull();
    expect(shown?.getAttribute("src")?.startsWith("data:image/svg+xml"), "drawn as a data: image").toBe(true);
  });
});
