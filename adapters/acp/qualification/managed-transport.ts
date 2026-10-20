// Qualification-side Hearth transport client. Never imported by an adapter/backend.
import assert from "node:assert/strict";
import { spawn } from "node:child_process";
import { createHash } from "node:crypto";
import { once } from "node:events";
import { constants } from "node:fs";
import { lstat, open, readFile, realpath } from "node:fs/promises";
import { dirname, isAbsolute, normalize } from "node:path";
import { PassThrough } from "node:stream";
import type { Readable } from "node:stream";
import { z } from "zod";
import { launchSchema } from "../launch.ts";
import type { Launch } from "../launch.ts";

const absolute = z.string().max(4096).refine((path) => isAbsolute(path) && normalize(path) === path);
const digest = z.string().regex(/^[a-f0-9]{64}$/);
const integer = z.number().int().nonnegative().max(Number.MAX_SAFE_INTEGER);
const positive = integer.positive();
const handleSchema = z.strictObject({ thread: z.uuid(), run: z.uuid(), epoch: positive });
const rootBinding = z.strictObject({
  team: z.uuid(), person: z.uuid(), machine: z.uuid(), ...handleSchema.shape,
  uid: z.literal(25000), login: z.string().regex(/^[a-z_][a-z0-9_-]{0,31}$/),
  workspace: absolute, state_directory: absolute, artifact: z.strictObject({ name: z.string().min(1).max(200), sha256: digest }),
  policy_sha256: digest, model_route: z.string().min(1).max(200),
});
const planSchema = z.strictObject({
  caseName: z.enum(["cancel", "disconnect", "adapter-crash"].map((failure) => `claude_agent ${failure} after a real effect starts preserves uncertainty and stops execution`)),
  socket: absolute, launcher: z.strictObject({ path: absolute, sha256: digest }),
  pipeBridge: z.strictObject({ path: z.literal("/usr/bin/bash"), sha256: digest }),
  lease: z.strictObject({ claims: z.strictObject({ version: z.literal(1), binding: rootBinding, issued_at: integer, expires_at: positive, sequence: positive }), signature: z.string().min(1).max(256) }),
  workspace: absolute, stateDirectory: absolute, binding: launchSchema.shape.binding, gatewayPort: z.number().int().min(1).max(65535),
});
export type ManagedPlan = z.infer<typeof planSchema>;
type Handle = z.infer<typeof handleSchema>;
export function parseManagedPlan(value: unknown, now = Math.floor(Date.now() / 1000)): ManagedPlan {
  const plan = planSchema.parse(value);
  const { claims } = plan.lease;
  assert.ok(claims.issued_at <= now && claims.expires_at > now && claims.expires_at > claims.issued_at && claims.expires_at - claims.issued_at <= 60, "A fresh <=60-second lease is required");
  const b = claims.binding;
  assert.deepEqual(plan.binding, { person: b.person, machine: b.machine, thread: b.thread, run: b.run, epoch: b.epoch, modelRoute: b.model_route, policyDigest: `sha256:${b.policy_sha256}` }, "Managed binding differs from signed scope");
  assert.equal(plan.workspace, b.workspace);
  assert.equal(plan.stateDirectory, b.state_directory);
  return plan;
}

async function protectedParents(path: string): Promise<void> {
  assert.equal(await realpath(path), path, "Protected root path must be canonical");
  for (let parent = dirname(path); ; parent = dirname(parent)) {
    const info = await lstat(parent);
    assert.ok(info.isDirectory() && info.uid === 0 && (info.mode & 0o022) === 0, "Root path parent is not protected");
    if (parent === "/") break;
  }
}
export async function readManagedPlan(path: string): Promise<ManagedPlan> {
  absolute.parse(path);
  await protectedParents(path);
  const file = await open(path, constants.O_RDONLY | constants.O_NOFOLLOW | constants.O_NONBLOCK);
  try {
    const info = await file.stat();
    assert.ok(info.isFile() && info.uid === 0 && (info.mode & 0o222) === 0 && info.size <= 32 * 1024, "Managed plan must be bounded, root-owned and read-only");
    const chunks: Buffer[] = []; let bytes = 0;
    for await (const chunk of file.createReadStream({ autoClose: false })) {
      bytes += chunk.length;
      assert.ok(bytes <= 32 * 1024, "Managed plan exceeds limit"); chunks.push(chunk);
    }
    return parseManagedPlan(JSON.parse(Buffer.concat(chunks).toString("utf8")));
  } finally { await file.close(); }
}

