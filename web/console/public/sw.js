// The console's service worker: it makes the console installable as an app
// and lets it open without a network. It keeps only the console's own files,
// the page shell and its fingerprinted assets, never an API response, a
// sign-in page, or anything a person owns. Everything else goes to the network
// untouched.
const SHELL = "hearth-shell-v1";
const PRECACHE = ["/", "/manifest.webmanifest", "/favicon.svg", "/icon-192.png"];
const PASS_THROUGH = ["/api/", "/auth/", "/metrics", "/healthz", "/readyz"];

self.addEventListener("install", (event) => {
  event.waitUntil(
    caches
      .open(SHELL)
      .then((cache) => cache.addAll(PRECACHE))
      .then(() => self.skipWaiting()),
  );
});

self.addEventListener("activate", (event) => {
  event.waitUntil(
    caches
      .keys()
      .then((keys) => Promise.all(keys.filter((k) => k !== SHELL).map((k) => caches.delete(k))))
      .then(() => self.clients.claim()),
  );
});

/** A response worth keeping: complete, same-origin, not a redirect. */
function keepable(response) {
  return response && response.ok && response.type === "basic" && !response.redirected;
}

self.addEventListener("fetch", (event) => {
  const request = event.request;
  const url = new URL(request.url);
  if (request.method !== "GET" || url.origin !== self.location.origin) return;
  if (PASS_THROUGH.some((prefix) => url.pathname === prefix.replace(/\/$/, "") || url.pathname.startsWith(prefix))) {
    return;
  }
  if (url.pathname.startsWith("/assets/")) {
    // Fingerprinted: a name never changes content.
    event.respondWith(
      caches.open(SHELL).then((cache) =>
        cache.match(request).then(
          (hit) =>
            hit ||
            fetch(request).then((response) => {
              if (keepable(response)) cache.put(request, response.clone());
              return response;
            }),
        ),
      ),
    );
    return;
  }
  if (request.mode === "navigate") {
    // The shell is the same for every route: fresh when online, kept for
    // offline.
    event.respondWith(
      fetch(request)
        .then((response) => {
          if (keepable(response)) {
            const copy = response.clone();
            caches.open(SHELL).then((cache) => cache.put("/", copy));
          }
          return response;
        })
        .catch(() => caches.open(SHELL).then((cache) => cache.match("/")).then((hit) => hit || Response.error())),
    );
  }
});
