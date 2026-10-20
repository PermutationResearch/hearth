import assert from "node:assert/strict";
import { createHash } from "node:crypto";
import { mkdtemp, realpath, rm, symlink, writeFile } from "node:fs/promises";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { test } from "node:test";
import { inventory, verifyBundle } from "./bundle.ts";

for (const defect of ["changed", "missing", "escape"] as const) {
  test(`offline verifier refuses ${defect} runtime files`, async () => {
    const root = await mkdtemp(join(tmpdir(), "hearth-offline-"));
    try {
      const data = "pinned runtime";
      const manifest = { version: 2, platform: "linux", architecture: "arm64", versions: { node: "24.21.0", acp: "1.9.0", codex: "0.163.0", claudeAgentSdk: "0.3.302" }, productionAvailable: false, requirements: [], files: [{ path: "server.ts", kind: "file", sha256: createHash("sha256").update(data).digest("hex") }] };
      await writeFile(join(root, "server.ts"), data);
      await writeFile(join(root, "manifest.json"), JSON.stringify(manifest));
      await verifyBundle(root);
      if (defect === "changed") await writeFile(join(root, "server.ts"), "unreviewed");
      else if (defect === "missing") await rm(join(root, "server.ts"));
      else { await rm(join(root, "server.ts")); await symlink("/etc/hosts", join(root, "server.ts")); }
      await assert.rejects(verifyBundle(root));
    } finally { await rm(root, { recursive: true, force: true }); }
  });
}

for (const defect of ["mismatch", "rewritten-manifest"] as const) {
  test(`trusted bundle pin refuses ${defect} even with internally consistent files`, async () => {
    const root = await mkdtemp(join(tmpdir(), "hearth-pinned-bundle-"));
    const digest = (value: string) => createHash("sha256").update(value).digest("hex");
    try {
      let data = "reviewed runtime";
      const manifest = { version: 2, platform: "linux", architecture: "arm64", versions: { node: "24.21.0", acp: "1.9.0", codex: "0.163.0", claudeAgentSdk: "0.3.302" }, productionAvailable: false, requirements: [], files: [{ path: "server.ts", kind: "file", sha256: digest(data) }] };
      const initial = JSON.stringify(manifest);
      await writeFile(join(root, "server.ts"), data);
      await writeFile(join(root, "manifest.json"), initial);
      if (defect === "rewritten-manifest") {
        data = "substituted runtime";
        manifest.files[0].sha256 = digest(data);
        await writeFile(join(root, "server.ts"), data);
        await writeFile(join(root, "manifest.json"), JSON.stringify(manifest));
      }
      await verifyBundle(root);
      await assert.rejects(verifyBundle(root, defect === "mismatch" ? "0".repeat(64) : digest(initial)));
    } finally { await rm(root, { recursive: true, force: true }); }
  });
}

for (const direction of ["link-to-file", "file-to-link"] as const) {
  test(`bundle verification refuses ${direction} even when leaf hashes match`, async () => {
    const root = await realpath(await mkdtemp(join(tmpdir(), "hearth-bundle-kind-")));
    try {
      await writeFile(join(root, "server.ts"), "reviewed target");
      if (direction === "link-to-file") await symlink("server.ts", join(root, "entry"));
      else await writeFile(join(root, "entry"), "symlink:server.ts");
      const manifest = { version: 2, platform: "linux", architecture: "arm64", versions: { node: "24.21.0", acp: "1.9.0", codex: "0.163.0", claudeAgentSdk: "0.3.302" }, productionAvailable: false, requirements: [], files: await inventory(root) };
      await writeFile(join(root, "manifest.json"), JSON.stringify(manifest));
      await verifyBundle(root);
      await rm(join(root, "entry"));
      if (direction === "link-to-file") await writeFile(join(root, "entry"), "symlink:server.ts");
      else await symlink("server.ts", join(root, "entry"));
      await assert.rejects(verifyBundle(root));
    } finally { await rm(root, { recursive: true, force: true }); }
  });
}

for (const defect of ["legacy", "file-target", "link-target-missing", "duplicate", "noncanonical-path"] as const) {
  test(`manifest v2 refuses ${defect} records`, async () => {
    const root = await mkdtemp(join(tmpdir(), "hearth-bundle-record-"));
    try {
      const data = "reviewed runtime";
      await writeFile(join(root, "server.ts"), data);
      const entry = { path: "server.ts", kind: "file", sha256: createHash("sha256").update(data).digest("hex") };
      const files: Record<string, unknown>[] = [{ ...entry }];
      if (defect === "file-target") files[0].target = "server.ts";
      else if (defect === "link-target-missing") files[0].kind = "symlink";
      else if (defect === "duplicate") files.push({ ...entry });
      const paths = defect === "noncanonical-path" ? ["./server.ts", "a/../server.ts", "a//server.ts", "../server.ts", "/server.ts", "server.ts/", "a\\server.ts", "server.ts\0"] : ["server.ts"];
      for (const path of paths) {
        files[0].path = path;
        const manifest = { version: defect === "legacy" ? 1 : 2, platform: "linux", architecture: "arm64", versions: { node: "24.21.0", acp: "1.9.0", codex: "0.163.0", claudeAgentSdk: "0.3.302" }, productionAvailable: false, requirements: [], files };
        await writeFile(join(root, "manifest.json"), JSON.stringify(manifest));
        await assert.rejects(verifyBundle(root));
      }
    } finally { await rm(root, { recursive: true, force: true }); }
  });
}