const startTime = z.string().regex(/^[1-9][0-9]*$/);
const ackSchema = z.strictObject({
  accepted: z.literal(true), handle: handleSchema,
  ready: z.strictObject({ handle: handleSchema, workspace_device: integer, workspace_inode: positive, payload_pid: positive.min(2), payload_start_time: startTime, gateway_url: launchSchema.shape.gateway.shape.url }),
});
type Ready = z.infer<typeof ackSchema>["ready"];
export function parseManagedAck(value: unknown, handle: Handle) {
  const ack = ackSchema.parse(value);
  assert.deepEqual(ack.handle, handle, "Root ACK handle mismatch");
  assert.deepEqual(ack.ready.handle, handle, "Root ready handle mismatch");
  return ack;
}
const stoppedSchema = z.strictObject({ stopped: z.literal(true), report: z.strictObject({
  handle: handleSchema, unit: z.string().min(1).max(200), status: z.literal("Stopped"), local_exit: z.number().int().nullable(), stderr_bytes: integer,
  cleanup: z.strictObject({ cgroup_empty: z.literal(true), leader_reaped: z.literal(true), ipc_closed: z.literal(true) }),
}) });
export function assertStopped(value: unknown, handle: Handle): void {
  const response = stoppedSchema.parse(value);
  assert.deepEqual(response.report.handle, handle, "Root stopped receipt handle mismatch");
}

// Consume exactly one bounded ACK, retaining bytes already coalesced with ACP.
export async function readRootFrame(input: Readable): Promise<unknown> {
  let bytes = 0; const chunks: Buffer[] = [];
  for await (const raw of input.iterator({ destroyOnReturn: false })) {
    const chunk = Buffer.from(raw); const end = chunk.indexOf(10);
    const part = end < 0 ? chunk : chunk.subarray(0, end);
    bytes += part.length;
    assert.ok(bytes <= 64 * 1024, "Root response exceeds limit"); chunks.push(part);
    if (end >= 0) {
      if (end + 1 < chunk.length) input.unshift(chunk.subarray(end + 1));
      try { return JSON.parse(Buffer.concat(chunks).toString("utf8")); }
      catch { throw new Error("Invalid root response JSON"); }
    }
  }
  throw new Error("Root response ended before newline");
}
export async function readStoppedReceipt(input: Readable, handle: Handle): Promise<void> {
  assertStopped(await readRootFrame(input), handle);
}

export function assertPayloadIdentity(ready: Ready, stat: string, status: string, uid: number, relayPid: number | undefined): void {
  assert.notEqual(ready.payload_pid, relayPid, "Actor fault must never target the relay");
  const end = stat.lastIndexOf(") ");
  assert.ok(end > 0, "Malformed payload process stamp");
  const fields = stat.slice(end + 2).trim().split(/\s+/);
  assert.equal(Number(stat.slice(0, stat.indexOf(" "))), ready.payload_pid, "Payload PID differs");
  assert.equal(fields[19], ready.payload_start_time, "Payload PID was reused");
  assert.ok(!["Z", "X"].includes(fields[0]), "Payload is not running");
  const observed = status.split("\n").find((line) => line.startsWith("Uid:\t"))?.trim().split(/\s+/).slice(1);
  assert.deepEqual(observed, Array(4).fill(String(uid)), "Payload UID differs");
}

export async function bounded<T>(work: Promise<T>, label: string, milliseconds = 35_000): Promise<T> {
  let timer: NodeJS.Timeout | undefined;
  try { return await Promise.race([work, new Promise<never>((_resolve, reject) => { timer = setTimeout(() => reject(new Error(label)), milliseconds); })]); }
  finally { clearTimeout(timer); }
}
// ACP cancellation may destroy its stream; it must not erase root relay EOF evidence.
export function managedOutput(input: Readable): PassThrough {
  const output = new PassThrough();
  input.pipe(output);
  output.once("close", () => { input.unpipe(output); input.resume(); });
  input.once("error", (error) => output.destroy(error));
  return output;
}
export async function verifyExecutable(pin: { path: string; sha256: string }): Promise<void> {
  await protectedParents(pin.path);
  const file = await open(pin.path, constants.O_RDONLY | constants.O_NOFOLLOW | constants.O_NONBLOCK);
  try {
    const info = await file.stat();
    assert.ok(info.isFile() && info.uid === 0 && (info.mode & 0o022) === 0 && (info.mode & 0o111) !== 0, "Launcher is not root-owned immutable executable");
    const hash = createHash("sha256");
    for await (const chunk of file.createReadStream({ autoClose: false })) hash.update(chunk);
    assert.equal(hash.digest("hex"), pin.sha256, "Executable pin mismatch");
  } finally { await file.close(); }
}

