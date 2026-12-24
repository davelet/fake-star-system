# fake star system 中长期规划（2027）

> 建档：2026-12-16 · 基线版本：v0.4.0（`Cargo.toml` 工作区版本号，尚未打 tag；最新 tag 为 v0.3.1）· eframe 0.38 / egui 0.38 / wgpu 30，154 项测试
> 覆盖周期：2026-12 准备期 + 2027-01 ~ 2027-12 执行期
> 主线：把桌面程序做成「一条 URL 打开即用」的浏览器应用，并围绕这件事补齐交互、数据、工程四条支撑线。

---

## 1. 一年后要达成什么

北极星：**任何使用支持 WebGPU 的浏览器的人，打开一个网址就能进入完整的太阳系，无需下载、无需安装、桌面版体验不退化。** 不支持 WebGPU 的浏览器降级为静态说明页（A0.7 / A1.1），不承诺能进入。

| 维度 | 现在（桌面 v0.4.0） | 2027 年底目标 |
|---|---|---|
| 获取方式 | 下载 3 个平台二进制 / 源码构建 | 一条 HTTPS 链接，桌面 + 平板 + 手机浏览器 |
| 首屏可交互 | 本地约 1 s | 宽带 P75 ≤ 2 s，4G P75 ≤ 5 s |
| 首包体积 | gzip 数据 31 KB（内嵌） | wasm 首包 ≤ 4 MB gzip（含字体与数据） |
| 帧率 | 桌面 60 fps（三档自适应） | 1280×720 中端集显 60 fps；1080p 移动端 ≥ 30 fps |
| 可达性 | 桌面 kiosk 全屏 | 视角/时间/图层可写进 URL，可分享、可回退 |
| 质量门禁 | 154 测试 + fmt/clippy/test | ≥ 200 测试 + 三浏览器冒烟 + wasm 构建门禁 |
| 故障可见性 | 本地 `crash.log` | 浏览器端初始化失败/崩溃/掉帧可上报，可按设备/浏览器维度归类 |

不在这一年里的：账号体系、多用户协同、云端渲染、WebGL/glow 双后端（除非第 6 节触发条件成立）、商业化能力。观测上报只接无状态的匿名事件收集端点，不引入用户数据存储。

---

## 2. 现状基线

把「能不能搬」和「搬过去会坏在哪」先钉在事实层面，后续所有工作包都以这张表为依据。证据一律用**符号名 / 函数名**引用，不写行号——行号会随每次合入漂移。

