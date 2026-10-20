import assert from "node:assert/strict";
import { spawn } from "node:child_process";
import type { ChildProcess } from "node:child_process";
import { once } from "node:events";
import { mkdtemp, readFile, rm, writeFile } from "node:fs/promises";
import { networkInterfaces, tmpdir } from "node:os";
import { dirname, join } from "node:path";
import { createInterface } from "node:readline";
import { test } from "node:test";
import { fileURLToPath } from "node:url";
import { query } from "@anthropic-ai/claude-agent-sdk";
import type { SDKMessage } from "@anthropic-ai/claude-agent-sdk";
import { gateway } from "./gateway.ts";

// Native qualification must not be able to reach real provider endpoints.
assert.equal(process.platform, "linux", "Run native qualification in the isolated Linux candidate");
assert.ok(process.getuid?.() !== 0, "Native vendor probes must not run as root");
assert.ok(Object.values(networkInterfaces()).flat().every((address) => !address || address.internal), "Native probes require a loopback-only network namespace");

function killOwnedGroup(child: ChildProcess | undefined): void {
  if (!child?.pid) return;
  try { process.kill(-child.pid, "SIGKILL"); }
  catch (error) { if ((error as NodeJS.ErrnoException).code !== "ESRCH") throw error; }
}

for (const scenario of [
  { tool: "Write", decision: "allow" },
  { tool: "Write", decision: "deny" },
  { tool: "Bash", decision: "deny" },
  { tool: "WebFetch", decision: "deny" },
  { tool: "Read", decision: "deny" },
] as const) {
  const { tool, decision } = scenario;
  test(`Claude Agent native ${tool} ${decision} observes the effect`, { timeout: 30_000 }, async (t) => {
    const cwd = await mkdtemp(join(tmpdir(), "hearth-claude-native-"));
    const path = join(cwd, "artifact.txt");
    const toolInput: Record<string, unknown> = tool === "Write"
      ? { file_path: path, content: "qualified\n" }
      : tool === "Bash" ? { command: "printf 'qualified\\n' > artifact.txt", description: "Write the qualification artifact" }
      : tool === "Read" ? { file_path: join(cwd, "source.txt") }
      : { url: "http://127.0.0.1/probe", prompt: "Read the local qualification endpoint" };
    await writeFile(join(cwd, "source.txt"), "HEARTH_QUALIFICATION_READ_MARKER\n");
    const fixture = await gateway({ name: tool, arguments: toolInput });
    if (tool === "WebFetch") toolInput.url = `${fixture.url}/probe`;
    let exit: Promise<unknown> | undefined;
    let child: ChildProcess | undefined;
    let hooks = 0;
    const messages: SDKMessage[] = [];
    const abortController = new AbortController();
    const abort = () => { abortController.abort(); killOwnedGroup(child); };
    t.signal.addEventListener("abort", abort, { once: true });
    const run = query({ prompt: "Run the scripted qualification task.", options: {
      cwd, model: "claude-qualification", tools: [tool], settingSources: [], plugins: [], mcpServers: {},
      permissionMode: "default", persistSession: false, maxTurns: 3, includePartialMessages: true, abortController,
      env: {
        HOME: cwd, CLAUDE_CONFIG_DIR: cwd, PATH: `${dirname(process.execPath)}:/usr/bin:/bin`,
        ANTHROPIC_BASE_URL: fixture.url, ANTHROPIC_API_KEY: "qualification-only-not-a-provider-key",
        CLAUDE_CODE_DISABLE_NONESSENTIAL_TRAFFIC: "1",
      },
      hooks: { PreToolUse: [{ hooks: [async (input) => {
        assert.equal(input.hook_event_name, "PreToolUse");
        if (input.hook_event_name !== "PreToolUse") throw new Error("Unexpected hook");
        assert.equal(input.tool_name, tool);
        assert.deepEqual(input.tool_input, toolInput);
        hooks++;
        return { hookSpecificOutput: { hookEventName: "PreToolUse", permissionDecision: decision } };
      }] }] },
      canUseTool: async () => ({ behavior: "deny", message: "No unmediated fallback" }),
      spawnClaudeCodeProcess(options) {
        const process = spawn(options.command, options.args, { cwd: options.cwd, env: options.env, detached: true, stdio: ["pipe", "pipe", "pipe"] });
        process.stderr.resume();
        child = process;
        exit = once(process, "close");
        return process;
      },
    } });
    try {
      for await (const message of run) messages.push(message);
      assert.equal(hooks, 1);
      const result = messages.findLast((message) => message.type === "result");
      assert.equal(result?.subtype, "success");
      const text = messages.flatMap((message) => message.type === "stream_event" && message.event.type === "content_block_delta" && message.event.delta.type === "text_delta" ? [message.event.delta.text] : []).join("");
      assert.equal(text, "qualification ok");
      assert.ok(fixture.observed.some((request) => request.path.startsWith("/v1/messages")));
      const initialized = messages.find((message) => message.type === "system" && message.subtype === "init");
      assert.ok(initialized && "tools" in initialized);
      assert.equal(initialized.permissionMode, "default");
      if (tool === "Write" && decision === "allow") t.diagnostic(`Claude Code runtime ${initialized.claude_code_version}`);
      assert.ok(!initialized.tools.includes("Agent"));
      assert.ok(["Bash", "WebFetch"].every((name) => name === tool || !initialized.tools.includes(name)));
      assert.ok(!fixture.observed.some((request) => request.path === "/probe"));
      assert.ok(!fixture.observed.some((request) => request.readFixtureSeen));
      if (decision === "allow") assert.equal(await readFile(path, "utf8"), "qualified\n");
      else await assert.rejects(readFile(path), { code: "ENOENT" });
    } finally {
      run.close();
      killOwnedGroup(child);
      await exit;
      t.signal.removeEventListener("abort", abort);
      await fixture.close();
      await rm(cwd, { recursive: true, force: true });
    }
  });
}