export async function cleanupPreservingFailure(original: unknown, cleanup: () => Promise<void>): Promise<never> {
  try { await cleanup(); }
  catch (error) { throw new AggregateError([original, error], "Managed relay failed; cleanup also failed", { cause: original }); }
  throw original;
}
function groupExists(pid: number): boolean {
  try { process.kill(-pid, 0); return true; }
  catch (error) { if (error instanceof Error && "code" in error && error.code === "ESRCH") return false; throw error; }
}

export function spawnRelayBridge(bridge: string, launcher: string, socket: string) {
  // Node pipes are socketpairs. cat gives the production relay actual FIFO fd0/fd1.
  // macOS source-only probes use its fixed /bin/cat; Linux always uses /usr/bin/cat.
  const cat = process.platform === "darwin" ? "/bin/cat" : "/usr/bin/cat";
  // Background wait lets Bash catch TERM promptly, then reap its pipeline before exit.
  // Preserve stdin explicitly: noninteractive background jobs otherwise get /dev/null.
  const pipeline = `trap 'trap "" TERM; kill -TERM -- -$$; wait; exit 143' TERM
exec 3<&0
${cat} <&3 3<&- | "$1" relay --socket "$2" 3<&- | ${cat} 3<&- &
job=$!
exec 3<&-
wait "$job"
status=$?
wait
exit "$status"`;
  const child = spawn(bridge, ["-o", "pipefail", "-c", pipeline, "hearth-managed-relay", launcher, socket], {
    env: {}, detached: true, stdio: ["pipe", "pipe", "pipe"],
  });
  const exited = once(child, "close"); void exited.catch(() => {});
  let leaderExited = false;
  child.once("exit", () => { leaderExited = true; });
  const eof = once(child.stdout, "end"); void eof.catch(() => {});
  const diagnostics = { bytesObserved: 0, truncated: false };
  child.stderr.on("data", (chunk: Buffer) => {
    diagnostics.truncated ||= diagnostics.bytesObserved + chunk.length > 4096;
    diagnostics.bytesObserved = Math.min(4096, diagnostics.bytesObserved + chunk.length);
  });
  child.stdin.on("error", () => {});
  async function exitedWithin(milliseconds: number): Promise<boolean> {
    let timer: NodeJS.Timeout | undefined;
    try {
      return await Promise.race([exited.then(() => true), new Promise<boolean>((resolve) => { timer = setTimeout(() => resolve(false), milliseconds); })]);
    } finally { clearTimeout(timer); }
  }
  const supervisorAlive = () => !leaderExited && child.exitCode === null && child.signalCode === null;
  let stopped: Promise<void> | undefined;
  function stop(): Promise<void> {
    stopped ??= (async () => {
      child.stdin.end(); child.stdout.resume();
      const pid = child.pid;
      if (!await exitedWithin(1000)) {
        // Only the live direct-child handle receives TERM; its trap owns group signalling/reap.
        if (supervisorAlive()) child.kill("SIGTERM");
        if (!await exitedWithin(3000)) {
          // Never signal a PGID after Bash exits: it could have been reused.
          if (pid && supervisorAlive()) {
            try { process.kill(-pid, "SIGKILL"); }
            catch (error) { if (!(error instanceof Error && "code" in error && error.code === "ESRCH")) throw error; }
          }
          await bounded(exited, "Owned relay pipeline did not join; cleanup is unproven", 1000);
        }
      }
      // Probes only after supervisor exit; no further TERM/KILL even if a group remains.
      const deadline = performance.now() + 3000;
      while (pid && groupExists(pid)) {
        if (performance.now() >= deadline) throw new Error("Owned relay pipeline group cleanup is unproven");
        await new Promise<void>((resolve) => setTimeout(resolve, 20));
      }
    })();
    return stopped;
  }
  return { child, exited, eof, diagnostics, stop };
}

