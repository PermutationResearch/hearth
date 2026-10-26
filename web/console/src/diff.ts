/** A unified diff (`git diff`) split by file, for showing it. */

export type LineKind = "add" | "del" | "hunk" | "ctx" | "meta";

export interface DiffLine {
  kind: LineKind;
  text: string;
  oldLine?: number;
  newLine?: number;
  /** Literal source content, without the unified-diff prefix. */
  quote?: string;
}

export interface DiffFile {
  path: string;
  oldPath?: string;
  newPath?: string;
  added: number;
  removed: number;
  binary: boolean;
  lines: DiffLine[];
}

export function parseDiff(text: string): DiffFile[] {
  const files: DiffFile[] = [];
  let file: DiffFile | null = null;
  let oldLine = 0;
  let newLine = 0;
  let inHunk = false;
  for (const line of text.split("\n")) {
    if (line.startsWith("diff --git ")) {
      // `diff --git a/x b/x`: the b side names the file as it is now.
      const m = / b\/(.*)$/.exec(line);
      file = { path: m ? m[1] : line.slice(11), added: 0, removed: 0, binary: false, lines: [] };
      files.push(file);
      inHunk = false;
      continue;
    }
    if (!file) continue;
    if (line.startsWith("Binary files ")) {
      file.binary = true;
      file.lines.push({ kind: "meta", text: line });
    } else if (!inHunk && line.startsWith("--- ")) {
      file.oldPath = line.startsWith("--- a/") ? line.slice(6).replace(/\t$/, "") : undefined;
      continue;
    } else if (!inHunk && line.startsWith("+++ ")) {
      file.newPath = line.startsWith("+++ b/") ? line.slice(6).replace(/\t$/, "") : undefined;
      continue;
    } else if (line.startsWith("@@")) {
      const coordinates = /^@@ -(\d+)(?:,\d+)? \+(\d+)(?:,\d+)? @@/.exec(line);
      inHunk = coordinates !== null;
      oldLine = Number(coordinates?.[1] ?? 0);
      newLine = Number(coordinates?.[2] ?? 0);
      file.lines.push({ kind: "hunk", text: line });
    } else if (line.startsWith("+")) {
      file.added += 1;
      file.lines.push({ kind: "add", text: line, ...(inHunk ? {newLine: newLine++, quote: line.slice(1)} : {}) });
    } else if (line.startsWith("-")) {
      file.removed += 1;
      file.lines.push({ kind: "del", text: line, ...(inHunk ? {oldLine: oldLine++, quote: line.slice(1)} : {}) });
    } else if (/^(index |new file|deleted file|old mode|new mode|similarity|rename |copy )/.test(line)) {
      file.lines.push({ kind: "meta", text: line });
    } else if (line.startsWith("\\ No newline at end of file")) {
      file.lines.push({kind: "meta", text: line});
    } else if (line !== "" || file.lines.length > 0) {
      file.lines.push({ kind: "ctx", text: line,
        ...(inHunk && line.startsWith(" ") ? {oldLine: oldLine++, newLine: newLine++, quote: line.slice(1)} : {}) });
    }
  }
  // A trailing empty context line comes from the final newline.
  for (const f of files) {
    const last = f.lines[f.lines.length - 1];
    if (last && last.kind === "ctx" && last.text === "") f.lines.pop();
  }
  return files;
}

/** `git status --porcelain` lines as a state and a path. */
export function statusEntries(lines: string[]): { state: string; path: string }[] {
  return lines.map((l) => {
    const code = l.slice(0, 2);
    const path = l.slice(3);
    const state =
      code === "??" ? "new" : code.includes("D") ? "deleted" : code.includes("A") ? "added" : code.includes("R") ? "renamed" : "modified";
    return { state, path };
  });
}

/** Index the bounded captured patch; parse only the selected file's body. */
export function diffIndex(text: string): { path: string; start: number; end: number }[] {
  const headers = [...text.matchAll(/^diff --git .*$/gm)];
  return headers.map((header, i) => ({
    path: parseDiff(header[0])[0].path,
    start: header.index!,
    end: headers[i + 1]?.index ?? text.length,
  }));
}
