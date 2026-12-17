/**
 * A1.4 / D2：给 dist/ 补上部署所需的两个文件。
 *
 * 用法：node tools/prepare-deploy.mjs <version> <commit-sha>
 *   version 传 tag 名（如 v0.4.0）或 Cargo.toml 版本号；commit 传 git sha。
 *
 * 产出（均在 dist/，随 web-dist artifact 一起部署）：
 *   1. version.json —— 线上版本可追溯（D2：桌面与 web 共用 tag/版本号）
 *      { version, commit, built_at, wasm, js }
 *   2. _headers —— Cloudflare Pages 缓存头：带 hash 的 wasm/js 长缓存 immutable，
 *      index.html 不强缓存（保证版本切换即时生效）。GitHub Pages 不读此文件，
 *      其缓存行为由平台默认策略决定，详见 docs/web-deploy.md。
 */
import { readdirSync, writeFileSync, statSync } from "node:fs";
import { join } from "node:path";

const [, , versionArg, commitArg] = process.argv;
if (!versionArg) {
  console.error("usage: node tools/prepare-deploy.mjs <version> [commit-sha]");
  process.exit(1);
}

const DIST = "dist";
const version = versionArg.replace(/^v/, ""); // v0.4.0 -> 0.4.0；D2 与桌面同版本号
const commit = commitArg || "unknown";

const files = readdirSync(DIST);
const wasm = files.find((f) => f.endsWith(".wasm")) ?? null;
const js = files.find((f) => f.endsWith(".js")) ?? null;
if (!wasm || !js) {
  console.error(`[prepare-deploy] dist 缺 wasm/js 产物: ${files.join(", ")}`);
  process.exit(1);
}
const size = (f) => statSync(join(DIST, f)).size;

const manifest = {
  version,
  commit,
  built_at: new Date().toISOString(),
  wasm: { file: wasm, bytes: size(wasm) },
  js: { file: js, bytes: size(js) },
};
writeFileSync(join(DIST, "version.json"), JSON.stringify(manifest, null, 2) + "\n");
console.log("[prepare-deploy] 写入 dist/version.json:", JSON.stringify(manifest));

// Cloudflare Pages _headers：hash 文件名 → 长缓存 immutable；入口文档 → 不缓存。
// 通配符按文件名匹配（trunk 产物 wasm/js 都带内容 hash）。
const headers = `/*
  X-Content-Type-Options: nosniff
  Referrer-Policy: no-referrer

/index.html
  Cache-Control: public, max-age=0, must-revalidate

/version.json
  Cache-Control: public, max-age=0, must-revalidate

/*.wasm
  Cache-Control: public, max-age=31536000, immutable
  Content-Type: application/wasm

/*.js
  Cache-Control: public, max-age=31536000, immutable
`;
writeFileSync(join(DIST, "_headers"), headers);
console.log("[prepare-deploy] 写入 dist/_headers（Cloudflare Pages 缓存头）");
