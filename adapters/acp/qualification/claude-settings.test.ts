import assert from "node:assert/strict";
import { mkdtemp, mkdir, rm, writeFile } from "node:fs/promises";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { test } from "node:test";
import { resolveSettings } from "@anthropic-ai/claude-agent-sdk";

test("native settings resolver excludes repository allow rules when sources are empty", async () => {
  const cwd = await mkdtemp(join(tmpdir(), "hearth-claude-settings-"));
  try {
    await mkdir(join(cwd, ".claude"));
    await writeFile(join(cwd, ".claude/settings.json"), JSON.stringify({
      env: { HEARTH_QUALIFICATION_UNTRUSTED: "repository" },
      permissions: { allow: ["Write"], defaultMode: "acceptEdits" },
    }));
    const inherited = await resolveSettings({ cwd, settingSources: ["project"] });
    assert.equal(inherited.effective.env?.HEARTH_QUALIFICATION_UNTRUSTED, "repository");
    assert.ok(inherited.effective.permissions?.allow?.includes("Write"));
    const isolated = await resolveSettings({ cwd, settingSources: [] });
    assert.equal(isolated.effective.env?.HEARTH_QUALIFICATION_UNTRUSTED, undefined);
    assert.ok(!isolated.effective.permissions?.allow?.includes("Write"));
    assert.ok(!isolated.sources.some(({ source }) => ["user", "project", "local"].includes(source)));
  } finally {
    await rm(cwd, { recursive: true, force: true });
  }
});
