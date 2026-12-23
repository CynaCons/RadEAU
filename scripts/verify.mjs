#!/usr/bin/env node
/**
 * The full local check, run by hand before merging and before a release
 * (docs/TESTING.md). CI only runs the quick part of it.
 *
 *   npm run verify              web checks, trace matrix, Rust fmt, clippy, tests
 *   npm run verify -- --e2e     Windows: also drive the debug app and the
 *                               portable release build (closes nothing of yours,
 *                               but close a running `vite` or RadEAU first)
 *
 * Every step runs even after a failure; the summary names the commit, the
 * system and each result, to paste into the pull request. Exits 1 if any failed.
 */

import { spawnSync } from "node:child_process";
import { platform, release } from "node:os";
import { repoRoot } from "./e2e-lib.mjs";

const e2e = process.argv.includes("--e2e");
if (e2e && process.platform !== "win32") {
  console.error("--e2e drives WebView2 and runs on Windows only.");
  process.exit(2);
}

const steps = [
  "npm run ci",
  "npm run lint:trace",
  "cargo fmt --all -- --check",
  "cargo clippy --workspace --all-targets --locked -- -D warnings",
  "cargo test --workspace --locked --no-fail-fast",
];
if (e2e) {
  steps.push(
    // test:e2e reuses whatever debug binaries exist, so build the current ones.
    "cargo build --workspace --locked",
    "npm run test:e2e",
    "npm run build:portable",
    "npm run test:e2e:release",
  );
}

// `npm run` through a shell, so that Windows finds npm.cmd.
const run = (command) => spawnSync(command, { cwd: repoRoot, shell: true, stdio: "inherit" });
const capture = (command) =>
  spawnSync(command, { cwd: repoRoot, shell: true, encoding: "utf8" }).stdout.trim();

const results = steps.map((command) => {
  console.log(`\n=== ${command}`);
  const started = Date.now();
  const ok = run(command).status === 0;
  return { command, ok, seconds: Math.round((Date.now() - started) / 1000) };
});

const dirty = capture("git status --porcelain") ? " with uncommitted changes" : "";
console.log(`\n${capture("git rev-parse --short HEAD")}${dirty}, ${platform()} ${release()}`);
for (const { command, ok, seconds } of results) {
  console.log(`${ok ? "pass" : "FAIL"}  ${command}  (${seconds} s)`);
}
process.exit(results.every((r) => r.ok) ? 0 : 1);
