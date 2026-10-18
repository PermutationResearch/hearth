import { act, cleanup, fireEvent, render, screen } from "@testing-library/react";
import { afterEach, describe, expect, it, vi } from "vitest";
import { HtmlRenderFrame, frameHeight, linkToOpen } from "../src/components/HtmlRenderFrame";

afterEach(() => {
  cleanup();
  vi.restoreAllMocks();
});

describe("a page an agent shows (html_render)", () => {
  it("loads it from Hearth's route into a frame that runs scripts in an opaque origin", () => {
    render(<HtmlRenderFrame id={42} title="Build times" height={320} />);
    const frame = screen.getByTitle("Build times") as HTMLIFrameElement;
    expect(frame.getAttribute("src")).toBe("/api/v1/renders/42");
    expect(frame.getAttribute("sandbox"), "never allow-same-origin").toBe("allow-scripts");
    expect(frame.getAttribute("referrerpolicy")).toBe("no-referrer");
    expect(frame.getAttribute("height"), "as asked until the page says").toBe("320");
  });

  it("fits the page's reported height, from that frame only", () => {
    render(<HtmlRenderFrame id={1} title="Chart" height={600} />);
    const frame = screen.getByTitle("Chart") as HTMLIFrameElement;
    const post = (source: MessageEventSource | null, data: unknown) =>
      act(() => {
        window.dispatchEvent(new MessageEvent("message", { data, source }));
      });
    post(window, { hearth: "render-size", height: 120 });
    expect(frame.getAttribute("height"), "another window is ignored").toBe("600");
    post(frame.contentWindow, { hearth: "something-else", height: 120 });
    expect(frame.getAttribute("height")).toBe("600");
    post(frame.contentWindow, { hearth: "render-size", height: 240.4 });
    expect(frame.getAttribute("height")).toBe("241");
    post(frame.contentWindow, { hearth: "render-size", height: 5000 });
    expect(frame.getAttribute("height"), "never taller than asked").toBe("600");
  });

  it("opens full screen in a dialog, sandboxed the same way", () => {
    render(<HtmlRenderFrame id={7} title="Mockup" height={300} />);
    fireEvent.click(screen.getByRole("button", { name: "Open full screen" }));
    const big = screen.getByTitle("Mockup, full screen");
    expect(big.getAttribute("sandbox")).toBe("allow-scripts");
    expect(big.getAttribute("src")).toBe("/api/v1/renders/7");
  });

  it("keeps the height within 80 to 2000 pixels", () => {
    expect(frameHeight(320, null)).toBe(320);
    expect(frameHeight(320, 10)).toBe(80);
    expect(frameHeight(5000, null)).toBe(2000);
    expect(frameHeight(2000, 1999.2)).toBe(2000);
  });
});

describe("links in a page", () => {
  it("opens only http(s) links, in a new tab", () => {
    expect(linkToOpen({ hearth: "open-link", url: "https://docs.test/a" })).toBe("https://docs.test/a");
    expect(linkToOpen({ hearth: "open-link", url: "http://x.test/" })).toBe("http://x.test/");
    expect(linkToOpen({ hearth: "open-link", url: "javascript:alert(1)" })).toBeNull();
    expect(linkToOpen({ hearth: "open-link", url: "data:text/html,hi" })).toBeNull();
    expect(linkToOpen({ hearth: "render-size", height: 3 })).toBeNull();
    expect(linkToOpen(null)).toBeNull();
  });

  it("opens a link the page hands over, from its own frame only", () => {
    const open = vi.spyOn(window, "open").mockReturnValue(null);
    render(<HtmlRenderFrame id={5} title="Links" height={200} />);
    const frame = screen.getByTitle("Links") as HTMLIFrameElement;
    const post = (source: MessageEventSource | null) =>
      act(() => {
        window.dispatchEvent(new MessageEvent("message", { data: { hearth: "open-link", url: "https://docs.test/x" }, source }));
      });
    post(window);
    expect(open, "not from another window").not.toHaveBeenCalled();
    post(frame.contentWindow);
    expect(open).toHaveBeenCalledWith("https://docs.test/x", "_blank", "noopener,noreferrer");
  });
});
