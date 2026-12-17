/**
 * D1 web 冒烟：Playwright + swiftshader 跑一遍首帧与输入链路。
 * 默认 Chromium（CI 门禁）；SMOKE_BROWSER=firefox|webkit 可换引擎（A1.4 实机过测，
 * webkit 作 Safari 引擎近似，真 Safari 仍需 macOS 实机）。
 *
 * 用法：node tools/smoke.mjs <url>
 *   <url> 默认 http://127.0.0.1:8123（需先起静态服务器，如 python3 -m http.server）
 *
 * 前置依赖（CI 与本地一致）：
 *   npm i playwright pngjs
 *   npx playwright install chromium        # CI 加 --with-deps 装系统库
 *
 * 断言（roadmap A3.2 的 Chromium 子集，D1 先立单浏览器门禁）：
 *   1. 首帧完成：#loading 被隐藏，且 #fallback 未显示（没崩、没落 no-webgpu / adapter-failed）
 *   2. 画面非空：截图里非背景色（#0b0e14）像素 > 5%——证明 WebGPU 真出了画面
 *   3. 键盘可达：首帧后画布已自动获得焦点（tabindex="0" + fssLoading("done") 里 focus()），
 *      不需要用户先点一下画布；随后连打字符，画面应变化且无 pageerror / console error
 *      （纯 canvas 应用 UI 全由 egui 绘制、DOM 查不到标签，用截图差异作代理；
 *        "跳转后出现目标标签" 的精确断言留到 A3.2 的多浏览器冒烟）
 *
 * 环境开关：SMOKE_BROWSER / SMOKE_EXPECT_FALLBACK=1（引擎无 WebGPU 时验兜底页）
 *           SMOKE_HEADED=1 / SMOKE_STRUCTURAL_ONLY=1 / SMOKE_ARTIFACT_DIR
 *
 * 退出码：全过 0，任一失败 1。失败信息打到 stderr，CI 日志可直接定位。
 */
import { chromium, firefox, webkit } from "playwright";
import { PNG } from "pngjs";
import { mkdirSync, writeFileSync } from "node:fs";
import { join } from "node:path";

const url = process.argv[2] || "http://127.0.0.1:8123";
// SMOKE_BROWSER=chromium（默认）| firefox | webkit
// A1.4 三浏览器实机：CI 默认仍是 Chromium；firefox / webkit 用于本地/实机过测
// （webkit 是 Safari 的引擎近似，真 Safari 仍需 macOS 实机，见 progress.md）。
const KIND = process.env.SMOKE_BROWSER || "chromium";
// SMOKE_EXPECT_FALLBACK=1：断言页面「应」落到 no-webgpu 兜底态
// （引擎不支持 WebGPU 时，正确的交付就是干净的兜底页，不是白屏/崩溃）。
const EXPECT_FALLBACK = process.env.SMOKE_EXPECT_FALLBACK === "1";
const BG = [0x0b, 0x0e, 0x14]; // index.html 的 body 背景，也是未绘制区
const NON_BG_MIN = 0.05; // 非背景像素比例下限
const DIFF_MIN = 0.001; // 打字前后画面变化率下限（0.1% 像素）
// Linux + SwiftShader(Vulkan) 上画布本身呈现纯白（藏画布后底色正常、纯红探针正常，
// 有画布整页 255），属该环境的呈现差异，不能当成应用渲染失败。
// 结构模式（SMOKE_STRUCTURAL_ONLY=1）只断言首帧回调 / 自动聚焦 / 无报错 / 输入不崩，
// 像素指标只打印；像素断言由 Windows runner 承担（见 ci.yml 的 web-smoke-pixels）。
const STRUCTURAL_ONLY = process.env.SMOKE_STRUCTURAL_ONLY === "1";

const fail = (msg) => {
  console.error(`[smoke] FAIL: ${msg}`);
  process.exitCode = 1;
};

