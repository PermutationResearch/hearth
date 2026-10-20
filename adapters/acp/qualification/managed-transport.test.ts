import assert from "node:assert/strict";
import { PassThrough } from "node:stream";
import { createServer } from "node:net";
import { once } from "node:events";
import { spawn } from "node:child_process";
import { mkdtemp, readFile, realpath, rm, writeFile } from "node:fs/promises";
import { createHash } from "node:crypto";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { test } from "node:test";
import { parseManagedPlan, readRootFrame, parseManagedAck, assertStopped, assertPayloadIdentity, managedOutput, readStoppedReceipt, bounded, spawnRelayBridge, cleanupPreservingFailure, verifyExecutable } from "./managed-transport.ts";
import { gateway } from "./gateway.ts";

async function withRelayProbe(check: (launcher: string) => Promise<void>): Promise<void> {
  const directory = await realpath(await mkdtemp(join(tmpdir(), "hearth-managed-fifo-")));
  const script = join(directory, "probe.mjs");
  const launcher = join(directory, "relay with spaces ; not shell");
  const quote = (value: string) => "'" + value.replaceAll("'", "'\\''") + "'";
  try {
    await writeFile(script, `import {fstatSync} from "node:fs";
const mode=process.argv.at(-1);
console.log(JSON.stringify({fifo0:fstatSync(0).isFIFO(),fifo1:fstatSync(1).isFIFO(),socket0:fstatSync(0).isSocket(),socket1:fstatSync(1).isSocket(),args:process.argv.slice(2)}));
if(mode==="exit-37"){process.stderr.write("untrusted fixture diagnostics".repeat(1000));process.exitCode=37;}
if(mode==="hold"){setInterval(()=>{},1000);}
process.stdin.resume();
`);
    await writeFile(launcher, `#!/bin/sh\nexec ${quote(process.execPath)} ${quote(script)} "$@"\n`, { mode: 0o700 });
    await check(launcher);
  } finally { await rm(directory, { recursive: true, force: true }); }
}

const handle = { thread: "11111111-1111-4111-8111-111111111111", run: "22222222-2222-4222-8222-222222222222", epoch: 1 };
const binding = { person: "33333333-3333-4333-8333-333333333333", machine: "44444444-4444-4444-8444-444444444444", ...handle, modelRoute: "managed-route", policyDigest: `sha256:${"b".repeat(64)}` };
function plan() {
  return {
    caseName: "claude_agent cancel after a real effect starts preserves uncertainty and stops execution",
    socket: "/run/hearth-provider-test-owned/control.sock", launcher: { path: "/var/lib/hearth-owned/launcher", sha256: "a".repeat(64) },
    pipeBridge: { path: "/usr/bin/bash", sha256: "d".repeat(64) },
    lease: { claims: { version: 1, issued_at: 100, expires_at: 160, sequence: 1, binding: {
      team: "55555555-5555-4555-8555-555555555555", person: binding.person, machine: binding.machine, ...handle,
      uid: 25000, login: "hthprovider20261018", workspace: "/home/hthprovider20261018/owned", state_directory: "/home/hthprovider20261018/state/run",
      artifact: { name: "owned-acp", sha256: "c".repeat(64) }, policy_sha256: "b".repeat(64), model_route: "managed-route",
    } }, signature: "signed-by-root-driver" },
    workspace: "/home/hthprovider20261018/owned", stateDirectory: "/home/hthprovider20261018/state/run", binding, gatewayPort: 12345,
  };
}
function ack() { return { accepted: true, handle, ready: { handle, workspace_device: 1, workspace_inode: 2, payload_pid: 1234, payload_start_time: "98765", gateway_url: "http://127.0.0.1:1234" } }; }
function stopped() { return { stopped: true, report: { handle, unit: "owned.service", status: "Stopped", local_exit: 0, stderr_bytes: 0, cleanup: { cgroup_empty: true, leader_reaped: true, ipc_closed: true } } }; }

