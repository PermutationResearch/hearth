// @vitest-environment node
import { describe, expect, it } from "vitest";
import { ago, bytes, fromNow, clientName, percent, shortAgo, createBody, isWorkdir, nameProblem, sshFingerprint, stateBadge, size, vscodeUrl, compactTokens, readableError } from "../src/format";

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

describe("usage figures", () => {
  it("shows an unknown disk size as pending", () => {
    expect(size({ vcpus: 2, mem_mib: 1024, disk_gib: null })).toBe("2 vCPU · 1 GiB · disk size pending");
  });

  it("counts bytes in binary units, with a decimal only below ten", () => {
    expect(bytes(512)).toBe("512 B");
    expect(bytes(612 * 2 ** 20)).toBe("612 MiB");
    expect(bytes(4.14 * 2 ** 30)).toBe("4.1 GiB");
    expect(bytes(2 ** 30)).toBe("1 GiB");
    expect(bytes(12.6 * 2 ** 30)).toBe("13 GiB");
  });

  it("gives small CPU shares a decimal", () => {
    expect(percent(0.44)).toBe("0.4%");
    expect(percent(7.5)).toBe("7.5%");
    expect(percent(62.4)).toBe("62%");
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
  it("sends a template in place of an image, never both", () => {
    expect(createBody({ ...base, image: "", template: "base" }).body).toEqual({ name: "dev", template: "base", vcpus: 2, mem_mib: 1024 });
    expect(createBody({ ...base, image: "", template: "" }).errors.image).toMatch(/image or a template/);
  });
});

it("says when something still to come happens, and a past time as ago does", () => {
  const now = 1_800_000_000_000;
  expect(fromNow(now / 1000 + 55 * 60, now)).toBe("in 55 minutes");
  expect(fromNow(now / 1000 + 2 * 3600, now)).toBe("in 2 hours");
  expect(fromNow(now / 1000 - 120, now)).toBe("2 minutes ago");
});

it("reads a timestamp slightly ahead of this clock as now, not the future", () => {
  const now = 1_800_000_000_000;
  expect(ago(now / 1000 + 2, now)).toBe("now");
  expect(ago(now / 1000 - 120, now)).toBe("2 minutes ago");
});

it("builds the VS Code Remote-SSH link from the ssh config's host name, opened in your home", () => {
  expect(vscodeUrl("acme", "dev", "alice")).toBe("vscode://vscode-remote/ssh-remote+dev.acme.hearth/home/alice");
  expect(vscodeUrl("acme", "dev", null), "no login yet: no path, never root's home").toBe(
    "vscode://vscode-remote/ssh-remote+dev.acme.hearth",
  );
});

it("accepts an absolute working directory or your home", () => {
  for (const ok of ["/srv/app", "~", "~/proj"]) expect(isWorkdir(ok), ok).toBe(true);
  for (const bad of ["", "proj", "~proj", "./x"]) expect(isWorkdir(bad), bad).toBe(false);
});

describe("clientName", () => {
  it("names the CLI, browsers and their systems", () => {
    expect(clientName("hearth/0.1.0")).toBe("Hearth CLI (hearth/0.1.0)");
    expect(
      clientName("Mozilla/5.0 (Macintosh; Intel Mac OS X 10_15_7) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/141.0 Safari/537.36"),
    ).toBe("Chrome on macOS");
    expect(
      clientName("Mozilla/5.0 (iPhone; CPU iPhone OS 18_0 like Mac OS X) AppleWebKit/605.1.15 (KHTML, like Gecko) Version/18.0 Mobile/15E148 Safari/604.1"),
      "an iPhone mentions Mac OS X",
    ).toBe("Safari on iOS");
    expect(clientName("Mozilla/5.0 (X11; Linux x86_64; rv:140.0) Gecko/20100101 Firefox/140.0")).toBe("Firefox on Linux");
    expect(clientName(null)).toBe("Unknown client");
  });
});

describe("shortAgo", () => {
  it("says how long ago in the fewest characters", () => {
    const now = 1_800_000_000_000;
    expect(shortAgo(now / 1000 - 5, now)).toBe("now");
    expect(shortAgo(now / 1000 + 30, now), "a clock a little ahead").toBe("now");
    expect(shortAgo(now / 1000 - 125, now)).toBe("2m");
    expect(shortAgo(now / 1000 - 3 * 3600, now)).toBe("3h");
    expect(shortAgo(now / 1000 - 2 * 86400, now)).toBe("2d");
  });
});

describe("compactTokens", () => {
  it("shortens a token count for a meta line", () => {
    expect([0, 999, 1000, 9566, 12_400, 999_999, 1_250_000].map(compactTokens)).toEqual(["0", "999", "1k", "9.6k", "12k", "1M", "1.3M"]);
  });
});

describe("readableError", () => {
  it("reads the message of an error object embedded in a provider's text", () => {
    const text = 'provider stream error: {"code":"usage_limit_exceeded","message":"The user reached their usage limit.","param":null}';
    expect(readableError(text)).toEqual({ message: "The user reached their usage limit.", code: "usage_limit_exceeded" });
    expect(readableError('failed: {"error":{"message":"Bad key","code":"auth"}}')).toEqual({ message: "Bad key", code: "auth" });
  });

  it("leaves text without one as it is", () => {
    for (const text of ['{"_unparsed":""}', "plain words", "half {json", ""]) expect(readableError(text)).toEqual({ message: text, code: null });
  });
});

