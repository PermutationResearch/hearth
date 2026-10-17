/** The languages a reply's code is highlighted in (highlightCore.ts loads
 * their grammars), and the names fences use for them. Kept apart from Shiki
 * so the page can ask without loading it. */
export const LANGUAGES = [
  "bash",
  "c",
  "cpp",
  "css",
  "diff",
  "dockerfile",
  "go",
  "html",
  "java",
  "javascript",
  "json",
  "jsx",
  "markdown",
  "nix",
  "python",
  "rust",
  "sql",
  "toml",
  "tsx",
  "typescript",
  "yaml",
] as const;

export type Language = (typeof LANGUAGES)[number];

const ALIASES: Record<string, Language> = {
  sh: "bash",
  shell: "bash",
  shellscript: "bash",
  zsh: "bash",
  console: "bash",
  "c++": "cpp",
  docker: "dockerfile",
  golang: "go",
  js: "javascript",
  mjs: "javascript",
  cjs: "javascript",
  jsonc: "json",
  md: "markdown",
  py: "python",
  rs: "rust",
  ts: "typescript",
  yml: "yaml",
  patch: "diff",
};

/** The language a fence's info string names, if Hearth highlights it. */
export function language(lang: string): Language | null {
  const l = lang.trim().toLowerCase();
  const name = ALIASES[l] ?? l;
  return (LANGUAGES as readonly string[]).includes(name) ? (name as Language) : null;
}
