import assert from "node:assert/strict";
import { test } from "node:test";
import { NativeProcess } from "./native-process.ts";

for (const scenario of ["oversized", "unknown-response", "duplicate-request", "exit"] as const) {
  test(`native ${scenario} rejects pending work instead of reporting success`, { timeout: 10_000, skip: process.platform !== "linux" && "Linux process-group contract" }, async () => {
    const failed = Promise.withResolvers<Error>();
    const code = scenario === "oversized" ? `process.stdin.once('data',()=>process.stdout.write('x'.repeat(1048577)))`
      : scenario === "unknown-response" ? `process.stdin.once('data',()=>console.log(JSON.stringify({id:999,result:{}})))`
      : scenario === "duplicate-request" ? `process.stdin.once('data',()=>{const s=JSON.stringify({id:'approval',method:'requestApproval'})+'\\n';process.stdout.write(s+s)})`
      : `process.stdin.once('data',()=>process.exit(0))`;
    let callbacks = 0;
    const native = new NativeProcess(process.execPath, ["-e", code], process.cwd(), {}, async () => { callbacks++; await failed.promise; }, failed.resolve);
    try {
      await assert.rejects(native.request("turn/start", {}));
      await failed.promise;
      if (scenario === "duplicate-request") assert.equal(callbacks, 1);
    } finally { await native.close(); }
  });
}

test("closing an active native process rejects its pending request and joins it", { timeout: 10_000, skip: process.platform !== "linux" && "Linux process-group contract" }, async () => {
  const arrived = Promise.withResolvers<void>();
  const native = new NativeProcess(process.execPath, ["-e", `process.stdin.once('data',()=>console.log(JSON.stringify({method:'pending'})))`], process.cwd(), {}, async () => arrived.resolve(), () => {});
  const pending = native.request("turn/start", {});
  void pending.catch(() => {});
  await arrived.promise;
  await native.close();
  await assert.rejects(pending, /stopped/);
  assert.notEqual(native.child.signalCode, null);
});
