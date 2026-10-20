/** A unified diff (`git diff`) split by file, for showing it. */

export type LineKind = "add" | "del" | "hunk" | "ctx" | "meta";

export interface DiffFile {
  path: string;
  added: number;
  removed: number;
  binary: boolean;
  lines: { kind: LineKind; text: string }[];
}

export function parseDiff(text: string): DiffFile[] {
  const files: DiffFile[] = [];
  let file: DiffFile | null = null;
  for (const line of text.split("\n")) {
    if (line.startsWith("diff --git ")) {
      // `diff --git a/x b/x`: the b side names the file as it is now.
      const m = / b\/(.*)$/.exec(line);
      file = { path: m ? m[1] : line.slice(11), added: 0, removed: 0, binary: false, lines: [] };
      files.push(file);
      continue;
    }
    if (!file) continue;
    if (line.startsWith("Binary files ")) {
      file.binary = true;
      file.lines.push({ kind: "meta", text: line });
    } else if (line.startsWith("+++ ") || line.startsWith("--- ")) {
      continue;
    } else if (line.startsWith("@@")) {
      file.lines.push({ kind: "hunk", text: line });
    } else if (line.startsWith("+")) {
      file.added += 1;
      file.lines.push({ kind: "add", text: line });
    } else if (line.startsWith("-")) {
      file.removed += 1;
      file.lines.push({ kind: "del", text: line });
    } else if (/^(index |new file|deleted file|old mode|new mode|similarity|rename |copy )/.test(line)) {
      file.lines.push({ kind: "meta", text: line });
    } else if (line !== "" || file.lines.length > 0) {
      file.lines.push({ kind: "ctx", text: line });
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