test("managed plan requires matching signed scope, fresh bounded lease and exact selected Claude case", () => {
  assert.equal(parseManagedPlan(plan(), 110).binding.run, handle.run);
  for (const mutate of [
    (value: ReturnType<typeof plan>) => { value.binding = { ...value.binding, person: handle.thread }; },
    (value: ReturnType<typeof plan>) => { value.stateDirectory += "-different"; },
    (value: ReturnType<typeof plan>) => { value.lease.claims.expires_at = 161; },
    (value: ReturnType<typeof plan>) => { value.lease.claims.expires_at = 109; },
    (value: ReturnType<typeof plan>) => { value.lease.claims.issued_at = 111; },
    (value: ReturnType<typeof plan>) => { value.lease.claims.binding.uid = 0; },
    (value: ReturnType<typeof plan>) => { value.caseName = value.caseName.replace("claude_agent", "codex"); },
    (value: ReturnType<typeof plan>) => { value.gatewayPort = 0; },
    (value: ReturnType<typeof plan>) => { value.workspace = "/home/../etc"; },
  ]) { const value = plan(); mutate(value); assert.throws(() => parseManagedPlan(value, 110)); }
  assert.throws(() => parseManagedPlan({ ...plan(), arbitraryPolicy: true }, 110));
  assert.throws(() => parseManagedPlan({ ...plan(), pipeBridge: undefined }, 110));
  assert.throws(() => parseManagedPlan({ ...plan(), pipeBridge: { path: "/bin/sh", sha256: "d".repeat(64) } }, 110));
});

test("root ACK preserves coalesced ACP bytes and rejects oversize, incomplete and invalid JSON", async () => {
  const input = new PassThrough();
  input.end(JSON.stringify(ack()) + '\n{"jsonrpc":"2.0","method":"session/update"}\n');
  assert.deepEqual(await readRootFrame(input), ack());
  let tail = "";
  for await (const chunk of input) tail += chunk.toString();
  assert.equal(tail, '{"jsonrpc":"2.0","method":"session/update"}\n');
  for (const data of ["x".repeat(64 * 1024 + 1) + "\n", '{"accepted":true}', "not-json\n"]) {
    const bad = new PassThrough(); bad.end(data);
    await assert.rejects(readRootFrame(bad));
  }
});

test("root ACK must bind the exact handle and positive kernel identity", () => {
  assert.equal(parseManagedAck(ack(), handle).ready.payload_start_time, "98765");
  assert.throws(() => parseManagedAck({ ...ack(), ready: { ...ack().ready, payload_start_time: 98765 } }, handle));
  assert.throws(() => parseManagedAck({ ...ack(), accepted: false }, handle));
  assert.throws(() => parseManagedAck({ ...ack(), handle: { ...handle, epoch: 2 } }, handle));
  assert.throws(() => parseManagedAck({ ...ack(), ready: { ...ack().ready, handle: { ...handle, run: binding.person } } }, handle));
  assert.throws(() => parseManagedAck({ ...ack(), ready: { ...ack().ready, payload_start_time: undefined } }, handle));
  assert.throws(() => parseManagedAck({ ...ack(), ready: { ...ack().ready, payload_pid: 1 } }, handle));
});

test("only an exact root Stopped receipt with all cleanup proofs completes managed shutdown", () => {
  assertStopped(stopped(), handle);
  for (const field of ["cgroup_empty", "leader_reaped", "ipc_closed"] as const) {
    const value = stopped(); value.report.cleanup[field] = false;
    assert.throws(() => assertStopped(value, handle));
  }
  assert.throws(() => assertStopped({ stopping: true }, handle));
  assert.throws(() => assertStopped({ ...stopped(), report: { ...stopped().report, status: "CleanupUncertain" } }, handle));
  assert.throws(() => assertStopped({ ...stopped(), report: { ...stopped().report, handle: { ...handle, epoch: 2 } } }, handle));
});

