# 进度快照

> 更新：2026-12-17 · 未来规划见 [roadmap.md](roadmap.md)
> 本文件记录「走到哪了、下一步做什么」：每完成一个工作包更新一次状态表，不重复 roadmap 的细节。

## 当前版本

- **v0.5.1**（2026-12-17）：工程与发布收尾版——A1.4 完结（`web-rollback.yml` 一键回滚演练 33 s、Chromium 走 CI + Firefox 线上全量过测 + WebKit 验兜底页、缓存决策落定）、smoke 支持 firefox/webkit、B1/B3 明确不做。**无用户可见功能变化**：wasm 与 v0.5.0 同源，167 项测试不变。
- 上一版 **v0.5.0**（2026-12-17）：浏览器化落地版——A0 地基 + A1 可用（含 GitHub Pages 上线）+ B2 Esc 分级 + D1 双平台 web 门禁，167 项测试。桌面行为与 v0.4.0 一致（Esc 仍直接关窗，`CollapsePanel` 只在 web 生效）。
- 再上一版 **v0.4.0**（2026-12-16）：画质三档自适应（硬件探测 + 帧时治理），154 项测试。
- 线上：<https://davelet.github.io/fake-star-system/>（Pages 项目页 + GitHub Actions 构建，`/version.json` 可追溯 commit）。

## 工作包状态（对照 roadmap 第 3 节）

| 编号 | 工作 | 状态 | 备注 |
|---|---|---|---|
| A0.1 | 入口拆分 | ✅ | `src/lib.rs` 承载业务 mod 与 `new_app(cc)`；`main.rs` 只留桌面入口，wasm 目标下空壳 |
| A0.2 | 双目标 Cargo | ✅ | `crate-type=["cdylib","rlib"]` + wasm32 依赖块；`cargo check --target wasm32-unknown-unknown` 全目标通过 |
| A0.3 | trunk 骨架 | ✅ | `index.html`（全屏 canvas + 无 WebGPU 兜底页）/ `Trunk.toml` / `src/web.rs` wasm 入口；`trunk build` / `trunk serve` 验收通过 |
| A0.4 | 时间参数化（`days` 注入） | ✅ | `now_unix_s()` 双端时钟；`reposition(days)` 按需求解、`World.days` 缓存键、`with_days/set_days`；业务层零 `now_days()` 残留；双端对拍 + 切换刷新测试（当时 156 项） |
| A0.5 | CJK 字体子集 | ✅ | `assets/NotoSansSC-subset.otf` 359 KB / 1565 字符（预算 1 MB）；`tools/subset-font.py` 三路取材（源码中文串 + `world.json` + 动态字表），4 项验收测试（全量天体名不缺字 / 体积 / 动态字表 / **源码非 ASCII 全覆盖**，与生成器同口径防漏）过 |
| A0.6 | 崩溃路径分叉 | ✅ | wasm：`console_error_panic_hook` + 自定义错误页（藏 canvas 显 fallback），`?fauxpanic=1` 自检入口；桌面保留 `crash.log` 不动 |
| A0.7 | WebGPU 前置检测 | ✅ | `Trunk.toml` 条件 loader：`navigator.gpu` 才动态 import wasm，否则只显静态说明页、不进 wasm；preload 置空 |
| A0.8 | 体积/异步回读 spike | ✅ **GO** | 首包 gzip **3,185,249 B = 3.185 MB（十进制）= 3.04 MiB** ≤ 4 MB，余量约 0.8 MB（十进制口径：wasm -Oz 3.161 MB + js 0.023 MB + html 0.001 MB；字体/数据均已打入 wasm）；`render_readback_async`（`map_async` + 回调，全程不 `wait_indefinitely`）非阻塞轮询测试过。**浏览器实机验收**（headless Edge + Node 冒烟，证据 `docs/evidence/`）：首帧出画面、中文不缺字、`?fauxpanic=1` 出错误页三项全过；Node 实例化冒烟排除 binaryen 132 与 wasm-bindgen 0.2.130 版本不匹配风险 |
| A0.9 | CI 门禁时序前移 | ✅ | 分支 push / PR 跑门禁（含 wasm check），tag 只发 release |

