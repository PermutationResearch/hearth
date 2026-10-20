import assert from "node:assert/strict";
import { createHash } from "node:crypto";
import { createReadStream } from "node:fs";
import { readFile, realpath } from "node:fs/promises";
import { networkInterfaces } from "node:os";
import { join } from "node:path";
import { verifyBundle } from "../bundle.ts";

export async function assertNativeBoundary(): Promise<void> {
  assert.equal(process.platform, "linux");
  assert.notEqual(process.getuid?.(), 0);
  assert.ok(Object.values(networkInterfaces()).flat().every((entry) => !entry || entry.internal), "Native qualification requires loopback-only networking");
  const membership = (await readFile("/proc/self/cgroup", "utf8")).split("\n").find((line) => line.startsWith("0::/"));
  assert.ok(membership, "A unified resource cgroup is required");
  const root = join("/sys/fs/cgroup", membership.slice(3));
  const memory = Number((await readFile(join(root, "memory.max"), "utf8")).trim());
  const tasks = Number((await readFile(join(root, "pids.max"), "utf8")).trim());
  const [quota, period] = (await readFile(join(root, "cpu.max"), "utf8")).trim().split(/\s+/).map(Number);
  assert.ok(memory > 0 && memory <= 1200 * 1024 * 1024, "Memory ceiling must be at most 1200 MiB");
  assert.ok(tasks > 0 && tasks <= 128, "Task ceiling must be at most 128");
  assert.ok(quota > 0 && period > 0 && quota / period <= 1.5, "CPU quota must be at most 150%");
}

export async function sha256(path: string): Promise<string> {
  const hash = createHash("sha256");
  for await (const chunk of createReadStream(path)) hash.update(chunk);
  return hash.digest("hex");
}

export async function assertInstalledBundle(): Promise<{ path: string; manifestSha256: string }> {
  const path = process.env.HEARTH_ACP_BUNDLE;
  const expected = process.env.HEARTH_ACP_EXPECT_MANIFEST;
  assert.ok(path && expected, "A pinned installed bundle and expected manifest are required");
  assert.match(expected, /^[a-f0-9]{64}$/);
  assert.equal(await realpath(path), path, "Installed bundle path must be canonical");
  await verifyBundle(path, expected);
  return { path, manifestSha256: expected };
}
