import {expect, it} from "vitest";
import {parseDiff} from "../src/diff";

it("anchors captured additions deletions and context to their own hunk coordinates", () => {
  const [file] = parseDiff("diff --git a/a.txt b/a.txt\n--- a/a.txt\n+++ b/a.txt\n@@ -7,2 +11,3 @@\n same\n-old\n+new\n+extra\n\\ No newline at end of file\n@@ -20 +30 @@\n next\n");
  expect(file.lines.filter(line => line.kind !== "hunk").map(line => [line.oldLine, line.newLine, line.quote])).toEqual([
    [7,11,"same"],[8,undefined,"old"],[undefined,12,"new"],[undefined,13,"extra"],
    [undefined,undefined,undefined],[20,30,"next"],
  ]);
});

it("renamed file anchors retain their before and after paths", () => {
  const [file] = parseDiff("diff --git a/old.txt b/new.txt\nsimilarity index 50%\nrename from old.txt\nrename to new.txt\n--- a/old.txt\n+++ b/new.txt\n@@ -1 +1 @@\n-before\n+after\n");
  expect([file.path, file.oldPath, file.newPath]).toEqual(["new.txt", "old.txt", "new.txt"]);
});
