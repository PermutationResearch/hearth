import { describe, expect, it } from "vitest";
import { diffIndex, parseDiff, statusEntries } from "../src/diff";

const diff = `diff --git a/README.md b/README.md
index e965047..b1a3b5d 100644
--- a/README.md
+++ b/README.md
@@ -1 +1,3 @@
 hello
+y
+z
diff --git a/old.txt b/old.txt
deleted file mode 100644
index 1111111..0000000
--- a/old.txt
+++ /dev/null
@@ -1 +0,0 @@
-gone
diff --git a/logo.png b/logo.png
new file mode 100644
Binary files /dev/null and b/logo.png differ
`;

describe("parseDiff", () => {
  it("splits a git diff by file and counts what each adds and removes", () => {
    const files = parseDiff(diff);
    expect(files.map((f) => [f.path, f.added, f.removed, f.binary])).toEqual([
      ["README.md", 2, 0, false],
      ["old.txt", 0, 1, false],
      ["logo.png", 0, 0, true],
    ]);
    expect(files[0].lines.map((l) => l.kind)).toEqual(["meta", "hunk", "ctx", "add", "add"]);
    expect(files[1].lines.some((l) => l.kind === "meta" && l.text.startsWith("deleted file"))).toBe(true);
  });

  it("has nothing to show for an empty diff", () => {
    expect(parseDiff("")).toEqual([]);
  });
});

describe("statusEntries", () => {
  it("reads porcelain status lines", () => {
    expect(statusEntries([" M README.md", "?? new.txt", " D old.txt", "A  added.rs", "R  a -> b"])).toEqual([
      { state: "modified", path: "README.md" },
      { state: "new", path: "new.txt" },
      { state: "deleted", path: "old.txt" },
      { state: "added", path: "added.rs" },
      { state: "renamed", path: "a -> b" },
    ]);
  });
});

it("isolates each captured file for lazy parsing, including deletion and binary boundaries", () => {
  const entries = diffIndex(diff);
  expect(entries.map((entry) => {
    const files = parseDiff(diff.slice(entry.start, entry.end));
    return [entry.path, files.map((file) => file.path), files[0].binary];
  })).toEqual([
    ["README.md", ["README.md"], false],
    ["old.txt", ["old.txt"], false],
    ["logo.png", ["logo.png"], true],
  ]);
  expect(diffIndex("")).toEqual([]);
});
