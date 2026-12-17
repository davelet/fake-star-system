/**
 * A1.3 弱网验收用 CDP 定时截图（真实墙钟等待，抓限速下载的进度中态）。
 *
 * 用法：node tools/cdp-shot.mjs <debug-port> <url> <wait-ms> <out-png>
 * 前置：Edge 以 --remote-debugging-port=<port> 启动并打开目标页。
 */
import { writeFileSync } from "node:fs";

const [, , port, url, waitMs, out] = process.argv;
if (!port || !url || !waitMs || !out) {
  console.error("usage: node tools/cdp-shot.mjs <port> <url> <wait-ms> <out.png>");
  process.exit(1);
}

const list = await (await fetch(`http://127.0.0.1:${port}/json`)).json();
// 按 URL 匹配目标页（排除 Edge first-run / 同步欢迎页等杂项 tab）
const want = new URL(url);
const page =
  list.find((t) => t.type === "page" && t.url.includes(want.host + want.pathname)) ||
  list.find((t) => t.type === "page" && t.url.includes(want.host)) ||
  list.find((t) => t.type === "page");
if (!page || !page.url.includes(want.host)) {
  console.error("target page not found, open tabs:", list.map((t) => t.url).join(" | "));
  process.exit(1);
}

const ws = new WebSocket(page.webSocketDebuggerUrl);
let id = 0;
const pending = new Map();
ws.addEventListener("message", (ev) => {
  const msg = JSON.parse(ev.data);
  if (msg.id && pending.has(msg.id)) {
    pending.get(msg.id)(msg);
    pending.delete(msg.id);
  }
});
const send = (method, params = {}) =>
  new Promise((resolve) => {
    const mid = ++id;
    pending.set(mid, resolve);
    ws.send(JSON.stringify({ id: mid, method, params }));
  });

await new Promise((r) => ws.addEventListener("open", r));
await send("Page.enable");
await new Promise((r) => setTimeout(r, Number(waitMs)));
const shot = await send("Page.captureScreenshot", { format: "png" });
if (!shot.result || !shot.result.data) {
  console.error("screenshot failed:", JSON.stringify(shot).slice(0, 200));
  process.exit(1);
}
writeFileSync(out, Buffer.from(shot.result.data, "base64"));
console.log("saved", out, Buffer.from(shot.result.data, "base64").length, "bytes");
ws.close();
process.exit(0);
