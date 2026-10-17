import { cleanup, render, screen, waitFor } from "@testing-library/react";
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
