// @vitest-environment node
import { describe, expect, it } from "vitest";
import { ago, createBody, nameProblem, sshFingerprint, stateBadge, vscodeUrl } from "../src/format";

describe("sshFingerprint", () => {
  it("matches ssh-keygen -l", async () => {
    // ssh-keygen -lf on this key printed SHA256:o858ufqnUq4lIkyF4ldBJzjAIVz0mWf7wOJeBkgEVjc
    const key = "ssh-ed25519 AAAAC3NzaC1lZDI1NTE5AAAAIJprFGUfxihzct4hzVMApRzR2/uXd8ZQHi6AMttkqfYj vector";
    expect(await sshFingerprint(key)).toBe("SHA256:o858ufqnUq4lIkyF4ldBJzjAIVz0mWf7wOJeBkgEVjc");
  });

  it("returns null for something that is not a key line", async () => {
    expect(await sshFingerprint("ssh-ed25519")).toBeNull();
    expect(await sshFingerprint("ssh-ed25519 not*base64")).toBeNull();
  });
});

describe("names", () => {
  it("follows the host's rule", () => {
    for (const ok of ["dev", "a", "web-2", "x".repeat(40)]) expect(nameProblem(ok), ok).toBeNull();
    for (const bad of ["", "Dev", "2dev", "dev-", "de_v", "dev.x", "x".repeat(41)]) expect(nameProblem(bad), bad).not.toBeNull();
  });
});

describe("stateBadge", () => {
  it("calls out stops nobody asked for", () => {
    expect(stateBadge({ state: "running", last_stop: null }).tone).toBe("ok");
    expect(stateBadge({ state: "stopped", last_stop: "clean" }).tone).toBe("idle");
    expect(stateBadge({ state: "stopped", last_stop: "crashed" }).tone).toBe("warn");
    expect(stateBadge({ state: "stopped", last_stop: "forced" }).note).toMatch(/killed/);
    expect(stateBadge({ state: "creating", last_stop: null }).label).toBe("Creating");
  });
});

describe("createBody", () => {
  const base = { name: "dev", image: "ubuntu", vcpus: "2", mem_mib: "1024", disk_gib: "" };
  it("leaves the disk out when empty so the server uses the image's size", () => {
    expect(createBody(base).body).toEqual({ name: "dev", image: "ubuntu", vcpus: 2, mem_mib: 1024 });
    expect(createBody({ ...base, disk_gib: "20" }).body?.disk_gib).toBe(20);
  });
  it("refuses bad input field by field", () => {
    const { body, errors } = createBody({ name: "Dev", image: "", vcpus: "0", mem_mib: "12", disk_gib: "1.5" });
    expect(body).toBeUndefined();
    expect(Object.keys(errors).sort()).toEqual(["disk_gib", "image", "mem_mib", "name", "vcpus"]);
  });
});

it("reads a timestamp slightly ahead of this clock as now, not the future", () => {
  const now = 1_800_000_000_000;
  expect(ago(now / 1000 + 2, now)).toBe("now");
  expect(ago(now / 1000 - 120, now)).toBe("2 minutes ago");
});

it("builds the VS Code Remote-SSH link from the ssh config's host name", () => {
  expect(vscodeUrl("acme", "dev")).toBe("vscode://vscode-remote/ssh-remote+dev.acme.hearth/root");
});