/** 统计 PNG 中非背景像素比例；返回 { ratio, pixels }。 */
function nonBackgroundRatio(buf) {
  const png = PNG.sync.read(buf);
  let nonBg = 0;
  const total = png.width * png.height;
  for (let i = 0; i < png.data.length; i += 4) {
    const r = png.data[i],
      g = png.data[i + 1],
      b = png.data[i + 2];
    if (
      Math.abs(r - BG[0]) > 8 ||
      Math.abs(g - BG[1]) > 8 ||
      Math.abs(b - BG[2]) > 8
    ) {
      nonBg++;
    }
  }
  return { ratio: nonBg / total, total };
}

/** 两张 PNG 之间发生变化的像素比例。 */
function diffRatio(a, b) {
  const pa = PNG.sync.read(a),
    pb = PNG.sync.read(b);
  if (pa.width !== pb.width || pa.height !== pb.height) return 1;
  let diff = 0;
  const total = pa.width * pa.height;
  for (let i = 0; i < pa.data.length; i += 4) {
    if (
      Math.abs(pa.data[i] - pb.data[i]) > 8 ||
      Math.abs(pa.data[i + 1] - pb.data[i + 1]) > 8 ||
      Math.abs(pa.data[i + 2] - pb.data[i + 2]) > 8
    ) {
      diff++;
    }
  }
  return diff / total;
}

/** 平均 RGB —— 用来区分「全黑 / 全白 / 只有底色」这类整屏单色故障。 */
function meanColor(buf) {
  const png = PNG.sync.read(buf);
  let r = 0,
    g = 0,
    b = 0,
    n = 0;
  for (let i = 0; i < png.data.length; i += 4) {
    r += png.data[i];
    g += png.data[i + 1];
    b += png.data[i + 2];
    n++;
  }
  return { r: Math.round(r / n), g: Math.round(g / n), b: Math.round(b / n) };
}

const rgbText = (c) => `rgb(${c.r},${c.g},${c.b})`;

/** 失败时把截图落盘（CI 用 SMOKE_ARTIFACT_DIR 指到 artifact 目录）。 */
function saveShot(name, buf) {
  const dir = process.env.SMOKE_ARTIFACT_DIR;
  if (!dir) return;
  mkdirSync(dir, { recursive: true });
  const p = join(dir, name);
  writeFileSync(p, buf);
  console.log(`[smoke] 截图已保存 ${p}`);
}

const launcher = { chromium, firefox, webkit }[KIND];
if (!launcher) {
  console.error(`[smoke] FAIL: 未知 SMOKE_BROWSER=${KIND}`);
  process.exit(1);
}
const launchOpts = {
  // 默认无头；CI 在 Xvfb 下用 SMOKE_HEADED=1 跑有头窗口。
  // 原因：这台 Linux runner 的 headless 截图路径会把整页（连 body 底色）抓成纯白，
  // 探针自检可以确认这一点；有头 + Xvfb 走正常合成，截图才可信。
  headless: process.env.SMOKE_HEADED !== "1",
};
if (KIND === "chromium") {
  launchOpts.args = [
    "--enable-unsafe-webgpu",
    "--use-angle=swiftshader",
    "--use-gl=angle",
    "--enable-features=Vulkan",
    // 注：早先用过 --disable-vulkan-surface，怀疑它让 Linux 上呈现出来的画布整块变白，
    // 故去掉；有头 + Xvfb 下让 Dawn 走正常呈现路径。
    // Linux headless 上 page.screenshot 会把 GPU 合成的画布抓成整页纯白
    // （实测 rgb(255,255,255)、页面存活、无报错）。软件合成让画布走 CPU 光栅化，
    // 截图才拿得到真实像素；WebGPU 仍在 GPU 进程里跑，不影响被验证的渲染路径。
    "--disable-gpu-compositing",
    // Chromium 120+ 默认拒绝 SwiftShader 软渲染，需显式放行
    "--enable-unsafe-swiftshader",
    "--no-sandbox",
  ];
} else if (KIND === "firefox") {
  // Firefox 141+ 在 Windows 上默认开 WebGPU；这里再显式放开，覆盖旧版/自建。
  launchOpts.firefoxUserPrefs = {
    "dom.webgpu.enabled": true,
    "webgpu.force-enabled": true,
  };
}
const browser = await launcher.launch(launchOpts);
console.log(`[smoke] 浏览器 = ${KIND}${EXPECT_FALLBACK ? "（期望兜底态）" : ""}`);

