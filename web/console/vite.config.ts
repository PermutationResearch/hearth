import react from "@vitejs/plugin-react";
import { defineConfig } from "vitest/config";

// `npm run build` writes dist/, which hearth-control embeds at compile time
// (or serves from `console_dir`). For `npm run dev`, run the control plane
// with `public_url` set to this dev server's origin, so sign-in returns here
// and the Origin check matches; the proxy forwards the API, sign-in and the
// tunnel WebSocket to it.
const control = "http://127.0.0.1:8080";

export default defineConfig({
  plugins: [react()],
  build: {
    outDir: "dist",
    emptyOutDir: true,
    // No inline polyfill script: the console is served with script-src 'self'.
    modulePreload: { polyfill: false },
  },
  // Workers as ES modules (they are started with type "module"), so the
  // highlighter loads each language's grammar as its own chunk, when a block
  // in it first appears, rather than all of them up front.
  worker: { format: "es" },
  server: {
    port: 5173,
    proxy: {
      "/api": { target: control, ws: true },
      "/auth": { target: control },
    },
  },
  test: {
    environment: "jsdom",
    include: ["tests/**/*.test.{ts,tsx}"],
  },
});