| 事实 | 证据（符号名） | 对规划的含义 |
|---|---|---|
| 数据构建期嵌入 | `build.rs` 把 `data/world.json`（175 KB）gzip 进 `OUT_DIR`；`world::WORLD_JSON_GZ` 的 `include_bytes!` + `world::load_tables()` 解压 | 浏览器端零运行时文件 IO，首包一次拉齐 |
| 渲染只用 wgpu 最小特性集 | `GpuState::new` / `make_targets` / `FrameCallback::prepare` 里的 `blit_pipeline`：离屏 `Rgba8Unorm` + `Depth32Float` + 一次 blit；全库无 push constant / storage buffer / compute / MSAA / 特殊 feature | WebGPU 全支持，搬运不改管线 |
| 业务层无窗口 / 文件 / 线程调度假设 | 限定在**会被 A0.1 打进 `lib.rs` 的业务层**里，平台相关的只有三处：`app::tick` 退出分支的 `egui::ViewportCommand::Close`（web 上为空操作）；`world::now_days()` 的 `std::time::SystemTime`（见下行）；`app::hardware_from_cc` 的 `std::thread::available_parallelism()`（wasm 取不到真实核数，A2.5 换源） | 双入口可以共用同一套 `app/draw/camera/world/quality`。`main.rs` 里另有 `std::env`（LOCALAPPDATA / XDG_STATE_HOME / FAKE_SELFTEST）、`std::fs`（`crash.log`）、panic hook 的 `SystemTime` 和 `ViewportBuilder::with_fullscreen`，由 A0.1 入口拆分与 A0.6 崩溃分叉隔离在桌面入口，不进 wasm 产物 |
| eframe 自带 web 后端 | `eframe-0.38.0/src/web/` 的 `web_runner.rs` 与 `web_painter_wgpu.rs` | 不需要自建 wasm 事件循环 |
| 时间源在 wasm 上会崩 | `world::now_days()` 用 `std::time::SystemTime::now()`；wasm32-unknown-unknown 上 std 直接 panic，而 `draw::build_scene` 每帧调用（`unwrap_or` 救不了 `SystemTime::now()` 自身） | **硬阻塞，必须最先修** |
| 时间在启动期一次性固化 | `world::load_tables()` 启动取一次 `days = now_days()`，把 bodies / moons / exoplanets 的 `pos`、`parent_pos` 用 `position_at(days)` 算好存进 `TABLES`；`World::new()` 只做 clone | **被藏起来的地基工程**：深链的 `t=`、时间轴拖动都要求按 `days` 重算，是两者共用的前置 |
| 中文字体依赖系统 | egui 默认字体只有 Ubuntu-Light / Hack / NotoEmoji；eframe `Cargo.toml` 里 `system_fonts` 相关 feature 的 `cfg(not(target_arch = "wasm32"))` target 限定仅对非 wasm 生效 | 浏览器里中文全是方块，必须自带 CJK 子集；子串集还得覆盖 `data/world.json` 的中文名 |
| 画质档位已就位 | `quality.rs` 的 `TIER` 原子量 + `Governor::observe`（`SLOW_AVG` 降 / `FAST_AVG` 升，30 帧滑动窗口，窗口满后连续 8 / 90 **帧**才动一档，毫秒值以代码为准），只裁渲染层绘制量 | web 的 Low 档复用同一套抽稀旋钮；新增的 `dpr_cap` 应作为**独立于 `Tier`** 的旋钮（口径见第 8 节） |
| 全屏是无边框 kiosk | `main()` 里 `eframe::egui::ViewportBuilder::with_fullscreen(true)` | 浏览器无法自动全屏（需用户手势），语义要改 |
| CI 只在打 tag 时跑 | `.github/workflows/ci.yml` 的 `on.push.tags: ["v*"]` + `workflow_dispatch`，分支 push / PR 不构建 | 「红则不许打 tag」在现状下不成立（打了 tag 才知道红），门禁时序得先改 |

---

## 3. 工作包

编号规则：`A` 浏览器化主线，`B` 交互可达性，`C` 数据与时间，`D` 工程与发布。每条给产出与验收，验收未达不进入下一期；`规模` 用 `S`（≤ 3 天）/ `M`（1~2 周）/ `L`（> 2 周）标注，B/C/D 的季度归属与跨组依赖见第 4 节。

### 3.1 主线 A：浏览器化

#### 准备期（2026-12 ~ 2027-01）

A0.4 / A0.8 / A0.9 是三项 go/no-go 前置：未通过不进入 Q1。

