import type { HighlighterCore } from "shiki/core";
import { createHighlighterCore } from "shiki/core";
import { createJavaScriptRegexEngine } from "shiki/engine/javascript";
import { type Language, language } from "./languages";

/**
 * Code to coloured tokens with Shiki (https://shiki.style, MIT), as T3 Code
 * highlights its chat (docs/plans/console-c2-chat.md C2-D2). Its JavaScript
 * regex engine, not the WebAssembly one: the console's CSP has no
 * 'wasm-unsafe-eval'. Runs in a worker (highlight.ts), which is stopped if
 * a grammar backtracks for too long.
 *
 * Tokens come back as data, never as HTML: the page draws them as spans with
 * colours set through the CSSOM, which `style-src 'self'` allows.
 */

/** One token: its text, its colour in each theme, and Shiki's font style
 * bits (1 italic, 2 bold, 4 underline). */
export type Token = { t: string; l?: string; d?: string; s?: number };
export type Lines = Token[][];

/** The GitHub themes made for AA contrast, light and dark. */
const THEMES = { light: "github-light-default", dark: "github-dark-default" } as const;

/** Each language's grammar, loaded the first time a block in it appears. */
const GRAMMARS: Record<Language, () => Promise<unknown>> = {
  bash: () => import("shiki/langs/bash.mjs"),
  c: () => import("shiki/langs/c.mjs"),
  cpp: () => import("shiki/langs/cpp.mjs"),
  css: () => import("shiki/langs/css.mjs"),
  diff: () => import("shiki/langs/diff.mjs"),
  dockerfile: () => import("shiki/langs/dockerfile.mjs"),
  go: () => import("shiki/langs/go.mjs"),
  html: () => import("shiki/langs/html.mjs"),
  java: () => import("shiki/langs/java.mjs"),
  javascript: () => import("shiki/langs/javascript.mjs"),
  json: () => import("shiki/langs/json.mjs"),
  jsx: () => import("shiki/langs/jsx.mjs"),
  markdown: () => import("shiki/langs/markdown.mjs"),
  nix: () => import("shiki/langs/nix.mjs"),
  python: () => import("shiki/langs/python.mjs"),
  rust: () => import("shiki/langs/rust.mjs"),
  sql: () => import("shiki/langs/sql.mjs"),
  toml: () => import("shiki/langs/toml.mjs"),
  tsx: () => import("shiki/langs/tsx.mjs"),
  typescript: () => import("shiki/langs/typescript.mjs"),
  yaml: () => import("shiki/langs/yaml.mjs"),
};

let highlighter: Promise<HighlighterCore> | null = null;

function start(): Promise<HighlighterCore> {
  highlighter ??= createHighlighterCore({
    themes: [import("shiki/themes/github-light-default.mjs"), import("shiki/themes/github-dark-default.mjs")],
    langs: [],
    // A grammar the engine cannot translate is skipped, not fatal.
    engine: createJavaScriptRegexEngine({ forgiving: true }),
  });
  return highlighter;
}

/** Highlight now, on this thread. Null for a language Hearth does not know. */
export async function highlightNow(code: string, lang: string): Promise<Lines | null> {
  const name = language(lang);
  if (!name) return null;
  const [h, mod] = await Promise.all([
    start(),
    GRAMMARS[name]() as Promise<{ default: Parameters<HighlighterCore["loadLanguage"]>[0] }>,
  ]);
  if (!h.getLoadedLanguages().includes(name)) {
    await h.loadLanguage(mod.default);
  }
  const lines = h.codeToTokensWithThemes(code, { lang: name, themes: THEMES });
  return lines.map((line) =>
    line.map((token) => {
      const light = token.variants.light;
      const dark = token.variants.dark;
      const out: Token = { t: token.content };
      if (light?.color) out.l = light.color;
      if (dark?.color) out.d = dark.color;
      const style = light?.fontStyle ?? dark?.fontStyle ?? 0;
      if (style > 0) out.s = style;
      return out;
    }),
  );
}