### A1（Q1：可用）

| 编号 | 工作 | 状态 | 备注 |
|---|---|---|---|
| A1.1 | 初始化三态 | ✅ | `ok` / `no-webgpu` / `adapter-failed` 三态分流：`index.html` 同步脚本拦 `!navigator.gpu` 与自检态，Trunk loader 补 `requestAdapter()` → `requestDevice()` 双探测（探测不过不进 wasm）；文案含浏览器版本建议（Chrome/Edge 113+、Firefox 141+、Safari 26+）与 adapter-failed 四条排查清单；`?fauxno=1` / `?fauxadapter=1` 自检入口；四态截图存 `docs/evidence/a1-*.png`（adapter-failed 真机 `--disable-gpu` 与自检两条路径字节一致） |
| A1.2 | 纹理上限自适应 | ✅ | `quality.rs` 产出独立旋钮 `dpr_cap`（默认 INFINITY 不设上限；仅目标像素 `逻辑 × dpr_eff × render_scale_eff` 撑不住 `max_texture_dimension_2d` 时按 2 → 1.5 → 1 收紧）与 `render_scale_eff = clamp(q.render_scale, 1/dpr_eff, 1.0)` 地板钳制（第 8 节口径）；与 `Tier` 解耦（不由 `params(t)` 产出、不受 Governor 影响）；`app.rs` 启动时从 wgpu adapter limits 填 `max_texture_dim`。验收：4K@2x 全分辨率完整（3840×2160 在 8192/4096 上限都不撞）、手机 1080p@3x 取 `min(3, dpr_cap)=3` 不误钳、5K@2x 撞 4096 收紧 1.5、序列 2→1.5→1 逐档锁定 |
| A1.3 | 首屏分阶段 loading | ✅ | `#loading` 覆盖层（进度条 + 三阶段文案 + 失败「重试」按钮）+ `window.fssLoading(stage,pct)` API；Trunk loader 自己 fetch wasm（ReadableStream 按 Content-Length 上报 0-70%）→ ArrayBuffer 传 glue 实例化；数据解析 70-90%（web.rs creator 闭包上报）、首帧 90-100%（app.rs tick 调 `web::on_first_frame()`，AtomicBool 幂等）；任何阶段抛错 → `fssLoading("fail")` 出重试按钮（`location.reload`）；崩溃页复用 `data-fb="crash"` 块（text_content 免转义 + 重试按钮）；`?fauxfail=1` 自检入口。验收：`tools/throttled-server.py` 限速 200 KB/s（Fast 3G）下 CDP 真实墙钟截图 16% → 65% → 完成首帧（`docs/evidence/a13-*.png`） |

### Q1（2027-02 ~ 04）：可用 — 交互与门禁