| 编号 | 工作 | 产出 | 验收 | 规模 |
|---|---|---|---|---|
| A0.1 | 入口拆分 | `src/lib.rs` 承载全部 `mod` 与 `new_app(cc)`；`main.rs` 只留桌面入口 | 桌面 `cargo run` 行为不变，154 测试全绿 | S |
| A0.2 | 双目标 Cargo 配置 | `[lib] crate-type=["cdylib","rlib"]`；`cfg(target_arch="wasm32")` 依赖块（wasm-bindgen / wasm-bindgen-futures / js-sys / web-sys / console_error_panic_hook） | `cargo check --target wasm32-unknown-unknown` 通过 | S |
| A0.3 | trunk 骨架 | `index.html`（全屏 canvas + 静态兜底页）、`Trunk.toml`、`dist/` | `trunk serve` 本地起得来 | S |
| A0.4 | **时间源统一与位置参数化（前置地基）** | `world::now_unix_s()`（wasm 走 `js_sys::Date::now()/1000.0`，桌面走 `SystemTime`）；把 `load_tables()` 中启动期固化的 `days` 改成可注入参数，位置由 `position_at(days)` 按需求解并按 `days` 做缓存键；`build_scene` 各调用点不再各自取 `now_days()` | 浏览器首帧不 panic；同一 `days` 下桌面/浏览器位置逐项对拍一致；切换 `days` 后 bodies / moons / exoplanets 的 `pos`、`parent_pos` 同步刷新。**是 A2.1 与 A4.1 的共用前置** | L |
| A0.5 | CJK 字体 | `assets/NotoSansSC-subset.otf` + `tools/subset-font.py`；取材同时扫源码中文串、`data/world.json` 的中文字段与运行时动态字表（`format!` 拼的文案）；注册为 Proportional/Monospace 兜底 | 页面所有中文标签/提示/搜索结果显示正常，**搜索命中任意天体中文名不缺字**，体积 ≤ 1 MB | M |
| A0.6 | 崩溃路径分叉 | wasm：`console_error_panic_hook` + `WebRunner` 内置 panic 页；桌面：保留 `crash.log` | 人为 panic 一次，浏览器出现可读错误页而非白屏 | S |
| A0.7 | WebGPU 前置检测 | `index.html` 内联脚本检测 `navigator.gpu`，不可用直接显示静态说明页（不进 wasm） | 禁用 WebGPU 的浏览器打开有明确文案，不再空白 | S |
| A0.8 | 体积与异步回读 spike（go/no-go） | 实测 `trunk build` 产物 gzip 体积；用 `copy_texture_to_buffer` + `map_async` 跑通一次离屏纹理异步读取 | 首包 ≤ 4 MB **gzip，含 CJK 字体与 31 KB 数据在内**，有实测数据支撑（按 1 MB 字体 + 2 MB 上下 wasm 估算；wasm 估算已含 egui 三个默认内嵌字体与 31 KB gzip 数据，不要与"含 CJK 字体与数据"重复计入；余量不到 1 MB，超预算先砍字体子集或拆包，不动抽稀旋钮）；回读不阻塞 wasm 主线程。不达标则先调整 A3.3 目标或砍 A2.2，不带着未验证的体积假设进 Q1 的 TTI 承诺 | M |
| A0.9 | CI 门禁时序前移 | `.github/workflows/ci.yml` 的 `on` 由 `push: tags: ["v*"]` 扩为分支 push / PR 触发，tag 只负责 release 产物 | PR 未绿不能合并；打 tag 之前门禁已经跑过（为 D1 铺路） | S |

#### Q1（2027-02 ~ 04）：可用

| 编号 | 工作 | 验收 | 规模 |
|---|---|---|---|
| A1.1 | 初始化三态：`ok` / `no-webgpu` / `adapter-failed`，文案给出浏览器建议 | 三态可人工复现并截图存档 | S |
| A1.2 | 纹理上限自适应：由 `quality.rs` 产出独立渲染旋钮 `dpr_cap`，**默认不设上限**（即 `dpr_eff = dpr`）；仅当 `limits.max_texture_dimension_2d` 撑不住时才按 2 → 1.5 → 1 逐步收紧，**与 `Tier` 解耦、不改画质档**；`render_scale` 的钳制规则见第 8 节 | 3840×2160@2x 打开不报错，画面完整；未撞纹理上限的手机 1080p@3x 仍取 `min(3, dpr_cap) = 3`，不被 cap 序列误钳到 2 | S |
| A1.3 | 首屏分阶段 loading（wasm / 数据解压 / 首帧），失败可重试 | 弱网模拟（Fast 3G）下有进度、可重试 | M |
| A1.4 | 静态托管上线：Cloudflare Pages（或 GitHub Pages）+ 自定义域 + HTTPS + 缓存头（wasm 带 hash 长缓存、index 不缓存）+ 一键回滚 | 三个浏览器实机各过一遍；回滚到上一版 ≤ 1 分钟 | M |

#### Q2（2027-05 ~ 07）：好用