test("actor fault refuses relay PID, reused PID, foreign UID and malformed proc records", () => {
  const fields = Array.from({ length: 20 }, () => "0"); fields[0] = "S"; fields[19] = "98765";
  const stat = `1234 (a command with ) spaces) ${fields.join(" ")}`;
  const status = "Name:\tactor\nUid:\t25000\t25000\t25000\t25000\n";
  const ready = parseManagedAck(ack(), handle).ready;
  assertPayloadIdentity(ready, stat, status, 25000, 9999);
  assert.throws(() => assertPayloadIdentity(ready, stat, status, 25000, 1234));
  assert.throws(() => assertPayloadIdentity(ready, stat.replace("98765", "98766"), status, 25000, 9999));
  assert.throws(() => assertPayloadIdentity(ready, stat, status.replaceAll("25000", "25001"), 25000, 9999));
  assert.throws(() => assertPayloadIdentity(ready, stat.replace("1234", "1235"), status, 25000, 9999));
  assert.throws(() => assertPayloadIdentity(ready, "malformed", status, 25000, 9999));
});

test("gateway explicit port remains loopback-only and refuses an occupied port", async () => {
  const reserved = createServer(); reserved.listen(0, "127.0.0.1"); await once(reserved, "listening");
  const address = reserved.address(); assert.ok(address && typeof address !== "string");
  await assert.rejects(gateway(undefined, "qualification-grant", address.port), { code: "EADDRINUSE" });
  await new Promise<void>((resolve, reject) => reserved.close((error) => error ? reject(error) : resolve()));
  const fixture = await gateway(undefined, "qualification-grant", address.port);
  try {
    assert.equal(fixture.url, `http://127.0.0.1:${address.port}`);
    assert.equal((await fetch(fixture.url + "/v1/messages", { method: "POST", headers: { authorization: "Bearer qualification-grant", "content-type": "application/json" }, body: JSON.stringify({ model: "claude-qualification" }) })).status, 200);
    assert.deepEqual(fixture.observed.map(({ model, authorized }) => ({ model, authorized })), [{ model: "claude-qualification", authorized: true }]);
  } finally { await fixture.close(); }
});

test("ACP stream cancellation cannot substitute pipe close for real relay EOF", async () => {
  const relay = new PassThrough();
  const output = managedOutput(relay);
  const eof = once(relay, "end");
  output.destroy();
  await once(output, "close");
  assert.equal(relay.destroyed, false);
  assert.equal(relay.readableEnded, false);
  relay.end("root finishes only after managed cleanup");
  await eof;
  assert.equal(relay.readableEnded, true);
});

test("root transport EOF without a complete stopped receipt never proves cleanup", async () => {
  for (const payload of ["", JSON.stringify(stopped()), JSON.stringify({ stopping: true }) + "\n"]) {
    const input = new PassThrough(); input.end(payload);
    await assert.rejects(readStoppedReceipt(input, handle));
  }
  const input = new PassThrough(); input.end(JSON.stringify(stopped()) + "\n");
  await readStoppedReceipt(input, handle);
});

test("root completion wait covers 25-second service bound but still times out", async (t) => {
  t.mock.timers.enable({ apis: ["setTimeout"] });
  const observed = bounded(new Promise<never>(() => {}), "Root cleanup unproven").then(() => "resolved", () => "timed-out");
  try {
    t.mock.timers.tick(29_999);
    await new Promise<void>((resolve) => setImmediate(resolve));
    assert.equal(await Promise.race([observed, Promise.resolve("waiting")]), "waiting");
    t.mock.timers.tick(5_001);
    assert.equal(await observed, "timed-out");
  } finally {
    t.mock.timers.tick(100_000);
    await observed;
  }
});

test("managed relay receives real FIFOs on fd0/fd1 without evaluating positional arguments", { timeout: 10_000 }, async () => {
  await withRelayProbe(async (launcher) => {
    const pipeline = spawnRelayBridge("/bin/bash", launcher, "probe ; exit 99");
    const { child, exited } = pipeline;
    child.stdin.end();
    try {
      const observed = await readRootFrame(child.stdout) as { fifo0: boolean; fifo1: boolean; args: string[] };
      assert.equal(observed.fifo0, true);
      assert.equal(observed.fifo1, true);
      assert.deepEqual(observed.args, ["relay", "--socket", "probe ; exit 99"]);
      child.stdout.resume();
      assert.deepEqual(await exited, [0, null]);
    } finally { await pipeline.stop(); }
  });
});