try {
  // 0) 截图管线自检：一页纯红背景，若抓回来不是红，说明环境本身抓不到画面
  //    （Linux headless 上实测整页纯白，连 body 底色都没有），像素断言无意义。
  //    结构模式不做截图，跳过。
  if (!STRUCTURAL_ONLY) {
    const probePage = await browser.newPage();
    await probePage.setContent(
      '<body style="margin:0;height:100vh;background:#ff0000"></body>',
    );
    const probeMean = meanColor(await probePage.screenshot());
    await probePage.close();
    console.log(`[smoke] 截图管线自检（纯红探针）→ ${rgbText(probeMean)}`);
    if (probeMean.r < 200 || probeMean.g > 40 || probeMean.b > 40) {
      fail(
        `截图管线不可用：纯红探针抓成 ${rgbText(probeMean)}（headless 合成路径坏了）`,
      );
    }
  }

  const page = await browser.newPage({ viewport: { width: 1280, height: 720 } });
  const errors = [];
  const logs = [];
  page.on("pageerror", (e) => errors.push(`pageerror: ${e.message}`));
  page.on("console", (m) => {
    logs.push(`${m.type()}: ${m.text()}`);
    if (m.type() === "error") errors.push(`console.error: ${m.text()}`);
  });

  await page.goto(url, { waitUntil: "domcontentloaded", timeout: 30_000 });

  // 1) 首帧完成：loading 隐藏 = web.rs on_first_frame 已收尾；fallback 不能显示
  //    签名是 (pageFunction, arg?, options?)——arg 位必须显式给 null，否则
  //    { timeout } 被当成 arg、退化成默认 30 s（Linux + swiftshader 首帧偏慢会 flaky）。
  await page.waitForFunction(
    () => document.getElementById("loading")?.hidden === true,
    null,
    { timeout: 60_000 },
  );
  const state = await page.evaluate(() => {
    const fb = document.getElementById("fallback");
    const shown = fb && !fb.hidden;
    const block = shown
      ? fb.querySelector("[data-fb]:not([hidden])")?.getAttribute("data-fb")
      : null;
    return { fallbackShown: !!shown, block };
  });
  // SMOKE_EXPECT_FALLBACK：引擎没有 WebGPU 时，正确的交付是干净的兜底页
  // （no-webgpu / adapter-failed），不是白屏也不是崩溃——A1.4 的 webkit/旧引擎路径。
  if (EXPECT_FALLBACK) {
    if (!state.fallbackShown) {
      fail("期望兜底态（引擎无 WebGPU），页面却正常起来了");
    } else if (state.block === "crash") {
      fail("兜底态是 crash 崩溃页，不是 no-webgpu / adapter-failed");
    } else {
      console.log(`[smoke] 已按预期落到兜底态（${state.block || "未知"}）`);
      saveShot("fallback.png", await page.screenshot());
    }
    if (errors.length) fail(`兜底页仍有报错: ${errors.join(" | ")}`);
    await browser.close();
    process.exit(process.exitCode ?? 0);
  }
  if (state.fallbackShown) {
    fail(`页面落到兜底态（${state.block || "未知"}）——WebGPU 未就绪或崩溃`);
  }

  // 等首帧真正画出来（首帧回调后 egui 还要提交一帧到 canvas）。
  // 结构模式下跳过所有截图（该环境的画布呈现不可信，见文件头的 STRUCTURAL_ONLY 说明）。
  let first = null;
  if (!STRUCTURAL_ONLY) {
    await page.waitForTimeout(1500);
    first = await page.screenshot();
    saveShot("first.png", first);
  }

  // 记录实际建出来的适配器：Linux + swiftshader 与 Windows 走的后端不同，
  // 出整屏单色时第一时间要能判断是哪个 adapter。
  const adapter = await page.evaluate(async () => {
    try {
      const a = await navigator.gpu?.requestAdapter();
      if (!a) return "no-adapter";
      const i = a.info || (await a.requestAdapterInfo?.()) || {};
      return [i.vendor, i.architecture, i.device, i.description]
        .filter(Boolean)
        .join(" / ") || "(no info)";
    } catch (e) {
      return `err: ${e.message}`;
    }
  });
  console.log(`[smoke] WebGPU adapter = ${adapter}`);

  // 归因探针：藏掉画布再抓一张。若这一张是暗色底（#0b0e14 附近），说明白屏来自
  // 画布内容本身；若仍然全白，则是页面/合成层的问题。Linux 软渲染下两者含义完全不同。
  if (first) {
    await page.evaluate(() => {
      document.getElementById("fake_star_system_canvas").style.display = "none";
    });
    await page.waitForTimeout(150);
    const noCanvasBuf = await page.screenshot();
    saveShot("no-canvas.png", noCanvasBuf);
    console.log(
      `[smoke] 藏掉画布后平均色 ${rgbText(meanColor(noCanvasBuf))}（预期接近 ${BG.join(",")}）`,
    );
    await page.evaluate(() => {
      const cv = document.getElementById("fake_star_system_canvas");
      cv.style.display = "";
      // 藏/显会丢焦点，恢复时补回来，别污染后面的自动聚焦断言
      cv.focus();
    });

    // 2) 非背景像素
    const { ratio } = nonBackgroundRatio(first);
    console.log(
      `[smoke] 非背景像素比例 ${(ratio * 100).toFixed(2)}%（平均色 ${rgbText(meanColor(first))}，目标 ${BG.join(",")}）`,
    );
    if (ratio < NON_BG_MIN) {
      fail(`画面几乎为空：非背景像素 ${(ratio * 100).toFixed(2)}% < ${NON_BG_MIN * 100}%`);
    }
  }

  // 3) 键盘可达：不手动 focus，画布应已在 done 阶段拿到焦点（防 tabindex / focus 回归）
  const active = await page.evaluate(() => document.activeElement?.id || "");
  console.log(`[smoke] 首帧后 activeElement = ${active || "(null)"}`);
  if (active !== "fake_star_system_canvas") {
    fail(`画布未自动获得焦点（activeElement=${active || "null"}）——tabindex / focus 回归`);
  }

  // 4) 输入链路：连打 3 字符；像素平台比画面变化，结构平台只验「没崩、没新报错」
  for (const c of ["m", "a", "r"]) {
    await page.keyboard.type(c);
    await page.waitForTimeout(120);
  }
  await page.waitForTimeout(600);
  if (first) {
    const afterType = await page.screenshot();
    saveShot("after-type.png", afterType);
    const changed = diffRatio(first, afterType);
    console.log(
      `[smoke] 输入后画面变化率 ${(changed * 100).toFixed(2)}%（平均色 ${rgbText(meanColor(afterType))}）`,
    );
    if (changed < DIFF_MIN) {
      fail(`输入无响应：画面变化 ${(changed * 100).toFixed(3)}% < ${DIFF_MIN * 100}%`);
    }
  }
  // 区分「渲染空转」与「渲染进程崩了」：能求值说明页面还活着
  const alive = await page
    .evaluate(() => !!document.getElementById("fake_star_system_canvas"))
    .catch((e) => `dead: ${e.message.split("\n")[0]}`);
  console.log(`[smoke] 页面存活检查 = ${alive}`);
  if (errors.length) {
    fail(`页面报错：\n  ${errors.join("\n  ")}`);
  }

  if (!process.exitCode) {
    console.log(
      STRUCTURAL_ONLY
        ? "[smoke] PASS（结构模式）首帧回调 / 自动聚焦 / 输入不崩 / 无报错均正常"
        : "[smoke] PASS 首帧 / 非空画面 / 自动聚焦 / 输入链路均正常",
    );
  } else if (logs.length) {
    // 失败时把控制台最后 25 行打出来（含 warning/info），便于判断是渲染空转还是脚本异常
    console.log("[smoke] 页面控制台（最后 25 行）：");
    for (const l of logs.slice(-25)) console.log(`  ${l}`);
  }
} catch (e) {
  fail(`异常：${e?.stack || e}`);
} finally {
  await browser.close();
}