| 编号 | 工作 | 验收 | 规模 |
|---|---|---|---|
| A2.1 | URL 深链：`?to=sun&d=0.02&yaw=..&pitch=..&t=2027-06-01T12:00Z&layer=membrane,orbit`，写入用节流 `replaceState`（依赖 A0.4 的 `days` 注入）。`to` 解析出 `Camera::target`，`d` 是 `Camera::dist`；原方案只有 `to/d`，**缺 `yaw` / `pitch` 就还原不了视角** | 复制链接在新标签打开，**视角（`target` / `dist` / `yaw` / `pitch`）、时间、图层完全一致**；浏览器前进后退可用 | M |
| A2.2 | 截图导出：新建 `copy_texture_to_buffer` → 异步 `map_async` → PNG 下载路径（依赖 A0.8）。现有 `render_readback` 是 `#[cfg(test)]` 且用 `poll(wait_indefinitely)` 同步等待，wasm 主线程不能这样阻塞，**不可复用**；`make_targets` 的 `COPY_SRC` usage 可复用 | 导出图与屏幕一致（逐像素对比允许抗锯齿差异）；导出期间不掉帧 | M |
| A2.3 | 分享卡片：canvas → `toBlob` → 剪贴板（含二维码指向当前深链） | 粘贴到聊天工具后二维码可扫、链接可回跳 | S |
| A2.4 | 触控适配：单指旋转、双指缩放/平移、双击复位、长按替代右键 | iPad 上完成「搜索 → 跳转 → 缩放 → 复位」全流程 | M |
| A2.5 | 移动画质档：`Hardware` 本就是可注入的 `pub struct`（`Governor::new(hw)` 已接受），无需再改造；web 侧构造 `Hardware` 时把 `parallelism` 改由 `navigator.hardwareConcurrency()` 填充（wasm 上 `available_parallelism` 拿不到真实值，`detect_tier` 会把所有设备按「0~2 核」统一扣分）。注意浏览器指纹防护会钳制该值（如 Firefox RFP 固定返回 2），取不到时按 0 兜底并接受保守档，GPU 侧沿用 wgpu adapter；Low 档组合 blit 倍率、装饰星 stride，并叠加 A1.2 的 `dpr_cap`（**DPR 不写进 `Tier` 参数**） | 手机 1080p 长按旋转 30 s 平均 ≥ 30 fps；DevTools 设备模拟下 `Hardware.parallelism` 与 `navigator.hardwareConcurrency` 逐项一致，含 RFP 钳制值与取不到时的 0 兜底两个用例 | M |

#### Q3（2027-08 ~ 10）：可靠

| 编号 | 工作 | 验收 | 规模 |
|---|---|---|---|
| A3.1 | 观测上报（轻量）：`webgpu_init_fail` / `first_frame_ms` / `fps_p50` / `panic` 四类事件，采样率可配；**只接无状态匿名事件收集端点，不落用户数据**（第 7 节边界） | 后台能看到真实设备的失败分布 | M |
| A3.2 | 三浏览器冒烟：Playwright 跑 Chrome/Edge/Firefox，断言首帧非空像素 > 5%、搜索 3 字符出结果、跳转后出现目标标签 | CI 里绿灯 30 次连续不 flaky | M |
| A3.3 | 体积收敛：`wasm-opt -Oz`、wgpu 无用后端裁剪、字体/数据分包（以 A0.8 实测为基线） | 首包 ≤ 4 MB gzip，冷启动宽带 P75 ≤ 2 s | M |
| A3.4 | PWA：Service Worker 缓存 wasm 与数据 + manifest | 二次访问 ≤ 1 s，断网可打开已缓存版本 | M |

#### Q4（2027-11 ~ 12）：扩展

| 编号 | 工作 | 验收 | 规模 |
|---|---|---|---|
| A4.1 | 时间轴：J2000 ~ 2050 拖动改时间，与光速演示互斥。**依赖 A0.4；A2.1 落地后即可提前实施，若 A0.4 未达标则降级为只读时间显示** | 拖动 60 s 不掉帧；松手后轨道与标签同步 | M |
| A4.2 | 星历升级：离线预计算包替代纯 Kepler 近似，**采样步长按各天体轨道周期的 1/50 ~ 1/100 取**（水星 88 天、木卫一 1.77 天，按月采样连一个周期都覆盖不了），再插值 | 抽 10 个天体，把界面位置与打包所用采样点逐点对拍，**相对采样点的插值误差 < 0.1°**（只验插值密度，不验源本身精度）。**这是与离线星历源的一致性验收，不是精度升级**：从现有 Kepler 模型重采样再插值只提高插值密度，界面仍只承诺示意级（联动 C3） | L |
| A4.3 | 双语 UI：中/英切换，字体按语言分包 | 两种语言都无缺字，切换不重载 wasm | M |
| A4.4 | 数据热更（可选 overlay）：CDN 上的 `world.json` 带 sha256 与计数校验，失败自动回落内置（**依赖 C1 的 `schema_version`、C2 的计数断言脚本**） | 灰度更新一个恒星名，不重新发版即可生效；计数不一致时拒绝加载 | M |

