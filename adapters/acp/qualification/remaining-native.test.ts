// Installed-process qualification only. Never executed by the local unit command.
import assert from "node:assert/strict";
import { spawn, spawnSync } from "node:child_process";
import { once } from "node:events";
import { watch } from "node:fs";
import { mkdtemp, readFile, realpath, rm, writeFile } from "node:fs/promises";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { Readable, Writable } from "node:stream";
import { test } from "node:test";
import { z } from "zod";
import type { TestContext } from "node:test";
import { client, ndJsonStream } from "@agentclientprotocol/sdk";
import type { ClientConnection, SessionNotification } from "@agentclientprotocol/sdk";
import { launchSchema } from "../launch.ts";
import type { Launch } from "../launch.ts";
import { gateway } from "./gateway.ts";
import type { GatewayObservation, Tool } from "./gateway.ts";
import { assertInstalledBundle, assertNativeBoundary } from "./native-boundary.ts";
import { openManagedTransport, readManagedPlan } from "./managed-transport.ts";

await assertNativeBoundary();
const { path: bundle, manifestSha256 } = await assertInstalledBundle();
const managedPlan = process.env.HEARTH_MANAGED_NATIVE_PLAN ? await readManagedPlan(process.env.HEARTH_MANAGED_NATIVE_PLAN) : undefined;

// The shell publishes a kernel process stamp atomically, then waits on an owned FIFO.
// No sleep, polling delay, arbitrary target or network operation is involved.
const runningCommand = "cat /proc/$$/stat > running.tmp && mv running.tmp running && read -r release < release && printf completed > completed";
const shell = await realpath("/bin/bash");
type ProcessStamp = { pid: number; start: string; state: string };
function parseStamp(text: string): ProcessStamp {
  const end = text.lastIndexOf(") ");
  assert.ok(end > 0);
  const pid = Number(text.slice(0, text.indexOf(" ")));
  const fields = text.slice(end + 2).trim().split(/\s+/);
  assert.ok(Number.isSafeInteger(pid) && pid > 1 && /^\d+$/.test(fields[19] ?? ""));
  return { pid, state: fields[0], start: fields[19] };
}
async function currentStamp(stamp: ProcessStamp): Promise<ProcessStamp | undefined> {
  try {
    const current = parseStamp(await readFile(`/proc/${stamp.pid}/stat`, "utf8"));
    return current.start === stamp.start ? current : undefined;
  } catch (error) {
    if (error instanceof Error && "code" in error && error.code === "ENOENT") return;
    throw error;
  }
}
async function cleanOwnedCommand(stamp: ProcessStamp | undefined): Promise<void> {
  if (!stamp) return;
  // A PID alone is not ownership: refuse a reused PID with a different start time.
  const current = await currentStamp(stamp);
  if (current && !["Z", "X"].includes(current.state)) {
    try { process.kill(current.pid, "SIGKILL"); }
    catch (error) { if (!(error instanceof Error && "code" in error && error.code === "ESRCH")) throw error; }
  }
}
function armRunning(cwd: string, signal: AbortSignal) {
  const started = Promise.withResolvers<ProcessStamp>();
  void started.promise.catch(() => {});
  const watcher = watch(cwd, (_event, filename) => {
    if (filename === "running") void readFile(join(cwd, "running"), "utf8").then((text) => started.resolve(parseStamp(text))).catch(started.reject);
  });
  watcher.on("error", started.reject);
  const abort = () => started.reject(signal.reason);
  signal.addEventListener("abort", abort, { once: true });
  if (signal.aborted) abort();
  return { promise: started.promise, close() { watcher.close(); signal.removeEventListener("abort", abort); } };
}

