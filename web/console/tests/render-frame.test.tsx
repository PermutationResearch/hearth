import { act, cleanup, fireEvent, render, screen } from "@testing-library/react";
import { afterEach, describe, expect, it, vi } from "vitest";
import { HtmlRenderFrame, STATIC_SANDBOX, drawnWidth, frameHeight } from "../src/components/HtmlRenderFrame";

afterEach(() => { cleanup(); vi.restoreAllMocks(); });

describe("historical HTML source", () => {
  it("uses the inert policy URL and grants no sandbox capabilities", () => {
    render(<HtmlRenderFrame id={42} title="Build times" height={320} />);
    const frame = screen.getByTitle("Build times") as HTMLIFrameElement;
    expect(frame.getAttribute("src")).toBe("/api/v1/renders/42?policy=inert-v1");
    expect(frame.getAttribute("sandbox"), "scripts, same-origin and navigation stay disabled").toBe("");
    expect(frame.getAttribute("referrerpolicy")).toBe("no-referrer");
    expect(frame.getAttribute("height")).toBe("320");
    expect(screen.getByText(/Historical HTML source/)).toBeTruthy();
  });

  it("does not accept old frame messages that open links or change its height", () => {
    const open = vi.spyOn(window, "open").mockReturnValue(null);
    render(<HtmlRenderFrame id={1} title="Source" height={600} />);
    const frame = screen.getByTitle("Source") as HTMLIFrameElement;
    act(() => {
      window.dispatchEvent(new MessageEvent("message", { source: frame.contentWindow, data: { hearth: "open-link", url: "https://example.test/" } }));
      window.dispatchEvent(new MessageEvent("message", { source: frame.contentWindow, data: { hearth: "render-size", height: 120 } }));
    });
    expect(open).not.toHaveBeenCalled();
    expect(frame.getAttribute("height")).toBe("600");
  });

  it("keeps the full-screen source under the same inert policy", () => {
    render(<HtmlRenderFrame id={7} title="Mockup" height={300} />);
    fireEvent.click(screen.getByRole("button", { name: "Open full screen" }));
    const big = screen.getByTitle("Mockup, full screen");
    expect(big.getAttribute("sandbox")).toBe("");
    expect(big.getAttribute("src")).toBe("/api/v1/renders/7?policy=inert-v1");
  });

  it("keeps source frames within 80 to 2000 pixels", () => {
    expect(frameHeight(320)).toBe(320);
    expect(frameHeight(10)).toBe(80);
    expect(frameHeight(5000)).toBe(2000);
  });
});

/** A matchMedia (the test DOM has none) whose dark-scheme answer the test
 * sets and changes. */
function scheme(dark: boolean) {
  const listeners = new Set<() => void>();
  const list = {
    get matches() { return dark; },
    addEventListener: (_: string, f: () => void) => listeners.add(f),
    removeEventListener: (_: string, f: () => void) => listeners.delete(f),
  };
  Object.defineProperty(window, "matchMedia", { value: () => list, configurable: true, writable: true });
  return (next: boolean) => { dark = next; act(() => listeners.forEach((f) => f())); };
}

/** Every element measures `width` pixels wide. */
function frameWidth(width: number) {
  vi.spyOn(HTMLElement.prototype, "getBoundingClientRect").mockReturnValue({ width } as DOMRect);
}

const SIZES = [
  { scheme: "light" as const, width: 728, height: 300 },
  { scheme: "dark" as const, width: 728, height: 340 },
  { scheme: "light" as const, width: 320, height: 500 },
  { scheme: "dark" as const, width: 320, height: 540 },
];

describe("static snapshots", () => {
  afterEach(() => { Reflect.deleteProperty(window, "matchMedia"); });

  it("shows the snapshot of the reader's scheme, may only open links in a new tab, and takes its drawn height", () => {
    const set = scheme(false);
    frameWidth(760);
    render(<HtmlRenderFrame id={42} title="Build times" height={340} isStatic sizes={SIZES} />);
    const frame = screen.getByTitle("Build times") as HTMLIFrameElement;
    expect(frame.getAttribute("src")).toBe("/api/v1/renders/42?policy=static-v1&scheme=light&width=728");
    expect(frame.getAttribute("sandbox"), "no scripts, no same-origin, no self-navigation").toBe(STATIC_SANDBOX);
    expect(STATIC_SANDBOX.split(" ").sort()).toEqual(["allow-popups", "allow-popups-to-escape-sandbox"]);
    expect(frame.getAttribute("height")).toBe("300");
    expect(screen.queryByText(/Historical HTML source/)).toBeNull();

    set(true);
    expect(frame.getAttribute("src"), "the frame follows the reader's scheme").toBe("/api/v1/renders/42?policy=static-v1&scheme=dark&width=728");
    expect(frame.getAttribute("height")).toBe("340");

    fireEvent.click(screen.getByRole("button", { name: "Open full screen" }));
    const big = screen.getByTitle("Build times, full screen");
    expect(big.getAttribute("sandbox")).toBe(STATIC_SANDBOX);
    expect(big.getAttribute("src")).toBe("/api/v1/renders/42?policy=static-v1&scheme=dark&width=728");
  });

  it("shows the phone drawing in a frame narrower than the desktop's", () => {
    scheme(false);
    frameWidth(343);
    render(<HtmlRenderFrame id={42} title="Build times" height={340} isStatic sizes={SIZES} />);
    const frame = screen.getByTitle("Build times") as HTMLIFrameElement;
    expect(frame.getAttribute("src"), "the drawing that fits a phone").toBe("/api/v1/renders/42?policy=static-v1&scheme=light&width=320");
    expect(frame.getAttribute("height"), "its own height, taller as it reflowed").toBe("500");
  });

  it("chooses the widest drawing that fits, the narrowest when none does, the desktop's before measuring", () => {
    expect(drawnWidth(0, [728, 320])).toBe(728);
    expect(drawnWidth(1200, [728, 320])).toBe(728);
    expect(drawnWidth(728, [728, 320])).toBe(728);
    expect(drawnWidth(727, [728, 320])).toBe(320);
    expect(drawnWidth(300, [728, 320])).toBe(320);
    expect(drawnWidth(500, [])).toBe(728);
  });

  it("falls back to the page's height when a drawing's is missing", () => {
    scheme(true);
    render(<HtmlRenderFrame id={3} title="Q3" height={5000} isStatic />);
    expect((screen.getByTitle("Q3") as HTMLIFrameElement).getAttribute("height")).toBe("2000");
  });
});
