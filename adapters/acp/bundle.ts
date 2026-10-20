import { createHash } from "node:crypto";
import { createReadStream } from "node:fs";
import { lstat, readFile, readdir, readlink, realpath } from "node:fs/promises";
import { isAbsolute, join, posix, relative } from "node:path";
import { z } from "zod";

const digest = z.string().regex(/^[a-f0-9]{64}$/);
const path = z.string().min(1).max(4096).refine((value) => !value.includes("\0") && !value.includes("\\") && !posix.isAbsolute(value) && !value.endsWith("/") && posix.normalize(value) === value && value !== "." && value !== ".." && !value.startsWith("../"));
const entrySchema = z.discriminatedUnion("kind", [
  z.strictObject({ path, kind: z.literal("file"), sha256: digest }),
  z.strictObject({ path, kind: z.literal("symlink"), target: z.string().min(1).max(4096).refine((value) => !value.includes("\0") && !posix.isAbsolute(value)), sha256: digest }),
]);
type BundleEntry = z.infer<typeof entrySchema>;
const manifestSchema = z.strictObject({
  version: z.literal(2), platform: z.literal("linux"), architecture: z.enum(["arm64", "x64"]),
  versions: z.strictObject({ node: z.literal("24.21.0"), acp: z.literal("1.9.0"), codex: z.literal("0.163.0"), claudeAgentSdk: z.literal("0.3.302") }),
  productionAvailable: z.literal(false),
  requirements: z.array(z.string().max(4096)).max(100),
  files: z.array(entrySchema).max(30000).superRefine((entries, context) => {
    const seen = new Set<string>();
    for (const [index, entry] of entries.entries()) {
      if (seen.has(entry.path)) context.addIssue({ code: "custom", path: [index, "path"], message: "Duplicate bundle path" });
      seen.add(entry.path);
    }
  }),
});
export async function hashFile(path: string): Promise<string> {
  const hash = createHash("sha256");
  for await (const chunk of createReadStream(path)) hash.update(chunk);
  return hash.digest("hex");
}
export async function inventory(root: string, directory = root): Promise<BundleEntry[]> {
  const entries: BundleEntry[] = [];
  for (const name of (await readdir(directory)).sort()) {
    const path = join(directory, name);
    const info = await lstat(path);
    if (info.isDirectory()) entries.push(...await inventory(root, path));
    else if (info.isSymbolicLink()) {
      const target = await readlink(path);
      const resolved = relative(root, await realpath(path));
      if (isAbsolute(target) || resolved === ".." || resolved.startsWith("../")) throw new Error("Bundle symlink escapes root");
      entries.push({ path: relative(root, path), kind: "symlink", target, sha256: createHash("sha256").update(`symlink:${target}`, "utf8").digest("hex") });
    } else if (info.isFile()) entries.push({ path: relative(root, path), kind: "file", sha256: await hashFile(path) });
    else throw new Error("Unsupported runtime file");
  }
  return entries;
}

// Operator assembly can verify a freshly generated manifest without an external pin.
// Runtime admission must supply the independent digest from its trusted credential.
export async function verifyBundle(directory: string, expectedManifestSha256?: string) {
  const path = join(directory, "manifest.json");
  if ((await lstat(path)).size > 8 * 1024 * 1024) throw new Error("Bundle manifest exceeds limit");
  const bytes = await readFile(path);
  if (expectedManifestSha256 !== undefined && createHash("sha256").update(bytes).digest("hex") !== digest.parse(expectedManifestSha256)) throw new Error("Bundle manifest does not match trusted admission");
  const manifest = manifestSchema.parse(JSON.parse(bytes.toString("utf8")));
  const actual = (await inventory(directory)).filter((entry) => entry.path !== "manifest.json");
  if (JSON.stringify(actual) !== JSON.stringify(manifest.files)) throw new Error("Bundle integrity mismatch");
  return manifest;
}
