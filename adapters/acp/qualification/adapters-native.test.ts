import assert from "node:assert/strict";
import { mkdtemp, mkdir, readFile, rm, writeFile } from "node:fs/promises";
import { spawn } from "node:child_process";
import { once } from "node:events";
import { Readable, Writable } from "node:stream";
import { networkInterfaces, tmpdir } from "node:os";
import { join } from "node:path";
import { test } from "node:test";
import { client, ndJsonStream } from "@agentclientprotocol/sdk";
import type { ChildProcess } from "node:child_process";
import type { SessionNotification } from "@agentclientprotocol/sdk";
import { createAdapter } from "../adapter.ts";
import { CodexBackend } from "../codex.ts";
import { ClaudeBackend } from "../claude.ts";
import { launchSchema } from "../launch.ts";
import { stopGroup } from "../native-process.ts";
import { gateway } from "./gateway.ts";
import { assertInstalledBundle } from "./native-boundary.ts";

assert.equal(process.platform, "linux");
assert.notEqual(process.getuid?.(), 0);
assert.ok(Object.values(networkInterfaces()).flat().every((entry) => !entry || entry.internal), "Native tests must have loopback-only networking");

test("native qualification has enforced CPU, memory and task ceilings", async () => {
  const membership = (await readFile("/proc/self/cgroup", "utf8")).split("\n").find((line) => line.startsWith("0::/"));
  assert.ok(membership, "A unified resource cgroup is required");
  const cgroup = join("/sys/fs/cgroup", membership.slice(3));
  const memory = Number((await readFile(join(cgroup, "memory.max"), "utf8")).trim());
  const tasks = Number((await readFile(join(cgroup, "pids.max"), "utf8")).trim());
  const [quota, period] = (await readFile(join(cgroup, "cpu.max"), "utf8")).trim().split(/\s+/).map(Number);
  assert.ok(memory > 0 && memory <= 1200 * 1024 * 1024, "Memory ceiling must be at most 1200 MiB");
  assert.ok(tasks > 0 && tasks <= 128, "Task ceiling must be at most 128");
  assert.ok(quota > 0 && period > 0 && quota / period <= 1.5, "CPU quota must be at most 150%");
});

