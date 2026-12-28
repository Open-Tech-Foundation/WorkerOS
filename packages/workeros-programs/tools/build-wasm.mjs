// Build the guest wasm blobs this package ships, and place them where
// src/index.js expects to find them.
//
// Each target is a cargo build followed by a copy out of cargo's target dir —
// four near-identical incantations that used to live as four npm scripts, then
// as a 600-character `&&` chain in tasks.toml. Neither is a thing anyone should
// have to read. Paths resolve from this file, not the cwd, so it runs from
// anywhere.
//
//   node tools/build-wasm.mjs           # all of them
//   node tools/build-wasm.mjs codec     # just one (CI builds only the codec)

import { spawnSync } from "node:child_process";
import { mkdirSync, copyFileSync } from "node:fs";
import { fileURLToPath } from "node:url";
import { dirname, join, resolve } from "node:path";

const pkgDir = resolve(dirname(fileURLToPath(import.meta.url)), "..");
const repoRoot = resolve(pkgDir, "..", "..");

// `from` is relative to the repo root, `to` to this package.
const targets = {
  codec: {
    cargo: ["build", "-p", "workeros-codec", "--release", "--target", "wasm32-unknown-unknown"],
    from: "target/wasm32-unknown-unknown/release/workeros_codec.wasm",
    to: "src/codec/codec.wasm",
  },
  bundler: {
    cargo: ["build", "-p", "workeros-node-bundler", "--release", "--target", "wasm32-unknown-unknown"],
    from: "target/wasm32-unknown-unknown/release/workeros_node_bundler.wasm",
    to: "src/node-bundler/bundler.wasm",
  },
  // The wsh-* crates are their own cargo workspaces, so they build to their own
  // target dirs rather than the repo root's.
  grep: {
    cargo: ["build", "--manifest-path", "crates/wsh-grep/Cargo.toml", "--release", "--target", "wasm32-wasip1"],
    from: "crates/wsh-grep/target/wasm32-wasip1/release/grep.wasm",
    to: "src/grep/grep.wasm",
  },
  utils: {
    cargo: ["build", "--manifest-path", "crates/wsh-utils/Cargo.toml", "--release", "--target", "wasm32-wasip1"],
    from: "crates/wsh-utils/target/wasm32-wasip1/release/coreutils.wasm",
    to: "src/utils/coreutils.wasm",
  },
};

const wanted = process.argv.slice(2);
const unknown = wanted.filter((n) => !targets[n]);
if (unknown.length) {
  console.error(`build-wasm: unknown target(s): ${unknown.join(", ")}`);
  console.error(`available: ${Object.keys(targets).join(", ")}`);
  process.exit(1);
}

for (const name of wanted.length ? wanted : Object.keys(targets)) {
  const { cargo, from, to } = targets[name];
  const res = spawnSync("cargo", cargo, { cwd: repoRoot, stdio: "inherit" });
  if (res.status !== 0) {
    console.error(`build-wasm: ${name} failed (cargo exit ${res.status ?? res.signal})`);
    process.exit(res.status || 1);
  }
  const dest = join(pkgDir, to);
  mkdirSync(dirname(dest), { recursive: true });
  copyFileSync(join(repoRoot, from), dest);
  console.log(`[build-wasm] ${name} → ${to}`);
}
