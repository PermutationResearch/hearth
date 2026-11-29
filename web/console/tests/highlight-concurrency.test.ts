import { expect, it, vi } from "vitest";

const setup = vi.hoisted(() => {
  let resolveHighlighter!: (value: unknown) => void;
  const highlighter = new Promise((resolve) => { resolveHighlighter = resolve; });
  return { highlighter, resolveHighlighter, grammarStarted: vi.fn() };
});

vi.mock("shiki/core", () => ({ createHighlighterCore: () => setup.highlighter }));
vi.mock("shiki/engine/javascript", () => ({ createJavaScriptRegexEngine: () => ({}) }));
vi.mock("shiki/langs/rust.mjs", () => {
  setup.grammarStarted();
  return { default: { name: "rust" } };
});

import { highlightNow } from "../src/highlightCore";

it("loads the requested grammar while the highlighter starts", async () => {
  const highlighting = highlightNow("let n = 1;", "rust");
  try {
    await vi.waitFor(() => expect(setup.grammarStarted).toHaveBeenCalledOnce(), { timeout: 2000 });
  } finally {
    setup.resolveHighlighter({
      getLoadedLanguages: () => [],
      loadLanguage: async () => {},
      codeToTokensWithThemes: () => [[{ content: "let n = 1;", variants: {} }]],
    });
  }
  expect(await highlighting).toEqual([[{ t: "let n = 1;" }]]);
});