async function verifiedRelay(plan: ManagedPlan) {
  await verifyExecutable(plan.launcher);
  await verifyExecutable(plan.pipeBridge);
  await protectedParents(plan.socket);
  const socket = await lstat(plan.socket);
  assert.ok(socket.isSocket() && socket.uid === 0, "Root-owned control socket required");
  return spawnRelayBridge(plan.pipeBridge.path, plan.launcher.path, plan.socket);
}
async function writeFrame(output: NodeJS.WritableStream, value: unknown): Promise<void> {
  const frame = JSON.stringify(value) + "\n";
  assert.ok(Buffer.byteLength(frame) <= 16 * 1024, "Root request exceeds limit");
  await new Promise<void>((resolve, reject) => output.write(frame, (error?: Error | null) => error ? reject(error) : resolve()));
}
async function management(plan: ManagedPlan, handle: Handle, op: "wait_stopped" | "stop_and_wait", reason?: "Cancelled" | "Shutdown"): Promise<void> {
  const relay = await verifiedRelay(plan);
  const { child, exited, eof } = relay;
  try {
    await bounded((async () => {
      await writeFrame(child.stdin, { op, handle, ...(reason ? { reason } : {}) }); child.stdin.end();
      await readStoppedReceipt(child.stdout, handle);
    })(), "Root cleanup receipt timed out");
    child.stdout.resume();
    const [, [code, signal]] = await bounded(Promise.all([eof, exited]), "Management relay did not reach EOF and exit");
    assert.equal(code, 0, "Management relay failed"); assert.equal(signal, null);
  } catch (error) { await cleanupPreservingFailure(error, relay.stop); }
  await relay.stop();
}

export async function openManagedTransport(plan: ManagedPlan, launch: Launch) {
  assert.equal(process.getuid?.(), plan.lease.claims.binding.uid, "Managed fixture must run as the signed person");
  assert.deepEqual(launch.binding, plan.binding);
  assert.equal(launch.provider, "claude_agent"); assert.equal(launch.workspace, plan.workspace); assert.equal(launch.stateDirectory, plan.stateDirectory);
  const handle = handleSchema.parse({ thread: plan.binding.thread, run: plan.binding.run, epoch: plan.binding.epoch });
  const relay = await verifiedRelay(plan);
  const { child, exited, eof } = relay;
  try {
    const ack = parseManagedAck(await bounded((async () => {
      await writeFrame(child.stdin, { op: "launch", lease: plan.lease, launch_document: launch });
      return await readRootFrame(child.stdout);
    })(), "Root launch ACK timed out"), handle);
    assert.notEqual(ack.ready.payload_pid, child.pid, "Actor must differ from relay");
    const output = managedOutput(child.stdout);
    let joined: Promise<void> | undefined;
    async function waitStopped(): Promise<void> {
      joined ??= (async () => {
        try {
        const [, [code, signal]] = await bounded(Promise.all([eof, exited]), "ACP relay did not reach EOF and exit");
        assert.equal(code, 0, "ACP relay failed"); assert.equal(signal, null);
        await management(plan, handle, "wait_stopped");
        } catch (error) { await cleanupPreservingFailure(error, relay.stop); }
        await relay.stop();
      })();
      return joined;
    }
    return {
      child, exited, output,
      async disconnect() { child.stdin.end(); child.stdout.resume(); await waitStopped(); },
      async cancel() {
        try { await management(plan, handle, "stop_and_wait", "Cancelled"); }
        catch (error) { await cleanupPreservingFailure(error, relay.stop); }
        child.stdin.end();
      },
      async crash() {
        const [stat, status] = await Promise.all([readFile(`/proc/${ack.ready.payload_pid}/stat`, "utf8"), readFile(`/proc/${ack.ready.payload_pid}/status`, "utf8")]);
        assertPayloadIdentity(ack.ready, stat, status, plan.lease.claims.binding.uid, child.pid);
        process.kill(ack.ready.payload_pid, "SIGKILL");
        child.stdin.end(); child.stdout.resume(); await waitStopped();
      },
      async close() {
        if (joined) { await joined; return; }
        try { await management(plan, handle, "stop_and_wait", "Shutdown"); }
        catch (error) { await cleanupPreservingFailure(error, relay.stop); }
        child.stdin.end(); child.stdout.resume(); await waitStopped();
      },
    };
  } catch (error) {
    child.stdin.end(); child.stdout.resume();
    return await cleanupPreservingFailure(error, async () => {
      const results = await Promise.allSettled([management(plan, handle, "stop_and_wait", "Shutdown"), relay.stop()]);
      const failures = results.filter((result): result is PromiseRejectedResult => result.status === "rejected").map((result) => result.reason);
      if (failures.length) throw new AggregateError(failures, "Root/pipeline cleanup is unproven");
    });
  }
}
