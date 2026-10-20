import { chmod, cp, lstat, mkdir, mkdtemp, readFile, rename, rm, writeFile } from "node:fs/promises";
import { dirname, join, resolve } from "node:path";
import { fileURLToPath } from "node:url";
import { execFileSync } from "node:child_process";
import { z } from "zod";
import { inventory, verifyBundle } from "./bundle.ts";

const files = ["adapter.ts", "backend.ts", "launch.ts", "native-process.ts", "codex.ts", "claude.ts", "server.ts", "bundle.ts", "runtime-admission.ts", "package.json", "package-lock.json", "compatibility.json"];
const versions = { node: "24.21.0", acp: "1.9.0", codex: "0.163.0", claudeAgentSdk: "0.3.302" };

export async function packageRuntime(output: string): Promise<void> {
  if (process.platform !== "linux" || !["arm64", "x64"].includes(process.arch) || process.versions.node !== versions.node) throw new Error("Package with pinned Node 24.21.0 on target Linux architecture");
  const dependencies = execFileSync("/usr/bin/ldd", [process.execPath], { encoding: "utf8", maxBuffer: 32 * 1024 });
  if (dependencies.includes("/nix/")) throw new Error("Use a non-Nix Node runtime; this bundle does not export Nix closures");
  const requirements = dependencies.split("\n").map((line) => line.trim()).filter(Boolean);
  const root = dirname(fileURLToPath(import.meta.url));
  for (const [name, version] of Object.entries({ "@agentclientprotocol/sdk": versions.acp, "@openai/codex": versions.codex, "@anthropic-ai/claude-agent-sdk": versions.claudeAgentSdk })) {
    const installed = z.object({ version: z.string() }).parse(JSON.parse(await readFile(join(root, "node_modules", name, "package.json"), "utf8")));
    if (installed.version !== version) throw new Error("Installed vendor version differs from pinned bundle");
  }
  const out = resolve(output);
  try { await lstat(out); throw new Error("Output already exists"); }
  catch (error) { if (!(error instanceof Error && "code" in error && error.code === "ENOENT")) throw error; }
  const stage = await mkdtemp(join(dirname(out), ".hearth-acp-bundle-"));
  try {
    for (const file of files) await cp(join(root, file), join(stage, file), { errorOnExist: true });
    await cp(join(root, "node_modules"), join(stage, "node_modules"), { recursive: true, verbatimSymlinks: true, errorOnExist: true });
    await mkdir(join(stage, "bin"));
    await cp(process.execPath, join(stage, "bin/node"));
    await chmod(join(stage, "bin/node"), 0o755);
    await writeFile(join(stage, "hearth-acp"), '#!/bin/sh\nset -eu\nroot=$(CDPATH= cd -- "$(dirname -- "$0")" && pwd)\nexec "$root/bin/node" "$root/server.ts" "$@"\n', { mode: 0o755, flag: "wx" });
    const manifest = { version: 2, platform: "linux", architecture: process.arch, versions, productionAvailable: false, requirements, files: await inventory(stage) };
    await writeFile(join(stage, "manifest.json"), JSON.stringify(manifest, null, 2) + "\n", { mode: 0o644, flag: "wx" });
    await verifyBundle(stage);
    // The receiver installs this as root; the dropped guest UID must traverse it.
    await chmod(stage, 0o755);
    await rename(stage, out);
  } catch (error) { await rm(stage, { recursive: true, force: true }); throw error; }
}

if (process.argv[1] && resolve(process.argv[1]) === fileURLToPath(import.meta.url)) {
  const [operation, directory, ...extra] = process.argv.slice(2);
  if (!directory || extra.length || !["build", "verify"].includes(operation ?? "")) throw new Error("Usage: node package-runtime.ts build|verify DIRECTORY");
  if (operation === "build") await packageRuntime(directory);
  else await verifyBundle(resolve(directory));
  process.stdout.write("Offline bundle integrity verified; production availability remains false.\n");
}
