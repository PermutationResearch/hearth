import { describe, expect, it } from "vitest";
import { ApiError, CSRF_HEADER, createApi, signInUrl } from "../src/api";

type Call = { path: string; method: string; headers: Record<string, string>; body?: string };

/** A fake control plane: answers from a script and records each request. */
function fake(answers: ((c: Call) => Response | Promise<Response>)[], here = () => "/machines/acme/dev?tab=x") {
  const calls: Call[] = [];
  const signIns: string[] = [];
  const api = createApi({
    fetch: async (path, init) => {
      const call: Call = {
        path,
        method: init.method ?? "GET",
        headers: init.headers as Record<string, string>,
        body: init.body as string | undefined,
      };
      calls.push(call);
      const next = answers.shift();
      if (!next) throw new Error(`unexpected request ${call.method} ${path}`);
      return next(call);
    },
    signIn: (r) => signIns.push(r),
    here,
  });
  return { api, calls, signIns };
}

const json = (status: number, body: unknown) =>
  new Response(JSON.stringify(body), { status, headers: { "content-type": "application/json" } });

describe("api client", () => {
  it("sends a person to sign in again when a decision needs a recent sign-in", async () => {
    const { api, signIns } = fake([
      () => json(200, { csrf: "c" }),
      () => json(403, { error: "needs a recent sign-in", code: "recent_sign_in_required" }),
    ]);
    await expect(api.post("/api/v1/threads/t")).rejects.toMatchObject({ status: 403 });
    expect(signIns).toEqual(["/machines/acme/dev?tab=x"]);
  });

  it("does not send a person to sign in for any other refusal", async () => {
    const { api, signIns } = fake([
      () => json(200, { csrf: "c" }),
      () => json(403, { error: "no access", code: "browser_required" }),
    ]);
    await expect(api.post("/api/v1/threads/t")).rejects.toMatchObject({ status: 403 });
    expect(signIns).toEqual([]);
  });

  it("rejects malformed successful JSON at the API boundary", async () => {
    const { api } = fake([() => new Response("not json", { status: 200 })]);
    await expect(api.get("/api/v1/machines")).rejects.toThrow(/invalid JSON.*\/api\/v1\/machines/i);
  });

  it("rejects an invalid CSRF response before sending a mutation and retries token acquisition", async () => {
    const { api, calls } = fake([
      () => json(200, { csrf: 7 }),
      () => json(200, { csrf: "fresh" }),
      () => json(200, { ok: true }),
    ]);
    await expect(api.post("/change", {})).rejects.toThrow(/invalid csrf/i);
    expect(calls.map(c => c.path)).toEqual(["/api/v1/csrf"]);
    expect(await api.post("/change", {})).toEqual({ ok: true });
    expect(calls.map(c => c.path)).toEqual(["/api/v1/csrf", "/api/v1/csrf", "/change"]);
  });

  it("sends reads without a CSRF token", async () => {
    const { api, calls } = fake([() => json(200, { ok: 1 })]);
    expect(await api.get("/api/v1/me")).toEqual({ ok: 1 });
    expect(calls[0].headers[CSRF_HEADER], "reads carry no token").toBeUndefined();
  });

  it("fetches the session's CSRF token once and sends it on every mutation", async () => {
    const { api, calls } = fake([
      () => json(200, { csrf: "t1" }),
      () => json(201, { name: "dev" }),
      () => new Response(null, { status: 204 }),
    ]);
    await api.post("/api/v1/teams/acme/machines", { name: "dev" });
    await api.del("/api/v1/teams/acme/machines/dev");
    expect(calls.map((c) => `${c.method} ${c.path}`)).toEqual([
      "GET /api/v1/csrf",
      "POST /api/v1/teams/acme/machines",
      "DELETE /api/v1/teams/acme/machines/dev",
    ]);
    expect(calls[1].headers[CSRF_HEADER]).toBe("t1");
    expect(calls[2].headers[CSRF_HEADER]).toBe("t1");
    expect(calls[1].body).toBe('{"name":"dev"}');
  });

  it("refreshes a refused CSRF token and retries once, not forever", async () => {
    const refused = () => json(403, { error: "missing or wrong CSRF token" });
    const { api, calls } = fake([
      () => json(200, { csrf: "stale" }),
      refused,
      () => json(200, { csrf: "fresh" }),
      refused,
    ]);
    const error = await api.post("/x").catch((e: unknown) => e);
    expect(calls.map((c) => c.headers[CSRF_HEADER] ?? c.path)).toEqual(["/api/v1/csrf", "stale", "/api/v1/csrf", "fresh"]);
    expect(error).toBeInstanceOf(ApiError);
    expect((error as ApiError).status).toBe(403);
  });

  it("does not retry other refusals", async () => {
    const { api, calls } = fake([() => json(200, { csrf: "t" }), () => json(403, { error: "machine.delete needs owner" })]);
    const error = (await api.del("/x").catch((e: unknown) => e)) as ApiError;
    expect(calls).toHaveLength(2);
    expect(error.message).toBe("machine.delete needs owner");
  });

  it("sends a signed-out browser to sign in and back to the same page", async () => {
    const { api, signIns } = fake([() => json(401, { error: "sign in first" })]);
    const error = (await api.get("/api/v1/me").catch((e: unknown) => e)) as ApiError;
    expect(error.status).toBe(401);
    expect(signIns).toEqual(["/machines/acme/dev?tab=x"]);
    expect(signInUrl(signIns[0])).toBe("/auth/web/login?return_to=%2Fmachines%2Facme%2Fdev%3Ftab%3Dx");
  });

  it("reports a failure without a JSON body by its status", async () => {
    const { api } = fake([() => new Response("bad gateway", { status: 502, statusText: "Bad Gateway" })]);
    const error = (await api.get("/x").catch((e: unknown) => e)) as ApiError;
    expect(error.message).toBe("502 Bad Gateway");
  });

  it("keeps late unauthorized responses from redirecting an explicit logout", async () => {
    let path = "/account/security";
    let finishLogout!: (response: Response) => void;
    const pendingLogout = new Promise<Response>(resolve => { finishLogout = resolve; });
    let logoutStarted!: () => void;
    const started = new Promise<void>(resolve => { logoutStarted = resolve; });
    const unauthorized = () => json(401, { error: "sign in first" });
    const { api, signIns } = fake([
      () => json(200, { csrf: "c" }),
      () => { logoutStarted(); return pendingLogout; },
      unauthorized,
      unauthorized,
      unauthorized,
    ], () => path);
    const logout = api.signOut(() => { path = "/signed-out"; });
    await started;
    await expect(api.get("/api/v1/me")).rejects.toMatchObject({ status: 401 });
    finishLogout(new Response(null, { status: 204 }));
    await logout;
    await expect(api.get("/api/v1/me")).rejects.toMatchObject({ status: 401 });
    expect(signIns).toEqual([]);

    path = "/account/security";
    await expect(api.get("/api/v1/me")).rejects.toMatchObject({ status: 401 });
    expect(signIns).toEqual(["/account/security"]);
  });
});