| 编号 | 工作 | 状态 | 备注 |
|---|---|---|---|
| B2 | Esc 语义重定义 | ✅ | `esc_action(is_web, search_open, panel_open)` 纯函数分级：桌面恒 `Close`（kiosk 形态不退让），web 上先 `CollapsePanel`（进纯净地图）再 `ExitFullscreen`；搜索态一律 `None`（Esc 已由 `handle_type_search` 消费）。`web.rs::exit_fullscreen()` 仅在 `fullscreen_element()` 非空时调 `document.exitFullscreen()`、忽略 Promise 拒绝。2 项新测试：分级表 7 条断言 + 桌面 Esc 真的发出 `ViewportCommand::Close` 的端到端接线（两种面板态），搜索态复用既有用例。**手感记录**：`CollapsePanel` 是置 `clean_map=true`（面板、提示、比例尺、gizmo 一起藏，比「收起面板」更重，按 roadmap 定义）；未进浏览器全屏时第二级 `ExitFullscreen` 无副作用，顶层 Esc 表现为无响应（浏览器不允许脚本关窗）。**2026-12-17 确认保留该手感**，roadmap B2 措辞已对齐为「进纯净地图 → 退出全屏」。字体子集重生成（1579 字符） |
| D1 | CI 双目标门禁 | ✅ | `ci.yml` 新增 `web-build`（trunk build --release + shim + gzip 体积抽查 ≤ 4 MB）、`web-smoke`（Linux 结构断言）与 `web-smoke-pixels`（Windows 像素断言），覆盖 `tools/smoke.mjs` 的首帧/非空像素/画布自动聚焦/输入链路，且**按项目页子路径形状**跑（dist 拷到 `site/fake-star-system/` 再起服务器，冒烟前逐个确认 wasm/js 200）。像素断言只在 Windows 上判（Linux + SwiftShader 的画布呈现不可信，见坑位），Linux 侧以 `SMOKE_STRUCTURAL_ONLY=1` 只验首帧回调 / 自动聚焦 / 输入不崩 / 无报错；两平台合起来既不丢像素验证、又不被环境差异卡住部署。`build`/`release` 的 `needs` 挂上全部三个 web 门禁，兑现「打 tag 前门禁已绿」（`deploy-pages` 只挂 web 门禁，避免站点被平台二进制构建拖住）。wasm-opt 走 shim：`XDG_CACHE_HOME` 固定 trunk 工具缓存根，shim 经 `WASM_OPT_NODE_SCRIPT` 指向 Node 版 binaryen 132（A0.8 已验证与 wasm-bindgen 0.2.130 组合可用），`chmod +x` 命中 trunk `is_executable` 跳过下载。`web-build` 按 trunk 版本缓存 `~/.cargo/bin/trunk`（源码编译一次后复用），并显式 `setup-node@v4`(22) 因为同一 job 要跑 `npm install binaryen`。冒烟先单浏览器，三浏览器留 A3.2 |

## 跨期坑位记录

- **windows-gnu + cdylib**：mingw ld 导出序号上限 65535，全量导出报 "export ordinal too large"。`.cargo/config.toml` 对 x86_64-pc-windows-gnu 加 `--exclude-all-symbols`；host 侧 cdylib 无消费者，wasm 走 wasm-ld 不受影响。
- **CI 的 rustup**：`rust-toolchain.toml` 钉 `stable-x86_64-pc-windows-gnu`，新版 rustup 对裸 `rustup target add` 报 "target tuple in channel name"，须显式 `--toolchain stable`（门禁首跑拦下）。
- **推送**：本机直连 GitHub 不通，push 走本机代理 127.0.0.1:7890；CI 状态可用 `git credential fill` 的 token 查认证 API（匿名限流 60 次/时）。
- **弱网进度截图**：headless 的 `--virtual-time-budget` 在网络请求 pending 时冻结虚拟时间，截到的永远是进度 0%；要抓「进度中」得走 CDP（`tools/cdp-shot.mjs`，Edge `--remote-debugging-port` + Node 22 自带 WebSocket `Page.captureScreenshot`）按真实墙钟定时截。另：CDP `/json` 的第一个 page target 可能是 Edge 同步欢迎页，须按 URL 匹配 target；headless 首跑会弹登录同步页，加 `--no-first-run --disable-sync`。
- **trunk 的 wasm-opt 下载**：`trunk build --release` 强制跑 wasm-opt，但只从 GitHub release 下载 binaryen（本机直连/代理均超时）。绕法：npmmirror 装 npm `binaryen`（Node 版 wasm-opt 132）到 `tools/.cache/npm-bin/`，用 `tools/wasm-opt-shim.rs`（已入库）编译 shim 转发参数到 Node 脚本，放进 trunk 工具缓存 `%LOCALAPPDATA%/trunkrs/trunk/cache/wasm-opt-<版本>/bin/wasm-opt.exe` 命中。**trunk 升级后需重放**：trunk 按内部版本号找缓存目录（0.22.2 是 `version_131`），版本变了目录名就变，shim 会静默失效、trunk 重新尝试下载——届时用 `strings trunk.exe | grep -oE "version_[0-9]+"` 查新版本号，重编 shim 放进新目录（脚本头有完整安装步骤）。`tools/.cache/` 为本地缓存（源字体 / npm 包 / 编译产物），已 gitignore。`index.html` 的 `data-wasm-opt` 属性：`"0"` = 跳过优化（测未优化上限用），`"z"` = -Oz（生产档）。

