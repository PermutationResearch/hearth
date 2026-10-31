import { QueryClient, QueryClientProvider } from "@tanstack/react-query";
import { cleanup, render, screen } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { useState } from "react";
import { MemoryRouter } from "react-router";
import { afterEach, beforeEach, expect, it, vi } from "vitest";
import { Composer } from "../src/harness/Composer";
import type { Thread } from "../src/types";

const thread: Thread = {
  id: "th1",
  team_id: "t",
  machine_id: "m",
  started_by: "u1",
  title: "ship it",
  model: "chat",
  mode: "auto",
  state: "idle",
  token_budget: null,
  tokens_used: 0,
  created_at_unix: 1_800_000_000,
  updated_at_unix: 1_800_000_000,
  workdir: "/root",
  verify: null,
  last_seq: 0,
  requires_workspace_migration: false,
  requires_verify_review: false,
  team: "acme",
  machine: "dev",
  parent_thread_id: null,
  depth: 0,
  routine_id: null,
  routine_name: null,
  teammate_id: null,
  teammate_handle: null,
  preamble: null,
};

beforeEach(() => {
  vi.stubGlobal("fetch", async () => new Response("[]", { status: 200 }));
});
afterEach(() => {
  cleanup();
  vi.unstubAllGlobals();
});

function Draft({ files }: { files: string[] }) {
  const [text, setText] = useState("");
  return (
    <QueryClientProvider client={new QueryClient({ defaultOptions: { queries: { retry: false } } })}>
      <MemoryRouter>
        <Composer t={thread} text={text} setText={setText} files={files} login="alice"
          onSend={async () => {}} onStop={() => {}} onMode={() => {}} modeBusy={false} />
        <button type="button">Elsewhere</button>
      </MemoryRouter>
    </QueryClientProvider>
  );
}

const message = () => screen.getByRole("textbox", { name: "Message" }) as HTMLTextAreaElement;

it("offers no file mention while the thread has no changed files", () => {
  render(<Draft files={[]} />);
  expect(screen.queryByRole("button", { name: "Mention a changed file" }), "nothing to mention, nothing shown").toBeNull();
  expect(screen.queryByText(/recorded file/i)).toBeNull();
});

it("searches the changed files and puts the chosen path in the message", async () => {
  render(<Draft files={["src/app.ts", "docs/a b.md", "src/app.ts"]} />);
  await userEvent.type(message(), "look at");
  const mention = screen.getByRole("button", { name: "Mention a changed file" });
  expect(mention.textContent, "the button counts each path once").toBe("2");
  await userEvent.click(mention);
  const search = screen.getByRole("searchbox", { name: "Search changed files" });
  expect(document.activeElement, "the search takes focus").toBe(search);
  await userEvent.type(search, "A B");
  expect(screen.queryByRole("button", { name: "src/app.ts" })).toBeNull();
  await userEvent.click(screen.getByRole("button", { name: "docs/a b.md" }));
  expect(message().value).toBe('look at `file:"docs/a b.md"` ');
  expect(screen.queryByRole("dialog", { name: "Changed files" }), "choosing closes the search").toBeNull();
  expect(mention.getAttribute("aria-expanded")).toBe("false");
});

it("takes the first match on Enter", async () => {
  render(<Draft files={["src/app.ts", "src/lib.rs"]} />);
  await userEvent.click(screen.getByRole("button", { name: "Mention a changed file" }));
  await userEvent.type(screen.getByRole("searchbox", { name: "Search changed files" }), "lib{Enter}");
  expect(message().value).toBe('`file:"src/lib.rs"` ');
});

it("closes on Escape, back to the message, and on a click outside", async () => {
  render(<Draft files={["src/app.ts"]} />);
  const mention = screen.getByRole("button", { name: "Mention a changed file" });
  await userEvent.click(mention);
  await userEvent.keyboard("{Escape}");
  expect(screen.queryByRole("dialog", { name: "Changed files" })).toBeNull();
  expect(document.activeElement, "Escape returns to the message").toBe(message());
  await userEvent.click(mention);
  await userEvent.click(screen.getByRole("button", { name: "Elsewhere" }));
  expect(screen.queryByRole("dialog", { name: "Changed files" })).toBeNull();
  expect(message().value, "closing inserts nothing").toBe("");
});