test("direct Node stdio remains a socketpair, not the relay's required FIFOs", { timeout: 10_000 }, async () => {
  await withRelayProbe(async (launcher) => {
    const child = spawn(launcher, ["relay", "--socket", "probe"], { env: {}, stdio: ["pipe", "pipe", "pipe"] });
    const exited = once(child, "close"); child.stderr.resume(); child.stdin.end();
    try {
      const observed = await readRootFrame(child.stdout) as { fifo0: boolean; fifo1: boolean; socket0: boolean; socket1: boolean };
      assert.deepEqual([observed.fifo0, observed.fifo1, observed.socket0, observed.socket1], [false, false, true, true]);
      child.stdout.resume();
      assert.deepEqual(await exited, [0, null]);
    } finally { child.kill("SIGKILL"); await exited; }
  });
});

test("FIFO bridge preserves relay exit 37 and retains only bounded generic stderr metadata", { timeout: 10_000 }, async () => {
  await withRelayProbe(async (launcher) => {
    const pipeline = spawnRelayBridge("/bin/bash", launcher, "exit-37");
    pipeline.child.stdin.end(); pipeline.child.stdout.resume();
    try {
      assert.deepEqual(await pipeline.exited, [37, null]);
      assert.deepEqual(pipeline.diagnostics, { bytesObserved: 4096, truncated: true });
    } finally { await pipeline.stop(); }
  });
});

test("stopping a live FIFO pipeline joins its entire owned process group", { timeout: 10_000 }, async () => {
  await withRelayProbe(async (launcher) => {
    const pipeline = spawnRelayBridge("/bin/bash", launcher, "hold");
    try {
      await readRootFrame(pipeline.child.stdout);
      const pid = pipeline.child.pid; assert.ok(pid);
      process.kill(-pid, 0);
      await pipeline.stop();
      assert.deepEqual(await pipeline.exited, [143, null], "Live Bash must catch TERM and reap, not be killed with its children");
      assert.throws(() => process.kill(-pid, 0), { code: "ESRCH" });
    } finally { await pipeline.stop(); }
  });
});

test("pipeline cleanup failure preserves original launch failure as cause and first error", async () => {
  const original = new Error("Original launch admission failed");
  const cleanup = new Error("Root cleanup receipt missing");
  await assert.rejects(cleanupPreservingFailure(original, async () => { throw cleanup; }), (error: unknown) => {
    assert.ok(error instanceof AggregateError);
    assert.equal(error.cause, original);
    assert.deepEqual(error.errors, [original, cleanup]);
    return true;
  });
  await assert.rejects(cleanupPreservingFailure(original, async () => {}), (error: unknown) => error === original);
});

test("root executable pin is measured before either launcher or bridge can run", async () => {
  const path = await realpath("/bin/bash");
  const sha256 = createHash("sha256").update(await readFile(path)).digest("hex");
  await verifyExecutable({ path, sha256 });
  await assert.rejects(verifyExecutable({ path, sha256: "0".repeat(64) }));
});

test("pipeline stop gives stdin EOF a normal exit before any escalation", { timeout: 10_000 }, async () => {
  await withRelayProbe(async (launcher) => {
    const pipeline = spawnRelayBridge("/bin/bash", launcher, "probe");
    try {
      await readRootFrame(pipeline.child.stdout);
      await pipeline.stop();
      assert.deepEqual(await pipeline.exited, [0, null]);
      const pid = pipeline.child.pid; assert.ok(pid);
      assert.throws(() => process.kill(-pid, 0), { code: "ESRCH" });
    } finally { await pipeline.stop(); }
  });
});