### 3.2 主线 B：交互可达性

| 编号 | 工作 | 为何做 | 验收 | 季度 | 规模 | 依赖 |
|---|---|---|---|---|---|---|
| B1 | 常驻搜索框（与 typeahead 并存，可收起）——**2026-12-17 决定不做** | 原为浏览器隐形输入框对 IME 不友好而设；经评估后放弃：搜索不需要中文（中文名用拼音/首字母已覆盖），不值得为 IME 引入常驻输入框的焦点/让路复杂度。保留隐式 typeahead，README 改为明示「搜中文名用拼音」 | —（不做） | — | — | — |
| B2 | Esc 语义重定义 | web 上不能"退出程序" | Esc = 进纯净地图（`clean_map`：面板、提示、比例尺、gizmo 一起藏） → 退出浏览器全屏（分级，不直接失效）。未进全屏时第二级无副作用、顶层 Esc 表现为无响应，浏览器不允许脚本关窗，此为接受的终点 | Q1 | S | A0.1 |
| B3 | 键盘可达性：Tab 焦点环、方向键巡览天体——**2026-12-17 决定不做** | 原为「桌面快捷跳转在无鼠标设备上不可用」而设；经评估后放弃：Tab 语义与现有「Tab 切纯净地图」冲突（同类焦点让路复杂度刚在 B1 评估过一轮），方向键巡览要给画布拾取做键盘化并牵动 167 项测试；无鼠标场景占比低，不抵成本 | —（不做） | — | — | — |
| B4 | 屏读播报（明确延后到 2028） | 富媒体地图类应用的基本无障碍要求 | 焦点变化时播报天体名与距离 | 2028 | M | B3（若重启） |
| B5 | 悬停名片：鼠标停在天体标记或其名牌上，旁边弹出该天体的参数卡——**2026-12-21 已交付（v0.5.2）** | 原来悬停只有「名字 + 距离」两行提示，看不出大小/结构/温度这类真正想比较的物性 | 卡片不越界、不压自己的名牌、优先避开浮动面板；太阳卡含大小 / 质量 / 结构 / 核心与日冕温度 / 1 AU 折合 107.5 个太阳直径；未写人工文案的天体按 `world.json` 真实数据自动成卡 | Q1 | M | A0.5（字体子集需覆盖卡片文案） |

### 3.3 主线 C：数据与时间

| 编号 | 工作 | 验收 | 季度 | 规模 | 依赖 / 被依赖 |
|---|---|---|---|---|---|
| C1 | `world.json` 增 `schema_version` 与校验脚本 | 版本不符给出明确失败信息，不静默半解析 | Q3 | S | **被 A4.4 依赖** |
| C2 | 计数断言流程化：改数据时脚本打印 205/338 等断言的 diff | 数据变更不靠人肉对齐 `world.rs` 里的计数 | Q3 | S | C1；被 A4.4 依赖 |
| C3 | 精度分级标注：界面明示「Kepler 近似 / 预计算星历」 | 用户能知道当前精度来源，避免误当星历引擎 | Q4 | S | A4.2 |

### 3.4 主线 D：工程与发布

