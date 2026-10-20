import { cleanup, fireEvent, render, screen } from "@testing-library/react";
import { afterEach, describe, expect, it } from "vitest";
import { AgentText } from "../src/components/AgentText";

afterEach(cleanup);

/** Let the browser "draw" every picture waiting to be shown (jsdom loads no
 * images by itself). */
function drawAll(container: HTMLElement) {
  for (const img of container.querySelectorAll("img[hidden]")) fireEvent.load(img);
}

const fence = "```";

describe("an agent's reply", () => {
  it("draws an SVG block as an image named by its title, and shows other code as code", () => {
    const { container } = render(
      <AgentText
        text={`The layout:\n${fence}svg\n<svg viewBox="0 0 10 10"><title>Two boxes</title><rect width="4" height="4"/></svg>\n${fence}\nRun it with:\n${fence}sh\nmake run\n${fence}`}
      />,
    );
    drawAll(container);
    const img = screen.getByRole("img", { name: "Two boxes" }) as HTMLImageElement;
    expect(img.src.startsWith("data:image/svg+xml;charset=utf-8,")).toBe(true);
    expect(decodeURIComponent(img.src.split(",")[1])).toContain("<rect");
    expect(container.querySelector('pre[data-lang="sh"]')?.textContent).toBe("make run");
    expect(screen.getByText("The layout:")).toBeTruthy();
  });

  it("draws what has been written so far while the reply streams", () => {
    const { container } = render(
      <AgentText text={`${fence}svg\n<svg viewBox="0 0 10 10"><g><circle r="2"/><rect wid`} streaming />,
    );
    expect(screen.getByText("Drawing…"), "nothing shown until the browser has drawn it").toBeTruthy();
    drawAll(container);
    const img = screen.getByRole("img", { name: "A drawing by the agent" }) as HTMLImageElement;
    expect(decodeURIComponent(img.src.split(",")[1])).toBe(
      '<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 10 10"><g><circle r="2"/></g></svg>',
    );
    expect(screen.getByText(/Drawing as it is written/)).toBeTruthy();
  });

  it("never puts a reply's SVG into the page itself, so its scripts cannot run", () => {
    const { container } = render(
      <AgentText
        text={`${fence}svg\n<svg onload="alert(1)"><script>alert(2)</script><a href="https://evil.test"><rect/></a></svg>\n${fence}`}
      />,
    );
    // The only inline SVGs are Hearth's own icons, never the reply's.
    const inline = [...container.querySelectorAll("svg")];
    expect(inline.every((s) => s.classList.contains("lucide") && s.getAttribute("aria-hidden") === "true"), "no reply SVG inline").toBe(true);
    expect(container.querySelector("[onload]"), "no handler from the reply").toBeNull();
    expect(container.querySelector("script")).toBeNull();
    expect(container.querySelector("a")).toBeNull();
    drawAll(container);
    expect(screen.getByRole("img")).toBeTruthy();
  });

  it("swaps in a new version only once it is drawn, and skips one that cannot be", () => {
    const first = `${fence}svg\n<svg viewBox="0 0 10 10"><rect width="2"/>`;
    const { container, rerender } = render(<AgentText text={first} streaming />);
    drawAll(container);
    const drawn = (screen.getByRole("img") as HTMLImageElement).src;
    rerender(<AgentText text={`${first}<circle r="1"/>`} streaming />);
    expect((screen.getByRole("img") as HTMLImageElement).src, "still the drawn one while the next loads").toBe(drawn);
    const next = container.querySelector("img[hidden]") as HTMLImageElement;
    expect(next.src).not.toBe(drawn);
    fireEvent.error(next);
    expect((screen.getByRole("img") as HTMLImageElement).src, "the broken one is skipped").toBe(drawn);
    expect(container.querySelector("img[hidden]")).toBeNull();
    rerender(<AgentText text={`${first}<circle r="1"/><circle r="2"/>`} streaming />);
    drawAll(container);
    expect((screen.getByRole("img") as HTMLImageElement).src).toContain("circle%20r%3D%222%22");
  });

  it("shows nothing until there is something to see", () => {
    const { container } = render(<AgentText text={`${fence}svg\n<svg viewBox="0 0 10 10"><title>Soon</title>`} streaming />);
    expect(screen.getByText("Drawing…")).toBeTruthy();
    expect(container.querySelector("img"), "the empty root is not drawn").toBeNull();
  });

  it("shows an SVG it cannot draw as its source", () => {
    render(<AgentText text={`${fence}svg\n<svg viewBox="0 0\n${fence}`} />);
    expect(screen.getByText("This SVG could not be drawn.")).toBeTruthy();
    expect(screen.queryByRole("img")).toBeNull();
  });
});


it("retains an extreme numeric reply as a readable table without a chart", () => {
  const huge = `17${"0".repeat(307)}`;
  render(<AgentText text={`| Run | Value |\n| --- | --- |\n| first | 0 |\n| second | 1 |\n| third | ${huge} |\n| fourth | 2 |`} />);
  expect(screen.getByRole("table").textContent).toContain(huge);
  expect(screen.queryByRole("figure")).toBeNull();
  expect(screen.queryByRole("img")).toBeNull();
});
