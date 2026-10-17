import { cleanup, fireEvent, render, screen, waitFor } from "@testing-library/react";
import { afterEach, describe, expect, it } from "vitest";
import { AgentText } from "../src/components/AgentText";
import { completeLines } from "../src/mermaid";

afterEach(cleanup);

const fence = "```";
const FLOW = "flowchart LR\n  A[Build] --> B{Tests pass?}\n  B -->|yes| C[Ship]\n  B -->|no| D[Fix]";

/** Wait for Pele's render, then let the browser "draw" it (jsdom loads no
 * images by itself). */
async function drawn(container: HTMLElement, name: string): Promise<HTMLElement> {
  await waitFor(() => expect(container.querySelector("img[hidden]")).not.toBeNull());
  for (const img of container.querySelectorAll("img[hidden]")) fireEvent.load(img);
  return screen.getByRole("img", { name });
}

function svgOf(img: HTMLElement): string {
  return decodeURIComponent((img as HTMLImageElement).src.split(",")[1]);
}

describe("Mermaid diagrams (Pele)", () => {
  it("draws a finished diagram as an image", async () => {
    const { container } = render(<AgentText text={`The pipeline:\n${fence}mermaid\n${FLOW}\n${fence}`} />);
    const img = await drawn(container, "A flowchart by the agent");
    const svg = svgOf(img);
    expect(svg).toContain("pele-flowchart");
    expect(svg).toContain("Ship");
    expect(svg).not.toContain("<script");
  });

  it("grows a line at a time while the reply streams", async () => {
    // The last line is still being written: it is left out until it ends.
    const { container } = render(
      <AgentText text={`${fence}mermaid\nflowchart LR\n  A[Build] --> B[Test]\n  B --> C[Shi`} streaming />,
    );
    const img = await drawn(container, "A flowchart by the agent");
    expect(svgOf(img)).toContain("Test");
    expect(svgOf(img)).not.toContain("Shi");
    expect(screen.getByText(/Drawing as it is written/)).toBeTruthy();
  });

  it("shows a finished diagram it cannot draw as its source, with Pele's reason", async () => {
    render(<AgentText text={`${fence}mermaid\nnot a diagram at all\n${fence}`} />);
    expect(await screen.findByText(/This diagram could not be drawn:/)).toBeTruthy();
    expect(screen.queryByRole("img")).toBeNull();
  });

  it("keeps whole lines only while streaming", () => {
    expect(completeLines("a\nb\nc", false)).toBe("a\nb");
    expect(completeLines("a", false)).toBe("");
    expect(completeLines("a\nb\nc", true)).toBe("a\nb\nc");
  });
});