| 编号 | 工作 | 验收 | 季度 | 规模 | 依赖 |
|---|---|---|---|---|---|
| D1 | CI 双目标：native 三件套 + `cargo check --target wasm32` + `trunk build` + Playwright 冒烟；门禁跑在**分支 push / PR** 上，tag 只触发 release 产物 | 分支 push / PR 上任一目标红则不许合并，打 tag 前门禁已绿（修掉「打了 tag 才知道红」的时序倒置） | Q1 | M | A0.9、A0.2 |
| D2 | 发布同版：桌面三平台与 web 产物共用 tag 与版本号，web 额外输出 `/version.json` | 版本可追溯，线上与 tag 一一对应 | Q1 | S | D1、A1.4 |
| D3 | 测试增长：web 相关逻辑抽成纯函数做 native 单测（时间参数化、深链解析、`dpr_cap` clamp、字体注册） | 测试 ≥ 200，新增逻辑覆盖率不低于现有均值 | Q1 ~ Q4 持续 | L | A0.1、A0.4 |
| D4 | 文档：README 增 Web 章节，`docs/web-deploy.md` 写部署与回滚手册 | 换一台新机器照文档能在 30 分钟内发布一次 | Q1 | S | A1.4 |

---

## 4. 季度节奏

| 时间 | 主题 | 交付（A + B/C/D） | 通过条件 | 关键依赖 |
|---|---|---|---|---|
| 2026-12 ~ 2027-01 | 打通 | A0.*：本地能跑、中文不缺字、不崩；含 A0.4 时间参数化、A0.8 体积/回读 spike、A0.9 门禁时序 | `trunk serve` 首帧正常；A0.4 / A0.8 / A0.9 三项 go/no-go 通过 | — |
| 2027-02 ~ 04 | 可用 | A1.*：上线可访问；B2；D1 / D2 / D4，D3 起步 | 三个浏览器实机通过；PR 门禁生效 | A0.9 → D1；A0.2 → D1 |
| 2027-05 ~ 07 | 好用 | A2.*：深链、截图、触控；D3 持续 | 链接可复现视角，平板全流程可用 | A0.4 → A2.1；A0.8 → A2.2；A1.2 → A2.5 |
| 2027-08 ~ 10 | 可靠 | A3.*：观测、冒烟、体积、PWA；C1 / C2；D3 持续 | 首包 ≤ 4 MB，CI 连续 30 次绿 | A0.8 → A3.3 |
| 2027-11 ~ 12 | 扩展 | A4.*：时间轴、星历、双语、热更；C3；D3 收口 ≥ 200 测试 | 时间轴可用；相对采样点的插值误差 < 0.1°，界面标注精度来源（C3） | A0.4 → A4.1；A4.2 → C3；C1 / C2 → A4.4 |
| 2028 | 延后项 | B4 屏读播报（仅当 B3 重启后才有意义） | 焦点变化时播报天体名与距离 | — |

跨组依赖按上表锁定：**A0.4 是 A2.1 / A4.1 的共用前置，C1 / C2 是 A4.4 的前置，A0.9 是 D1 的前置**；前置未绿则后续包整体顺延，不得跳期实施。

每季度末做一次「桌面不退化」回归：三平台 release 构建 + 全量测试 + 手动跑一遍预设镜头，任一退化则该季度不计完成。

---

## 5. 指标口径

| 指标 | 采集方式 | 目标 |
|---|---|---|
| 首屏可交互（TTI） | 上报 `first_frame_ms` | 宽带 P75 ≤ 2 s，4G P75 ≤ 5 s |
| 首包体积 | `trunk build` 产物统计 | ≤ 4 MB gzip |
| 帧率 | 内置 FPS 直方图 | 桌面端 1280×720 P50 ≥ 58；移动 1080p P50 ≥ 30 |
| 初始化失败率 | `webgpu_init_fail / 总访问` | ≤ 5% |
| 崩溃率 | `panic / 总访问` | ≤ 0.5% |
| 测试规模 | CI 报表 | ≥ 200，冒烟 12 条 |

---

## 6. 风险登记

