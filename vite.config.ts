/// <reference types="vitest/config" />
import { readFileSync } from "node:fs";
import { defineConfig } from "vite";
import react from "@vitejs/plugin-react";

const pkg = JSON.parse(readFileSync("./package.json", "utf-8")) as { version: string };

// Tauri dev server contract: fixed port, no auto-clear, ignore src-tauri.
export default defineConfig({
  plugins: [react()],
  clearScreen: false,
  define: {
    "import.meta.env.PACKAGE_VERSION": JSON.stringify(pkg.version),
  },
  server: {
    port: 1420,
    strictPort: true,
    watch: {
      ignored: ["**/src-tauri/**", "**/target/**"],
    },
  },
  build: {
    // WebView2 (Chromium) on Windows, WebKit on Linux and macOS (MO-004:
    // Safari 16 is the WKWebView of macOS 13, the oldest macOS supported).
    target: ["chrome120", "safari16"],
    sourcemap: true,
  },
  test: {
    environment: "node",
    // One worker per core starves the timed tests on a laptop, and a test that
    // only waits for its turn is not a failure.
    maxWorkers: "50%",
    minWorkers: 1,
    testTimeout: 20_000,
    include: ["src/**/*.test.ts", "src/**/*.test.tsx", "scripts/**/*.test.mjs"],
    coverage: {
      provider: "v8",
      include: ["src/**/*.{ts,tsx}"],
      exclude: ["src/**/*.test.{ts,tsx}", "src/main.tsx", "src/devPerfTracks.ts"],
      reporter: ["text-summary", "json-summary", "html"],
      reportsDirectory: "coverage/ui",
    },
  },
});