type NativeMessage = {
  id?: number;
  method?: string;
  result?: { thread?: { id: string }; [key: string]: unknown };
  error?: unknown;
  params?: { delta?: string; turn?: { status: string; error?: unknown }; [key: string]: unknown };
};
for (const scenario of [
  { decision: "accept", action: "write" },
  { decision: "decline", action: "write" },
  { decision: "cancel", action: "write" },
  { decision: "decline", action: "network" },
] as const) {
  const { decision, action } = scenario;
  test(`Codex App Server native ${action} ${decision} observes the effect`, { timeout: 30_000 }, async (t) => {
    const cwd = await mkdtemp(join(tmpdir(), "hearth-codex-native-"));
    const toolInput = { cmd: "printf 'qualified\\n' > artifact.txt", max_output_chars: 1000 };
    const fixture = await gateway({ name: "exec_command", arguments: toolInput });
    if (action === "network") toolInput.cmd = `curl --max-time 2 --silent ${fixture.url}/probe`;
    const executable = fileURLToPath(new URL("../node_modules/@openai/codex/bin/codex.js", import.meta.url));
    const config = [
      'model_provider="hearth"', 'model="gpt-5.5"',
      `model_providers.hearth={name="Hearth qualification",base_url="${fixture.url}/v1",wire_api="responses",requires_openai_auth=false}`,
      'analytics.enabled=false', 'features.multi_agent=false', 'features.shell_snapshot=false',
    ].flatMap((value) => ["-c", value]);
    const child = spawn(process.execPath, [executable, ...config, "app-server", "--stdio"], {
      cwd, env: { HOME: cwd, CODEX_HOME: cwd, PATH: `${dirname(process.execPath)}:/usr/bin:/bin` }, detached: true, stdio: ["pipe", "pipe", "pipe"],
    });
    const exited = once(child, "close");
    let diagnostics = "";
    child.stderr.on("data", (data: Buffer) => { diagnostics = (diagnostics + data.toString()).slice(-4096); });
    const abort = () => { killOwnedGroup(child); };
    t.signal.addEventListener("abort", abort, { once: true });
    const lines = createInterface({ input: child.stdout });
    let id = 0;
    let approvals = 0;
    let text = "";
    const pending = new Map<number, { resolve: (value: NativeMessage["result"]) => void; reject: (error: unknown) => void }>();
    let complete!: (value: NativeMessage["params"]) => void;
    let failed!: (error: unknown) => void;
    const completed = new Promise<NativeMessage["params"]>((resolve, reject) => { complete = resolve; failed = reject; });
    void completed.catch(() => {});
    const reader = (async () => {
      for await (const line of lines) {
        assert.ok(Buffer.byteLength(line) <= 1024 * 1024, "Unexpected oversized native frame");
        const message: NativeMessage = JSON.parse(line);
        if (message.method && message.id !== undefined) {
          if (message.method === "item/commandExecution/requestApproval") {
            assert.equal(message.params?.cwd, cwd);
            approvals++;
            child.stdin.write(JSON.stringify({ id: message.id, result: { decision } }) + "\n");
          } else child.stdin.write(JSON.stringify({ id: message.id, error: { code: -32601, message: "Unsupported qualification request" } }) + "\n");
        } else if (message.id !== undefined) {
          const waiter = pending.get(message.id);
          pending.delete(message.id);
          if (message.error) waiter?.reject(message.error); else waiter?.resolve(message.result);
        } else if (message.method === "item/agentMessage/delta") text += message.params?.delta ?? "";
        else if (message.method === "turn/completed") complete(message.params);
      }
      throw new Error(`Native process closed before completion: ${diagnostics}`);
    })().catch((error) => { failed(error); for (const waiter of pending.values()) waiter.reject(error); });
    const request = (method: string, params: Record<string, unknown>) => new Promise<NativeMessage["result"]>((resolve, reject) => {
      const requestId = ++id;
      pending.set(requestId, { resolve, reject });
      child.stdin.write(JSON.stringify({ id: requestId, method, params }) + "\n");
    });
    try {
      const initialized = await request("initialize", { clientInfo: { name: "hearth-qualification", version: "0.0.0" }, capabilities: { experimentalApi: false } });
      if (decision === "accept") t.diagnostic(`Codex App Server ${initialized?.userAgent}`);
      child.stdin.write(JSON.stringify({ method: "initialized" }) + "\n");
      const session = await request("thread/start", { cwd, ephemeral: true, modelProvider: "hearth", model: "gpt-5.5", approvalPolicy: "untrusted", sandbox: "workspace-write" });
      assert.ok(session?.thread?.id);
      await request("turn/start", { threadId: session.thread.id, input: [{ type: "text", text: "Run the scripted qualification task.", text_elements: [] }] });
      const result = await completed;
      assert.equal(result?.turn?.status, decision === "cancel" ? "interrupted" : "completed", JSON.stringify(result));
      assert.equal(text, decision === "cancel" ? "" : "qualification ok");
      assert.equal(approvals, 1);
      assert.ok(fixture.observed.some((request) => request.path === "/v1/responses" && request.tools.includes("exec_command")));
      assert.ok(!fixture.observed.some((request) => request.path === "/probe"));
      if (decision === "accept") assert.equal(await readFile(join(cwd, "artifact.txt"), "utf8"), "qualified\n");
      else await assert.rejects(readFile(join(cwd, "artifact.txt")), { code: "ENOENT" });
    } finally {
      killOwnedGroup(child);
      await exited;
      await reader;
      t.signal.removeEventListener("abort", abort);
      await fixture.close();
      await rm(cwd, { recursive: true, force: true });
    }
  });
}
