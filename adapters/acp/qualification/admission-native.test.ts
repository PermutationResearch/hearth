import assert from "node:assert/strict";
import { spawn } from "node:child_process";
import { once } from "node:events";
import { mkdtemp, realpath, rm, writeFile } from "node:fs/promises";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { Readable, Writable } from "node:stream";
import { test } from "node:test";
import { client, ndJsonStream } from "@agentclientprotocol/sdk";
import { stopGroup } from "../native-process.ts";
import { gateway } from "./gateway.ts";
import { assertInstalledBundle, assertNativeBoundary } from "./native-boundary.ts";

await assertNativeBoundary();
const { path: bundle, manifestSha256 } = await assertInstalledBundle();
assert.notEqual(manifestSha256, "0".repeat(64));

for (const defect of ["missing", "mismatched"] as const) {
  test(`installed Claude entrypoint refuses ${defect} trusted credential pin before provider traffic`, { timeout: 30_000 }, async (t) => {
    const cwd = await realpath(await mkdtemp(join(tmpdir(), "hearth-admission-native-")));
    const fixture = await gateway(undefined, "qualification-grant");
    const launch = {
      version: 1, provider: "claude_agent", workspace: cwd, stateDirectory: join(cwd, "state"), model: "claude-qualification",
      gateway: { url: fixture.url, token: "qualification-grant" },
      binding: { person: "alice", machine: "m-test", thread: "t-test", run: "r-admission", modelRoute: "managed-route", epoch: 1, policyDigest: `sha256:${"b".repeat(64)}` },
      ...(defect === "mismatched" ? { runtimeAdmission: { manifestSha256: "0".repeat(64) } } : {}),
    };
    const credential = join(cwd, "launch.json");
    await writeFile(credential, JSON.stringify(launch), { mode: 0o400, flag: "wx" });
    const child = spawn(join(bundle, "hearth-acp"), ["--launch-credential", credential], { cwd, env: {}, detached: true, stdio: ["pipe", "pipe", "pipe"] });
    const exited = once(child, "close");
    void exited.catch(() => {});
    child.stderr.resume();
    const connection = client().connect(ndJsonStream(Writable.toWeb(child.stdin), Readable.toWeb(child.stdout) as ReadableStream<Uint8Array>, { maxMessageBytes: 1024 * 1024 }));
    const abort = () => { connection.close(); stopGroup(child.pid); };
    t.signal.addEventListener("abort", abort, { once: true });
    try {
      const initialize = connection.agent.request("initialize", { protocolVersion: 1, clientCapabilities: {} });
      if (defect === "missing") await assert.rejects(initialize);
      else {
        await initialize;
        await assert.rejects(connection.agent.request("session/new", { cwd, mcpServers: [] }));
      }
      assert.deepEqual(fixture.observed, []);
    } finally {
      connection.close();
      stopGroup(child.pid);
      try { await exited; }
      finally {
        t.signal.removeEventListener("abort", abort);
        try { await fixture.close(); }
        finally { await rm(cwd, { recursive: true, force: true }); }
      }
    }
  });
}