for (const provider of ["codex", "claude_agent"] as const) {
  for (const decision of ["allow", "deny", "cancel"] as const) {
    test(`${provider} owned ACP ${decision}: actual artifact, gateway grant and terminal outcome`, { timeout: 45_000 }, async (t) => {
      const bundle = process.env.HEARTH_ACP_BUNDLE;
      const runtimeAdmission = provider === "claude_agent" ? { manifestSha256: (await assertInstalledBundle()).manifestSha256 } : undefined;
      const cwd = await mkdtemp(join(tmpdir(), "hearth-owned-native-"));
      const state = join(cwd, "state");
      if (!bundle) await mkdir(state, { mode: 0o700 });
      const inheritedAuth = new Map<string, string | undefined>();
      for (const name of ["ANTHROPIC_AUTH_TOKEN", "CLAUDE_CODE_OAUTH_TOKEN", "OPENAI_API_KEY"]) {
        inheritedAuth.set(name, process.env[name]);
        process.env[name] = "forbidden-inherited-test-credential";
      }
      const artifact = join(cwd, "artifact.txt");
      const fixture = await gateway(provider === "codex"
        ? { name: "exec_command", arguments: { cmd: "printf 'qualified\\n' > artifact.txt", max_output_chars: 1000 } }
        : { name: "Write", arguments: { file_path: artifact, content: "qualified\n" } }, "qualification-grant");
      const launch = launchSchema.parse({ version: 1, provider, runtimeAdmission, workspace: cwd, stateDirectory: state, model: provider === "codex" ? "gpt-5.5" : "claude-qualification", gateway: { url: fixture.url, token: "qualification-grant" }, binding: { person: "alice", machine: "m-test", thread: "t-test", run: "r-test", modelRoute: "managed-route", epoch: 1, policyDigest: `sha256:${"b".repeat(64)}` } });
      const backend = provider === "codex" ? new CodexBackend(launch) : new ClaudeBackend(launch);
      const originalPrompt = backend.prompt.bind(backend);
      backend.prompt = async (text, context) => {
        try { return await originalPrompt(text, context); }
        catch (error) { t.diagnostic(error instanceof Error ? error.message : "unknown backend refusal"); throw error; }
      };
      const adapter = createAdapter(launch, backend);
      const permission = Promise.withResolvers<void>();
      const release = Promise.withResolvers<void>();
      let approvals = 0;
      const updates: SessionNotification[] = [];
      const peer = client().onRequest("session/request_permission", async ({ params }) => {
        approvals++;
        assert.deepEqual(params._meta?.hearth, launch.binding);
        assert.ok(params.toolCall.rawInput);
        permission.resolve();
        if (decision === "cancel") await release.promise;
        return { outcome: { outcome: "selected", optionId: decision === "deny" ? "deny" : "allow" } };
      }).onNotification("session/update", ({ params }) => { updates.push(params); });
      let child: ChildProcess | undefined;
      let exited: Promise<unknown> | undefined;
      if (bundle) {
        const credential = decision !== "deny" ? join(cwd, "launch-credential.json") : undefined;
        if (credential) await writeFile(credential, JSON.stringify(launch), { mode: 0o400, flag: "wx" });
        const args = credential ? ["--launch-credential", credential] : [];
        const process = spawn(join(bundle, "hearth-acp"), args, { cwd, env: {}, detached: true, stdio: ["pipe", "pipe", "pipe", "pipe"] });
        child = process;
        exited = once(process, "close");
        process.stderr.resume();
        const launchPipe = process.stdio[3];
        if (!(launchPipe instanceof Writable)) throw new Error("Missing launch fd");
        launchPipe.end(credential ? undefined : JSON.stringify(launch));
      }
      const connection = child?.stdin && child.stdout ? peer.connect(ndJsonStream(
        Writable.toWeb(child.stdin), Readable.toWeb(child.stdout) as ReadableStream<Uint8Array>, { maxMessageBytes: 1024 * 1024 },
      )) : peer.connect(adapter.app);
      const abort = () => { connection.close(); void adapter.close(); child?.kill("SIGTERM"); };
      t.signal.addEventListener("abort", abort, { once: true });
      try {
        const initialized = await connection.agent.request("initialize", { protocolVersion: 1, clientCapabilities: {} });
        assert.equal(initialized.agentCapabilities?.loadSession, false);
        const { sessionId } = await connection.agent.request("session/new", { cwd, mcpServers: [] });
        const result = connection.agent.request("session/prompt", { sessionId, prompt: [{ type: "text", text: "Run the scripted qualification task." }] });
        void result.catch(() => {});
        await Promise.race([permission.promise, result.then(() => { throw new Error("Native turn ended without required approval"); })]);
        if (decision === "cancel") {
          await connection.agent.notify("session/cancel", { sessionId });
          await assert.rejects(connection.agent.request("session/new", { cwd, mcpServers: [] }));
          release.resolve();
        }
        assert.equal((await result).stopReason, decision === "cancel" ? "cancelled" : "end_turn");
        assert.equal(approvals, 1);
        assert.ok(fixture.observed.every((request) => request.authorized));
        const modelRequests = fixture.observed.filter((request) => request.path === "/v1/responses" || (request.path.startsWith("/v1/messages") && !request.path.includes("/count_tokens")));
        assert.deepEqual(modelRequests.map((request) => request.model), Array.from({ length: decision === "cancel" ? 1 : 2 }, () => launch.model));
        if (decision === "allow") assert.equal(await readFile(artifact, "utf8"), "qualified\n");
        else await assert.rejects(readFile(artifact), { code: "ENOENT" });
        if (decision !== "cancel") {
          const text = updates.flatMap(({ update }) => update.sessionUpdate === "agent_message_chunk" && update.content.type === "text" ? [update.content.text] : []).join("");
          assert.equal(text, "qualification ok");
          // A second prompt stays in the same managed live process, not crash resume.
          const next = await connection.agent.request("session/prompt", { sessionId, prompt: [{ type: "text", text: "Continue." }] });
          assert.equal(next.stopReason, "end_turn");
          assert.equal(approvals, 1);
        }
        await assert.rejects(connection.agent.request("session/load", { sessionId, cwd, mcpServers: [] }), { code: -32601 });
      } finally {
        release.resolve();
        connection.close();
        await adapter.close();
        if (child) { child.kill("SIGTERM"); await exited; stopGroup(child.pid); }
        t.signal.removeEventListener("abort", abort);
        await fixture.close();
        await rm(cwd, { recursive: true, force: true });
        for (const [name, value] of inheritedAuth) {
          if (value === undefined) delete process.env[name]; else process.env[name] = value;
        }
      }
    });
  }
}
