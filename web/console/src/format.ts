import type { Machine } from "./types";

export const MAX_NAME_LEN = 40;

const NAME_PATTERN = /^[a-z][a-z0-9-]*$/;
const WHITESPACE = /\s+/;
const BASE64_PADDING = /=+$/;
const INTEGER = /^\d+$/;
const HEARTH_USER_AGENT = /^hearth\/\S+/;

/** The host's name rule (hearth-host `names::validate`); null when valid. */
export function nameProblem(name: string): string | null {
  if (name === "") return "Enter a name.";
  if (name.length > MAX_NAME_LEN) return `Use at most ${MAX_NAME_LEN} characters.`;
  if (!NAME_PATTERN.test(name)) return "Use a-z, 0-9 and '-', starting with a letter.";
  if (name.endsWith("-")) return "Don't end with '-'.";
  return null;
}

export interface Badge {
  label: string;
  tone: "ok" | "idle" | "busy" | "warn";
  /** Why it is in this state, when that is worth saying. */
  note?: string;
}

export function stateBadge(m: Pick<Machine, "state" | "last_stop">): Badge {
  switch (m.state) {
    case "running":
      return { label: "Running", tone: "ok" };
    case "creating":
      return { label: "Creating", tone: "busy" };
    case "stopped":
      if (m.last_stop === "crashed") return { label: "Stopped", tone: "warn", note: "The VM exited without being asked." };
      if (m.last_stop === "forced") return { label: "Stopped", tone: "warn", note: "The guest did not shut down in time and was killed." };
      return { label: "Stopped", tone: "idle" };
    default:
      return { label: m.state, tone: "warn" };
  }
}

export function memory(mib: number): string {
  return mib % 1024 === 0 ? `${mib / 1024} GiB` : `${mib} MiB`;
}

/** Bytes in the host's binary units: "612 MiB", "4.1 GiB". */
export function bytes(n: number): string {
  const units = ["B", "KiB", "MiB", "GiB", "TiB"];
  let value = n;
  let unit = 0;
  while (value >= 1024 && unit < units.length - 1) {
    value /= 1024;
    unit++;
  }
  // One decimal below 10, as "4.1 GiB"; whole numbers above.
  const shown = value < 10 && unit > 0 ? Math.round(value * 10) / 10 : Math.round(value);
  return `${shown} ${units[unit]}`;
}

/** "9.6k", "1.2M": a token count short enough for a meta line. */
export function compactTokens(n: number): string {
  if (n < 1000) return String(n);
  const [value, unit] = n < 999_500 ? [n / 1000, "k"] : [n / 1_000_000, "M"];
  return `${value < 10 ? Math.round(value * 10) / 10 : Math.round(value)}${unit}`;
}

/** A provider error as a person reads it: the message of an error object
 * embedded in the text (`{"code": …, "message": …}` or `{"error": {…}}`),
 * with its code. Text without one comes back as it is. */
export function readableError(text: string): { message: string; code: string | null } {
  const start = text.indexOf("{");
  if (start >= 0) {
    try {
      const value: unknown = JSON.parse(text.slice(start));
      const root = value as { message?: unknown; code?: unknown; error?: { message?: unknown; code?: unknown } };
      const error = root.error && typeof root.error === "object" ? root.error : root;
      if (typeof error.message === "string" && error.message.trim()) {
        return { message: error.message.trim(), code: typeof error.code === "string" ? error.code : null };
      }
    } catch {
      // Not one JSON object after all: show the text as it is.
    }
  }
  return { message: text, code: null };
}

/** A CPU share: "0.4%", "7.5%", "62%". */
export function percent(p: number): string {
  return p < 10 ? `${Math.round(p * 10) / 10}%` : `${Math.round(p)}%`;
}

export function size(m: Pick<Machine, "vcpus" | "mem_mib" | "disk_gib">): string {
  return `${m.vcpus} vCPU · ${memory(m.mem_mib)} · ${m.disk_gib == null ? "disk size pending" : `${m.disk_gib} GiB disk`}`;
}

export function minutes(n: number): string {
  if (n % 60 === 0) return n === 60 ? "1 hour" : `${n / 60} hours`;
  return n === 1 ? "1 minute" : `${n} minutes`;
}

const relative = new Intl.RelativeTimeFormat("en", { numeric: "auto" });

export function ago(unixSeconds: number, now = Date.now()): string {
  let seconds = Math.round(unixSeconds - now / 1000);
  // The server's clock may run a little ahead of this one; that is "now".
  if (seconds > 0 && seconds < 60) seconds = 0;
  const steps: [Intl.RelativeTimeFormatUnit, number][] = [
    ["day", 86400],
    ["hour", 3600],
    ["minute", 60],
  ];
  for (const [unit, length] of steps) {
    if (Math.abs(seconds) >= length) return relative.format(Math.round(seconds / length), unit);
  }
  return relative.format(seconds, "second");
}

/** When something still to come happens: "in 55 minutes", "in 2 hours". A
 * time already past reads as [`ago`] does. */
export function fromNow(unixSeconds: number, now = Date.now()): string {
  const seconds = Math.round(unixSeconds - now / 1000);
  if (seconds < 60) return ago(unixSeconds, now);
  const steps: [Intl.RelativeTimeFormatUnit, number][] = [
    ["day", 86400],
    ["hour", 3600],
    ["minute", 60],
  ];
  for (const [unit, length] of steps) {
    if (seconds >= length) return relative.format(Math.round(seconds / length), unit);
  }
  return relative.format(seconds, "second");
}