- **headless 复现 no-webgpu 不可靠**：新版 Edge 用 `--disable-features=WebGPU` / `--disable-blink-features=WebGPU` 都消灭不了 `navigator.gpu`（API、adapter、device 全通，wasm 照进；headless 黑屏只是无渲染输出）。真机复现 no-webgpu 用 `?fauxno=1` 自检入口；adapter-failed 则 `--disable-gpu` 真机稳定复现（`navigator.gpu` 在、`requestAdapter()` 返回 null）。

- **部署子路径（GitHub Pages 项目页）**：trunk 默认把 `{base}` 填成 `/`，loader 若拼 `'{base}{wasm}'` 会请求 `/xxx.wasm`——项目页在 `/<repo>/` 下，直接 404、进度卡在下载阶段。现改为 `new URL('{wasm}', document.baseURI)` / `new URL('{js}', document.baseURI)` 相对解析，根路径、`/<repo>/`、Cloudflare Pages 通用；**不要再改回拼 `{base}`**。本地验法：把 dist 拷到 `preview/<repo>/`、`python -m http.server` 起在 `preview/`，访问 `/<repo>/` 即可（见 `docs/web-deploy.md` 的「本地预检」）。
- **首屏两个超时**：wasm 下载走 `AbortSignal.timeout(60 s)`（抓网络挂起）；启动看门狗从 `data` 阶段（wasm 已下载、glue 即将实例化）起算 30 s，覆盖「GPU 设备初始化卡住」与「首帧卡住」两段——只在 `frame` 阶段起算的话，eframe 在 creator 之前挂死会把用户永远停在 75%。两者都落到失败态 + 重试。
- **Linux + SwiftShader 的画布是纯白（未解决，已隔离）**：ubuntu-latest 的 Chromium + swiftshader 上，页面与截图管线都正常（纯红探针 `rgb(255,0,0)`、藏掉画布后平均色 `rgb(11,14,20)` 即 `#0b0e14` 底色、页面无 pageerror），但**有画布时整页 `rgb(255,255,255)`、PNG 仅 616 字节**——即 WebGPU 画布内容在该后端呈现为白。已试并排除：`createImageBitmap(canvas)` 页内读回（本地实测恒为 `rgb(0,0,0)`，Chromium 不把 WebGPU 画布内容暴露给 2D 拷贝）、`--disable-gpu-compositing` + `--enable-unsafe-swiftshader`、`--disable-vulkan-surface`、Xvfb 有头窗口、favicon 404。**结论：不是截图/钩子问题，是渲染呈现差异**（同 adapter 指纹 `google / swiftshader` 在 Windows 上正常：非背景 14.3–14.7%、打字变化 5.4–5.8%）。故像素断言放 Windows runner（`web-smoke-pixels`），Linux 侧降为结构断言；真因（wgpu 30 / Dawn-SwiftShader-Vulkan）待查，查到后再把像素断言收回 Linux。
- **deploy-pages 的产物列表竞态**（2026-12-17）：`upload-artifact` finalize 后立即跑 `deploy-pages`，它查「本 run 的 artifacts 列表」可能拿到 0 个（`Found 0 artifact(s)` 直接失败，实测 4 次撞 1 次）——秒级最终一致窗口。`web-rollback.yml` 在 upload 与 deploy 之间 `sleep 10` 规避（仍在回滚 ≤1 分钟内）；`ci.yml` 的 deploy-pages 同结构暂未撞过，若哪天撞了同样加等待。
- **Playwright 各引擎的 WebGPU 差异**（2026-12-17）：firefox-1586 **无头下 `requestAdapter()` 恒 null**（`dom.webgpu.enabled`/`webgpu.force-enabled` 都救不回），有头（`SMOKE_HEADED=1`）正常出 adapter 与画面；webkit-2405 构建**没有 `navigator.gpu`**，只能验 `no-webgpu` 兜底（用 `SMOKE_EXPECT_FALLBACK=1`）。npm 装 playwright 浏览器：`PLAYWRIGHT_DOWNLOAD_HOST=https://cdn.npmmirror.com/binaries/playwright` 比直连微软 CDN 快约 10 倍（本机实测 640 KB/s vs 40 KB/s）。

