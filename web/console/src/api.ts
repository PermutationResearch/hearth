/** Same-origin calls to the control plane, authenticated by the browser's
 * session cookie. Mutations carry the session's CSRF token; a 401 sends the
 * browser to sign in and back to where it was. */

export class ApiError extends Error {
  readonly status: number;
  constructor(status: number, message: string) {
    super(message);
    this.name = "ApiError";
    this.status = status;
  }
}

export const CSRF_HEADER = "x-hearth-csrf";

export function signInUrl(returnTo: string): string {
  return `/auth/web/login?return_to=${encodeURIComponent(returnTo)}`;
}

export interface ApiDeps {
  fetch: (input: string, init: RequestInit) => Promise<Response>;
  /** Leave the app for the sign-in page; `returnTo` is a path on this site. */
  signIn: (returnTo: string) => void;
  /** The current path and query, to come back to after signing in. */
  here: () => string;
}

type Method = "GET" | "POST" | "PUT" | "PATCH" | "DELETE";

export function createApi(deps: ApiDeps) {
  let csrf: Promise<string> | null = null;
  let signingOut = false;

  function requestSignIn() {
    const here = deps.here();
    // Private requests can finish after logout has invalidated their session.
    if (!signingOut && here.split("?")[0] !== "/signed-out") deps.signIn(here);
  }

  function token(): Promise<string> {
    csrf ??= request<unknown>("GET", "/api/v1/csrf")
      .then((value) => {
        if (!value || typeof value !== "object" || !("csrf" in value)
          || typeof value.csrf !== "string" || value.csrf.length === 0) {
          throw new ApiError(200, "Invalid CSRF response from /api/v1/csrf");
        }
        return value.csrf;
      })
      .catch((error: unknown) => {
        csrf = null;
        throw error;
      });
    return csrf;
  }

  function send(method: Method, path: string, body: unknown, csrfToken?: string) {
    const headers: Record<string, string> = { accept: "application/json" };
    if (body !== undefined) headers["content-type"] = "application/json";
    if (csrfToken) headers[CSRF_HEADER] = csrfToken;
    return deps.fetch(path, {
      method,
      headers,
      body: body === undefined ? undefined : JSON.stringify(body),
      credentials: "same-origin",
    });
  }

  async function read(res: Response, path: string): Promise<unknown> {
    const text = await res.text();
    if (!text) return undefined;
    try {
      return JSON.parse(text);
    } catch {
      if (res.ok) throw new ApiError(res.status, `Invalid JSON response from ${path} (${res.status})`);
      return undefined;
    }
  }

  async function request<T>(method: Method, path: string, body?: unknown): Promise<T> {
    const mutation = method !== "GET";
    let res = await send(method, path, body, mutation ? await token() : undefined);
    let data = await read(res, path);
    if (mutation && res.status === 403 && isCsrfRefusal(data)) {
      // The token belongs to a session; after signing in again it changes.
      csrf = null;
      res = await send(method, path, body, await token());
      data = await read(res, path);
    }
    if (res.status === 401) {
      requestSignIn();
      throw new ApiError(401, "Signed out");
    }
    if (res.status === 403 && (data as { code?: unknown } | undefined)?.code === "recent_sign_in_required") {
      // Signing in again makes the session recent; the person then retries.
      requestSignIn();
      throw new ApiError(403, "Sign in again to do this");
    }
    if (!res.ok) {
      const message = (data as { error?: unknown } | undefined)?.error;
      throw new ApiError(res.status, typeof message === "string" ? message : `${res.status} ${res.statusText}`);
    }
    return data as T;
  }

  return {
    async signOut(onSignedOut: () => void | Promise<void>) {
      signingOut = true;
      try {
        await request("POST", "/auth/web/logout", {});
        csrf = null;
        await onSignedOut();
      } finally {
        signingOut = false;
      }
    },
    get: <T>(path: string) => request<T>("GET", path),
    post: <T>(path: string, body?: unknown) => request<T>("POST", path, body ?? {}),
    /** A POST whose path is the whole request: no body at all. */
    act: <T>(path: string) => request<T>("POST", path),
    put: <T>(path: string, body?: unknown) => request<T>("PUT", path, body ?? {}),
    patch: <T>(path: string, body: unknown) => request<T>("PATCH", path, body),
    del: <T = void>(path: string) => request<T>("DELETE", path),
  };
}

function isCsrfRefusal(data: unknown): boolean {
  const error = (data as { error?: unknown } | undefined)?.error;
  return typeof error === "string" && error.includes("CSRF");
}

export type Api = ReturnType<typeof createApi>;

export const api: Api = createApi({
  fetch: (input, init) => window.fetch(input, init),
  signIn: (returnTo) => window.location.assign(signInUrl(returnTo)),
  here: () => window.location.pathname + window.location.search,
});

/** Path segments are names the server validated, but encode them anyway. */
export const p = (...segments: string[]) => segments.map(encodeURIComponent).join("/");
