// The pinned Codex App Server launched through Hearth's own CodexBackend, so
// these checks cover the configuration Hearth sends rather than a copy of it.
import assert from "node:assert/strict";
import { once } from "node:events";
import { createServer } from "node:http";
import { mkdir, mkdtemp, realpath, rm } from "node:fs/promises";
import { networkInterfaces, tmpdir } from "node:os";
import { join } from "node:path";
import { test } from "node:test";
import type { TestContext } from "node:test";
import { CodexBackend } from "../codex.ts";
import { launchSchema } from "../launch.ts";
import type { TurnContext } from "../backend.ts";
import { gateway } from "./gateway.ts";

// Native qualification must not be able to reach real provider endpoints.
assert.equal(process.platform, "linux", "Run native qualification in the isolated Linux candidate");
assert.ok(process.getuid?.() !== 0, "Native vendor probes must not run as root");
assert.ok(Object.values(networkInterfaces()).flat().every((address) => !address || address.internal), "Native probes require a loopback-only network namespace");

const grant = `qualification-grant-${process.pid}-${Date.now()}`;

async function withCodex(t: TestContext, gatewayUrl: string, check: (backend: CodexBackend, context: TurnContext) => Promise<void>) {
  const cwd = await realpath(await mkdtemp(join(tmpdir(), "hearth-codex-limits-")));
  const stateDirectory = join(cwd, "state");
  await mkdir(stateDirectory, { mode: 0o700 });
  const launch = launchSchema.parse({ version: 1, provider: "codex", workspace: cwd, stateDirectory, model: "gpt-5.5", gateway: { url: gatewayUrl, token: grant }, binding: { person: "alice", machine: "machine-test", thread: "thread-test", run: "run-test", epoch: 1, modelRoute: "qualification-route", policyDigest: `sha256:${"c".repeat(64)}` } });
  const backend = new CodexBackend(launch);
  const controller = new AbortController();
  const abort = () => controller.abort();
  t.signal.addEventListener("abort", abort, { once: true });
  const context: TurnContext = { signal: controller.signal, async update() {}, async permission() { return true; } };
  try {
    await backend.start();
    await check(backend, context);
  } finally {
    try { await backend.close(); }
    finally { t.signal.removeEventListener("abort", abort); await rm(cwd, { recursive: true, force: true }); }
  }
}

// With Codex's defaults, a step makes 5 calls before Codex's first reconnect
// notice ends the turn, and 30 wherever that notice is tolerated.
test("Codex reaches a gateway that keeps failing at most 3 times for one step", { timeout: 60_000 }, async (t) => {
  let calls = 0;
  const server = createServer((request, response) => {
    if (request.url === "/v1/responses") calls++;
    request.resume();
    request.on("end", () => { response.writeHead(500, { "content-type": "application/json" }).end('{"error":{"message":"qualification gateway always fails"}}'); });
  });
  server.listen(0, "127.0.0.1");
  await once(server, "listening");
  const address = server.address();
  assert.ok(address && typeof address !== "string");
  try {
    await withCodex(t, `http://127.0.0.1:${address.port}`, async (backend, context) => {
      await assert.rejects(backend.prompt("Answer briefly.", context));
      assert.equal(calls, 3, "2 request retries and no stream retry allow exactly 3 gateway calls");
    });
  } finally {
    server.closeAllConnections();
    await new Promise<void>((resolve, reject) => server.close((error) => error ? reject(error) : resolve()));
  }
});

test("a command Codex runs cannot read the gateway grant", { timeout: 30_000 }, async (t) => {
  // printf joins the marker only when the command runs, so the call's echoed
  // arguments cannot stand in for its output.
  const fixture = await gateway({ name: "exec_command", arguments: { cmd: "printf 'HEARTH_QUALIFICATION_%s\\n' READ_MARKER; printenv HEARTH_GATEWAY_GRANT", max_output_chars: 1000 } }, grant);
  try {
    await withCodex(t, fixture.url, async (backend, context) => {
      assert.equal(await backend.prompt("Run the scripted qualification task.", context), "end_turn");
      // The observations hold only paths, tool names and flags, never the grant.
      const seen = () => JSON.stringify(fixture.observed);
      assert.ok(fixture.observed.length > 0 && fixture.observed.every((request) => request.authorized), `Codex must still authenticate with the grant: ${seen()}`);
      assert.ok(fixture.observed.some((request) => request.readFixtureSeen), `the command must have run and returned its output: ${seen()}`);
      assert.ok(fixture.observed.every((request) => !request.tokenInBody), `the grant must not reach the model through a command's output: ${seen()}`);
    });
  } finally {
    await fixture.close();
  }
});