/** A sidebar's "5m", "3h", "2d": how long ago, in the fewest characters. */
export function shortAgo(unixSeconds: number, now = Date.now()): string {
  const seconds = Math.max(0, Math.round(now / 1000 - unixSeconds));
  if (seconds < 60) return "now";
  if (seconds < 3600) return `${Math.floor(seconds / 60)}m`;
  if (seconds < 86400) return `${Math.floor(seconds / 3600)}h`;
  return `${Math.floor(seconds / 86400)}d`;
}

export function timestamp(unixSeconds: number): string {
  return new Date(unixSeconds * 1000).toISOString().replace("T", " ").slice(0, 19) + " UTC";
}

/** OpenSSH's `SHA256:` fingerprint of a public key line ("type base64 [comment]").
 * Null when the key is not a key line, or when the browser offers no SubtleCrypto
 * (it does only on https or localhost). */
export async function sshFingerprint(publicKey: string): Promise<string | null> {
  const blob = publicKey.trim().split(WHITESPACE)[1];
  if (!blob || !globalThis.crypto?.subtle) return null;
  let bytes: Uint8Array<ArrayBuffer>;
  try {
    bytes = Uint8Array.from(atob(blob), (c) => c.charCodeAt(0));
  } catch {
    return null;
  }
  const digest = new Uint8Array(await crypto.subtle.digest("SHA-256", bytes));
  return "SHA256:" + btoa(String.fromCharCode(...digest)).replace(BASE64_PADDING, "");
}

/** The ssh host name `hearth config ssh` sets up for a machine. */
export function sshHost(team: string, name: string): string {
  return `${name}.${team}.hearth`;
}

/** VS Code Remote-SSH, opened in your home on the machine. */
export function vscodeUrl(team: string, name: string, login: string | null | undefined): string {
  const base = `vscode://vscode-remote/ssh-remote+${sshHost(team, name)}`;
  return login ? `${base}/home/${login}` : base;
}

/** A thread's working directory: absolute, or `~` / `~/path` for the home of
 * the person the thread acts for. */
export function isWorkdir(dir: string): boolean {
  return dir.startsWith("/") || dir === "~" || dir.startsWith("~/");
}

export const WORKDIR_HINT = "Use an absolute path, or ~ for your home.";

export interface CreateForm {
  name: string;
  /** A public base image, or else */
  image: string;
  /** one of the team's templates; at most one of the two is set. */
  template?: string;
  vcpus: string;
  mem_mib: string;
  disk_gib: string;
}

export interface CreateBody {
  name: string;
  image?: string;
  template?: string;
  vcpus: number;
  mem_mib: number;
  disk_gib?: number;
}

/** Validate the create form; the server checks again and has the last word. */
export function createBody(form: CreateForm): { body?: CreateBody; errors: Partial<Record<keyof CreateForm, string>> } {
  const errors: Partial<Record<keyof CreateForm, string>> = {};
  const name = nameProblem(form.name);
  if (name) errors.name = name;
  if (!form.image && !form.template) errors.image = "Pick an image or a template.";
  const vcpus = whole(form.vcpus);
  if (vcpus === null || vcpus < 1 || vcpus > 32) errors.vcpus = "Use 1 to 32.";
  const mem = whole(form.mem_mib);
  if (mem === null || mem < 256) errors.mem_mib = "Use at least 256 MiB.";
  let disk: number | undefined;
  if (form.disk_gib.trim() !== "") {
    const d = whole(form.disk_gib);
    if (d === null || d < 1) errors.disk_gib = "Use a whole number of GiB, or leave empty for the image's size.";
    else disk = d;
  }
  if (Object.keys(errors).length > 0) return { errors };
  return {
    errors,
    body: {
      name: form.name,
      ...(form.template ? { template: form.template } : { image: form.image }),
      vcpus: vcpus!,
      mem_mib: mem!,
      ...(disk ? { disk_gib: disk } : {}),
    },
  };
}

export function whole(s: string): number | null {
  return INTEGER.test(s.trim()) ? Number(s.trim()) : null;
}

/** A short name for the client behind a session's User-Agent. */
export function clientName(ua: string | null): string {
  if (!ua) return "Unknown client";
  const cli = ua.match(HEARTH_USER_AGENT);
  if (cli) return `Hearth CLI (${cli[0]})`;
  const browser = ua.includes("Edg/")
    ? "Edge"
    : ua.includes("Firefox/")
      ? "Firefox"
      : ua.includes("Chrome/")
        ? "Chrome"
        : ua.includes("Safari/")
          ? "Safari"
          : null;
  // iOS and Android name other systems in their strings, so they go first.
  const os = (ua.includes("iPhone") || ua.includes("iPad"))
    ? "iOS"
    : ua.includes("Android")
      ? "Android"
      : (ua.includes("Mac OS X") || ua.includes("Macintosh"))
        ? "macOS"
        : ua.includes("Windows")
          ? "Windows"
          : ua.includes("Linux")
            ? "Linux"
            : null;
  if (browser) return os ? `${browser} on ${os}` : browser;
  return ua.length > 40 ? `${ua.slice(0, 40)}…` : ua;
}