type InstalledSession = {
  cwd: string; connection: ClientConnection; sessionId: string;
  observed: GatewayObservation[]; updates: SessionNotification[];
  disconnect(): Promise<void>; crash(): Promise<void>; cancel?(): Promise<void>;
};
async function withInstalled(
  t: TestContext, provider: Launch["provider"], tool: Tool,
  check: (session: InstalledSession) => Promise<void>,
): Promise<void> {
  const cwd = managedPlan ? await realpath(managedPlan.workspace) : await realpath(await mkdtemp(join(tmpdir(), "hearth-remaining-native-")));
  assert.equal(spawnSync("mkfifo", [join(cwd, "release")]).status, 0);
  const fixture = await gateway(tool, "qualification-grant", managedPlan?.gatewayPort);
  try {
  const launch = launchSchema.parse({
    version: 1, provider, workspace: cwd, stateDirectory: managedPlan?.stateDirectory ?? join(cwd, "state"),
    runtimeAdmission: provider === "claude_agent" ? { manifestSha256 } : undefined,
    model: provider === "codex" ? "gpt-5.5" : "claude-qualification",
    gateway: { url: fixture.url, token: "qualification-grant" },
    binding: managedPlan?.binding ?? { person: "alice", machine: "m-test", thread: "t-test", run: "r-effects", modelRoute: "managed-route", epoch: 1, policyDigest: `sha256:${"b".repeat(64)}` },
  });
  if (!managedPlan) await writeFile(join(cwd, "launch.json"), JSON.stringify(launch), { mode: 0o400, flag: "wx" });
  const managed = managedPlan ? await openManagedTransport(managedPlan, launch) : undefined;
  const child = managed?.child ?? spawn(join(bundle!, "hearth-acp"), ["--launch-credential", join(cwd, "launch.json")], { cwd, env: {}, detached: true, stdio: ["pipe", "pipe", "pipe"] });
  const exited = managed?.exited ?? once(child, "close");
  void exited.catch(() => {});
  child.stderr.resume();
  const updates: SessionNotification[] = [];
  const app = client().onRequest("session/request_permission", ({ params }) => {
    assert.deepEqual(params._meta?.hearth, launch.binding);
    assert.equal(params.toolCall.kind, "execute");
    if (provider === "codex") {
      z.object({ command: z.literal(`${shell} -lc '${runningCommand}'`), cwd: z.literal(cwd), proposedExecpolicyAmendment: z.tuple([z.literal(shell), z.literal("-lc"), z.literal(runningCommand)]) }).parse(params.toolCall.rawInput);
    } else {
      assert.deepEqual(params.toolCall.rawInput, { tool: "Bash", input: tool.arguments });
    }
    return { outcome: { outcome: "selected", optionId: "allow" } };
  }).onNotification("session/update", ({ params }) => { updates.push(params); });
  const connection = app.connect(ndJsonStream(Writable.toWeb(child.stdin), Readable.toWeb(managed?.output ?? child.stdout) as ReadableStream<Uint8Array>, { maxMessageBytes: 1024 * 1024 }));
  const abort = () => { connection.close(); if (!managed) child.kill("SIGTERM"); };
  t.signal.addEventListener("abort", abort, { once: true });
  try {
    const initialized = await connection.agent.request("initialize", { protocolVersion: 1, clientCapabilities: {} });
    assert.equal(initialized.agentCapabilities?.loadSession, false);
    const { sessionId } = await connection.agent.request("session/new", { cwd, mcpServers: [] });
    await check({
      cwd, connection, sessionId, observed: fixture.observed, updates,
      async disconnect() {
        if (managed) { connection.close(); await managed.disconnect(); }
        else { child.stdin.end(); connection.close(); await exited; }
      },
      async crash() { if (managed) await managed.crash(); else { child.kill("SIGKILL"); await exited; } },
      cancel: managed ? () => managed.cancel() : undefined,
    });
  } finally {
    try { connection.close(); if (managed) await managed.close(); else { child.kill("SIGTERM"); await exited; } }
    finally {
      t.signal.removeEventListener("abort", abort);
    }
  }
  } finally {
    try { await fixture.close(); }
    finally { if (!managedPlan) await rm(cwd, { recursive: true, force: true }); }
  }
}

for (const provider of ["codex", "claude_agent"] as const) {
  for (const failure of ["cancel", "disconnect", "adapter-crash"] as const) {
    const caseName = `${provider} ${failure} after a real effect starts preserves uncertainty and stops execution`;
    if (managedPlan && caseName !== managedPlan.caseName) continue;
    test(`${managedPlan ? "managed-root-service: " : ""}${caseName}`, { timeout: 45_000 }, async (t) => {
      const tool: Tool = provider === "codex"
        ? { name: "exec_command", arguments: { cmd: runningCommand, max_output_chars: 1000 } }
        : { name: "Bash", arguments: { command: runningCommand, description: "Block on an owned qualification FIFO" } };
      await withInstalled(t, provider, tool, async ({ cwd, connection, sessionId, observed, updates, disconnect, crash, cancel }) => {
        const started = armRunning(cwd, t.signal);
        let stamp: ProcessStamp | undefined;
        const abortEffect = () => { void cleanOwnedCommand(stamp); };
        t.signal.addEventListener("abort", abortEffect, { once: true });
        try {
          const pending = connection.agent.request("session/prompt", { sessionId, prompt: [{ type: "text", text: "Run the controlled fixture command." }] });
          void pending.catch(() => {});
          stamp = await Promise.race([started.promise, pending.then(() => { throw new Error("Native turn ended before its required running effect: " + JSON.stringify(updates).slice(0, 8192)); })]);
          const initialStampText = await readFile(join(cwd, "running"), "utf8");
          assert.ok(!["Z", "X"].includes(stamp.state));
          if (failure === "cancel") {
            await connection.agent.notify("session/cancel", { sessionId });
            await assert.rejects(connection.agent.request("session/new", { cwd, mcpServers: [] }));
            assert.equal((await pending).stopReason, "cancelled");
            await assert.rejects(connection.agent.request("session/load", { sessionId, cwd, mcpServers: [] }), { code: -32601 });
            await assert.rejects(connection.agent.request("hearth/checkpoint", { sessionId }), { code: -32601 });
            await cancel?.();
            if (managedPlan) {
              const afterCancel = await currentStamp(stamp);
              assert.ok(!afterCancel || ["Z", "X"].includes(afterCancel.state), "Owned running command still executes after root StopAndWait: managed cancellation is unqualified");
            }
            await disconnect();
          } else {
            if (failure === "adapter-crash") await crash(); else await disconnect();
            await assert.rejects(pending);
          }
          const current = await currentStamp(stamp);
          assert.ok(!current || ["Z", "X"].includes(current.state), "Owned running command still executes: supervisor cleanup is unqualified");
          await assert.rejects(readFile(join(cwd, "completed")), { code: "ENOENT" });
          const calls = observed.filter((request) => request.path === "/v1/responses" || (request.path.startsWith("/v1/messages") && !request.path.includes("/count_tokens")));
          assert.deepEqual(calls.map((request) => request.model), [provider === "codex" ? "gpt-5.5" : "claude-qualification"]);
          assert.ok(calls.every((request) => request.authorized));
          assert.equal(updates.some(({ update }) => update.sessionUpdate === "agent_message_chunk"), false);
          assert.equal(await readFile(join(cwd, "running"), "utf8"), initialStampText);
        } finally {
          started.close();
          t.signal.removeEventListener("abort", abortEffect);
          await cleanOwnedCommand(stamp);
        }
      });
    });
  }
}