## 下一步（按 roadmap 顺序）

1. D3 测试增长：167 → 200+（web 相关逻辑抽纯函数做 native 单测：时间参数化、深链解析、`dpr_cap` clamp、字体注册）
2. A2 系列（前置 A0.4 / A0.8 已解锁）：A2.1 深链、A2.2 截图导出、分享卡、触控、移动画质档

## 已决定不做

- **B1 常驻搜索框**（2026-12-17）：放弃。**理由不是「不需要中文」**——中文名匹配器仍在（`src/tests.rs:3062` 断言 `cat.search("火星")` 命中火星），只是当前没有把输入法上屏文本接进来的通道；放弃是因为收益不抵成本：为一个非日常查询路径要引入常驻输入框的焦点让路、`Tab` / `Esc` 的优先级协商、与 typeahead HUD 抢顶部，还要放宽 `tools/smoke.mjs` 的 `activeElement === fake_star_system_canvas` 断言。而拼音是等价可达路径，且有回归保护（`src/tests.rs:3028` `hx`→火星、`3052` `huoxing`→火星）。隐式 typeahead 保持现状；README 改为区分「输入通道」与「匹配器」：通道只吃按键，中文名请打拼音。**实现注（重启入口）**：中文输入法上屏走 `Event::Ime(ImeEvent::Commit)`（桌面 winit `Ime::Commit` / 浏览器 `compositionend`），不是 `Event::Text`，而 egui 只在 `TextEdit` 持焦点时才产出 `IMEOutput`（桌面据此 `set_ime_allowed`、浏览器据此定位 text agent，见 `eframe-0.38.0/src/web/text_agent.rs:243`）。
- **B3 键盘可达性**（2026-12-17）：放弃。**理由**：Tab 焦点环与现有「Tab 切纯净地图」语义直接冲突，焦点让路协商的复杂度刚在 B1 评估过一轮；方向键巡览要给画布拾取做键盘化并牵动大量测试；无鼠标设备场景占比低，不抵成本。`esc_action` 的 Esc 分级（B2）不受影响。屏读 B4 失去前置，维持 2028 延后（若重启 B3 才有意义）。

## 已备交付且已上线

- `A1.4`（2026-12-17 收尾完成）：GitHub Pages 站点 <https://davelet.github.io/fake-star-system/> 已发布（`deploy-pages` job，推 `v*` tag 或 `workflow_dispatch` 手动触发）；`tools/prepare-deploy.mjs` 产出 `/version.json`（version + commit + wasm/js 字节数）；`docs/web-deploy.md` 含方案 A/B、自定义域与回滚。**收尾三项**：①**回滚演练通过**——新增 `web-rollback.yml`（从历史 run 的 `web-dist` 产物直接重部署，`tag` 或 `run_id` 两种寻址，不重构建），演练「master 预览态 → 回滚 v0.5.0」dispatch→线上翻转 **33 s**（run 50029040857），≤1 分钟验收线内；②**三浏览器过测**——Chromium 走 CI（Linux 结构 + Windows 像素）；Firefox（playwright firefox-1586，有头）对线上站全量 PASS：非背景 12.97%、打字变化 9.60%、自动聚焦、无报错（证据 `docs/evidence/a14-firefox/`）；WebKit（Safari 引擎近似）无 `navigator.gpu`，验的是 `no-webgpu` 兜底页干净落地、无报错（证据 `docs/evidence/a14-webkit/`）。**真 Safari 26 本机（Windows）无法验证**，待 macOS 实机过一眼——已知差异面只有 WebGPU 可用性，不支持时的路径已被三态兜底覆盖；③**缓存决策**——保留 GitHub Pages（hash 文件名已保缓存正确性，`immutable` 长缓存属性能优化，留 Cloudflare 可选方案），自定义域无需求跳过。
- `D1`：web 双平台门禁已在 Actions 实跑通过（Linux 结构断言 + Windows 像素断言 + wasm 构建 + 质量门），`build`/`release`/`deploy-pages` 的 `needs` 均挂齐。