| 风险 | 概率 | 影响 | 缓解 | 重新评估的触发条件 |
|---|---|---|---|---|
| WebGPU 覆盖率不足（企业策略、旧 Safari、驱动黑名单） | 中 | 高 | 页面级检测 + 明确指引；不做 GL 后端 | 真实访问 `no-webgpu` 占比**连续两月 > 5%**（与第 5 节的 ≤ 5% 目标对齐）时立项评估 glow 双后端（6 条 WGSL 改 GLSL） |
| wasm 首包超 4 MB / 异步回读阻塞主线程 | 中 | 高 | A0.8 准备期 spike 提前实测体积与 `map_async` 路径 | spike 实测 > 4 MB 即触发 go/no-go：调整 A3.3 目标或砍 A2.2，不再带病进 Q1 |
| 时间参数化改造引入位置漂移 | 中 | 高 | A0.4 的双端位置对拍 + 季度末「桌面不退化」回归 | 同一 `days` 下桌面/浏览器位置不一致，或预设镜头漂移 > 1 px |
| 4K/高 DPI 撞纹理上限 | 中 | 中 | A1.2 的 `dpr_cap` 自适应 | 出现"黑屏但有 UI"报告 |
| 中文字体撑大首包 / 数据中文名缺字 | 高 | 中 | 子集化（扫源码 + `world.json` + 动态字表）+ 按语言分包 | 首包 > 4 MB（即目标失守），或出现一次天体中文名缺字 |
| 移动 GPU 性能不足 | 高 | 中 | Low 档 + `dpr_cap` + 装饰元素 stride | 移动 P50 < 30 fps（连续两版） |
| 双入口维护漂移 | 中 | 高 | 业务层禁用 wasm 专属 cfg 蔓延，CI 双构建 | wasm 构建一个月内破两次 |
| 数据热更破坏计数断言 | 低 | 高 | overlay + sha256 + 计数校验 + 自动回落 | 出现一次计数不一致 |
| 星历精度承诺失控 | 中 | 中 | 界面明示精度来源，只承诺示意级（C3）；A4.2 只验「相对采样点的插值误差 < 0.1°」，不验源本身精度 | 出现一次"位置不对"的实质反馈 |

---

## 7. 明确不做

- 不为了浏览器兼容重写渲染管线（three.js/Babylon 路线，工作量 3–6 周且丢失现有着色器资产）。
- 不做 WebGL/glow 双后端，除非第 6 节的 `no-webgpu` 触发条件成立。
- 不做云端渲染与远程串流（每并发一台 GPU 机器，成本与操作延迟都不划算，仅保留为内部演示的临时手段）。
- 不做账号、协同、评论这类服务端能力；A3.1 的观测上报只接无状态匿名事件收集端点，不建用户数据存储、不做用户级归因。
- 不在首屏同步调用在线星历 API（离线包优先，保护 TTI）。

---

## 8. 与现有工程约定的兼容性

以下约定在规划期内不得破坏，任何工作包与之冲突时改方案、不改约定：

- **数据规模断言不动**：205 恒星 / 338 系外行星的计数断言、`Scene::star_visible`、右侧列表与 typeahead 目录保持同源。
- **画质只裁渲染层**：`quality.rs` 的"绝不按机器配置裁 `world.json` 星体表"继续有效。DPR 口径定死：**`Tier` 只管抽稀**（装饰星 stride / belt stride / 轨道段数 / blit 倍率），**`dpr_cap` 是与之独立的渲染旋钮**，由 `quality.rs` 统一产出、受纹理上限约束；A1.2、A2.5 与本节共用这一口径，任何工作包不得把 DPR 塞进 `Tier` 参数。两个倍率是**串联的两次采样**：`目标像素 = 逻辑尺寸 × dpr_eff × render_scale_eff`，其中 `dpr_eff = min(dpr, dpr_cap)`。
  地板约束是**钳制，不是禁令**：`render_scale_eff = clamp(q.render_scale, 1.0 / dpr_eff, 1.0)`，钳制逻辑也放在 `quality.rs`。原因是现有 `LOW.render_scale = 0.65`、`MEDIUM = 0.85`：若把「`dpr_eff × render_scale ≥ 1.0`」写成禁令，普通 1080p@1x 桌面（软件适配器 / 低配机直接判 Low 的最常见路径）得 0.65、Medium 得 0.85，全都不合规，且会让 `dpr_cap` 的下限反过来由 `Tier` 决定，与上一段的"独立"自相矛盾。钳制后 @1x 让 `render_scale_eff = 1.0`（失去降分辨率收益，但 stride / 段数抽稀仍生效），高 DPI 时 `1/dpr_eff` 变小、倍率照常生效：4K@2x 得 1.3、手机 1080p@3x 得 1.95。这里的"独立"指**参数归属独立**（`dpr_cap` 不由 `params(t)` 产出、不受 `Governor` 升降档影响），不是数值互不影响。
