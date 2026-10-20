import assert from "node:assert/strict";
import { chmod, mkdtemp, realpath, rm, symlink, writeFile } from "node:fs/promises";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { spawnSync } from "node:child_process";
import { test } from "node:test";
import { readCredential } from "./launch.ts";

for (const defect of ["none", "writable", "world-readable", "symlink", "oversized", "fifo"] as const) {
  test(`credential file ${defect} is admitted or refused before ACP`, { timeout: 5000 }, async () => {
    const cwd = await realpath(await mkdtemp(join(tmpdir(), "hearth-launch-credential-")));
    const path = join(cwd, "launch.json");
    const launch = { version: 1, provider: "codex", workspace: cwd, stateDirectory: join(cwd, "state"), model: "native-model", gateway: { url: "http://127.0.0.1:9000", token: "synthetic-grant-not-a-provider-key" }, binding: { person: "alice", machine: "m-one", thread: "t-one", run: "r-one", modelRoute: "managed-route", epoch: 1, policyDigest: `sha256:${"a".repeat(64)}` } };
    try {
      if (defect === "fifo") {
        const created = spawnSync("mkfifo", [path]);
        assert.equal(created.status, 0);
      } else {
        await writeFile(path, defect === "oversized" ? "x".repeat(16 * 1024 + 1) : JSON.stringify(launch), { mode: 0o400 });
        if (defect === "writable") await chmod(path, 0o600);
        if (defect === "world-readable") await chmod(path, 0o404);
        if (defect === "symlink") { await rm(path); await symlink(join(cwd, "actual.json"), path); await writeFile(join(cwd, "actual.json"), JSON.stringify(launch), { mode: 0o400 }); }
      }
      if (defect === "none") assert.deepEqual(await readCredential(path), launch);
      else await assert.rejects(readCredential(path));
    } finally { await rm(cwd, { recursive: true, force: true }); }
  });
}
