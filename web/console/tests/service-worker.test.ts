// public/sw.js run against fake service-worker globals: it may keep the
// console's own files, and must never touch API, sign-in or probe requests.
import { readFileSync } from "node:fs";
import { resolve } from "node:path";
import { describe, expect, it } from "vitest";

// Vitest runs from the console directory.
const source = readFileSync(resolve(process.cwd(), "public/sw.js"), "utf8");
const ORIGIN = "https://hearth.example.org";

type Listener = (event: FakeEvent) => void;
interface FakeEvent {
  request: { method: string; url: string; mode: string };
  respondWith?: (p: Promise<unknown>) => void;
  waitUntil?: (p: Promise<unknown>) => void;
}

function load(network: (url: string) => Promise<FakeResponse>) {
  const listeners: Record<string, Listener> = {};
  const store = new Map<string, FakeResponse>();
  const cache = {
    addAll: async (urls: string[]) => urls.forEach((u) => store.set(u, response(u))),
    match: async (r: { url: string } | string) => store.get(typeof r === "string" ? r : new URL(r.url).pathname),
    put: async (r: { url: string } | string, res: FakeResponse) =>
      void store.set(typeof r === "string" ? r : new URL(r.url).pathname, res),
  };
  const self = {
    location: new URL(ORIGIN),
    addEventListener: (type: string, l: Listener) => (listeners[type] = l),
    skipWaiting: async () => {},
    clients: { claim: async () => {} },
  };
  const caches = { open: async () => cache, keys: async () => [], delete: async () => true };
  const fetch = (r: { url: string }) => network(r.url);
  new Function("self", "caches", "fetch", "Response", source)(self, caches, fetch, { error: () => "network error" });
  const request = (path: string, mode = "cors", method = "GET") => ({ method, url: ORIGIN + path, mode });
  const dispatch = (req: FakeEvent["request"]) => {
    let answer: Promise<unknown> | undefined;
    listeners.fetch({ request: req, respondWith: (p) => (answer = p) });
    return answer;
  };
  return { listeners, store, request, dispatch };
}

interface FakeResponse {
  ok: boolean;
  type: string;
  redirected: boolean;
  url: string;
  clone(): FakeResponse;
}

function response(url: string, ok = true, redirected = false): FakeResponse {
  const r: FakeResponse = { ok, type: "basic", redirected, url, clone: () => r };
  return r;
}

describe("service worker", () => {
  it("never answers API, sign-in, probe or non-GET requests", () => {
    const sw = load(async (u) => response(u));
    for (const path of ["/api/v1/me", "/api/v1/threads/x/events", "/auth/login", "/auth/callback?code=x", "/metrics", "/healthz", "/readyz"]) {
      expect(sw.dispatch(sw.request(path, "navigate")), path).toBeUndefined();
    }
    expect(sw.dispatch(sw.request("/assets/app-abc.js", "cors", "POST"))).toBeUndefined();
    expect(sw.dispatch({ method: "GET", url: "https://elsewhere.example/x.js", mode: "cors" })).toBeUndefined();
  });

  it("keeps fingerprinted assets after the first fetch", async () => {
    let fetched = 0;
    const sw = load(async (u) => (fetched++, response(u)));
    await sw.dispatch(sw.request("/assets/app-abc.js"));
    await sw.dispatch(sw.request("/assets/app-abc.js"));
    expect(fetched).toBe(1);
    expect(sw.store.has("/assets/app-abc.js")).toBe(true);
  });

  it("serves the shell fresh online, the kept one offline, and never keeps a redirect", async () => {
    let online = true;
    let redirect = false;
    const sw = load(async (u) => {
      if (!online) throw new TypeError("offline");
      return response(u, true, redirect);
    });
    const fresh = (await sw.dispatch(sw.request("/machines/acme/dev", "navigate"))) as FakeResponse;
    expect(fresh.url).toBe(`${ORIGIN}/machines/acme/dev`);
    await new Promise((r) => setTimeout(r, 0));
    expect(sw.store.get("/")?.url).toBe(`${ORIGIN}/machines/acme/dev`);
    redirect = true;
    await sw.dispatch(sw.request("/threads/1", "navigate"));
    await new Promise((r) => setTimeout(r, 0));
    expect(sw.store.get("/")?.url).toBe(`${ORIGIN}/machines/acme/dev`);
    online = false;
    const offline = (await sw.dispatch(sw.request("/inbox", "navigate"))) as FakeResponse;
    expect(offline.url).toBe(`${ORIGIN}/machines/acme/dev`);
  });
});