- **时间源单一**：`days` 由 A0.4 统一注入，业务层不得各自调用 `now_days()`；桌面与浏览器在同一 `days` 下必须给出逐项一致的位置。
- **搜索规则不动**：单字母档位、死键拒收、`qz` 这类弱匹配现状由测试锁定。
- **提交前三件套**：`cargo fmt --check` / `cargo clippy --all-targets` / `cargo test`，wasm 侧额外加 `cargo check --target wasm32`。
- **桌面形态不退让**：kiosk 全屏、无边框、Esc 退出的行为只允许在 web 侧用 cfg 分叉，桌面路径保持原样。

---

## 9. 变更记录

| 日期 | 版本 | 变更 |
|---|---|---|
| 2026-12-16 | v1.0 | 建档：确立浏览器化为主线，给出 A/B/C/D 四组工作包、季度节奏、指标与风险 |
| 2026-12-16 | v1.1 | 基线复核：时间参数化并入 A0.4 并立为前置、A0.8 体积/回读 spike、A0.9 门禁时序、A2.2 改异步回读、A2.1 补全视角参数、A4.2 采样与验收定性、DPR 口径统一、B/C/D 挂季度与依赖、基线证据改用符号名 |
| 2026-12-16 | v1.2 | 评审修订：第 2 节平台相关 API 由「唯一 `ViewportCommand::Close`」改为三处枚举（补 `now_days` / `available_parallelism`）；A2.5 补 `Hardware` 在 web 上换源 `navigator.hardwareConcurrency` 及对应验收；画质基线行改为只列符号名与窗口连击语义（毫秒以代码为准）；第 8 节补 DPR 串联公式与 `≥ 1.0` 地板；A4.2 验收限定为相对采样点的插值误差；A0.8 明确 4 MB 含字体与数据；测试数 151 → 154；基线版本号 v0.3.1 → v0.4.0（v0.3.1 已打 tag，画质档位属于新增用户可见功能） |
| 2026-12-16 | v1.3 | 二次复核：第 8 节 `≥ 1.0` 地板由禁令改为 `render_scale_eff` 钳制（与 `LOW = 0.65` / `MEDIUM = 0.85` 的 @1x 场景冲突），并把"独立"限定为参数归属独立；A1.2 明确 `dpr_cap` 默认不设上限、cap 序列仅在超纹理上限时生效；A2.5 改为"构造 `Hardware` 时换源"并补 RFP 钳制 / 0 兜底验收；同步第 4 节通过条件与第 6 节风险行的 A4.2 口径；第 2 节连击改「窗口满后连续 8 / 90 帧」并补 `main.rs` 的入口隔离说明；A0.8 注明 wasm 估算已含默认字体与数据；基线版本标注为未打 tag 的工作区版本号 |
| 2026-12-21 | v1.4 | 新增 B5（悬停名片）并标为已交付：用户直送需求，原 B 线没有这一项；同时把「卡片文案进入字体子集取材」写成 B5 对 A0.5 的依赖 |
| 2026-12-21 | v1.5 | **项目收尾**：已交付工作包（A0.* / A1.* / B2 / B5 / D1，含上线 A1.4）全部结案，v0.5.2 为最终版；roadmap 中尚未实施的 A2.* / A3.* / A4.* / B4 / C.* / D2~D4（深链、截图导出、分享卡、触控、时间轴、屏读、D3 测试增长等）**决定不再做**，本路线图自此冻结、不再排期。进度快照 `docs/progress.md` 完成历史使命，删除；其坑位与运维信息中仍被引用者（trunk shim、回滚演练）已并入 `docs/web-deploy.md` |
| 2026-12-24 | v1.6 | 冻结后新增用户直送功能「银河四季（`F2`）」并随 **v1.0.0** 发布：黄道/银道面姿态、太阳银纬一年、四季银河夜空与太阳系穿越银盘示意。属 B 线（交互与内容）追加项，不改动冻结范围内的未实施条目；测试 174 → 196 |
