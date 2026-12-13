import { defineConfig } from "vitest/config";
import react from "@vitejs/plugin-react";
import path from "node:path";

// Component tests run in jsdom and never import Tauri APIs — the renderer
// components under test are pure.
export default defineConfig({
  plugins: [react()],
  resolve: {
    alias: [
      {
        find: "@",
        replacement: path.resolve(__dirname, "./src"),
      },
      {
        // The privacy-page test lives at the repo root (next to
        // privacy.html), outside app/node_modules resolution — pin jsdom
        // to its physical location.
        find: /^jsdom$/,
        replacement: path.resolve(__dirname, "node_modules/jsdom"),
      },
    ],
  },
  server: {
    fs: {
      // The privacy-page test lives at the repo root, next to privacy.html
      // (umux layout) — allow the transform pipeline to read it.
      allow: [path.resolve(__dirname, "..")],
    },
  },
  test: {
    environment: "jsdom",
    globals: true,
    setupFiles: ["./src/test-setup.ts"],
    // The landing's privacy page test lives next to the page itself
    // (landing/, umux layout) — pulled in explicitly, since every other
    // pattern is rooted at app/.
    include: ["**/*.{test,spec}.?(c|m)[jt]s?(x)", "../landing/privacy.test.ts"],
  },
});
