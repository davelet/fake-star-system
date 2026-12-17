# 进度快照

> 更新：2026-12-16 · 未来规划见 [roadmap.md](roadmap.md)
> 本文件记录「走到哪了、下一步做什么」：每完成一个工作包更新一次状态表，不重复 roadmap 的细节。

## 当前版本

- **v0.4.0**（2026-12-16 发布）：画质三档自适应（硬件探测 + 帧时治理）。GitHub Release 挂三平台二进制，发布时 154 项测试。
- 活跃分支：`feat/a0-browser-foundation` —— 浏览器化 A0 地基改造（roadmap 准备期，161 项测试）。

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

## 跨期坑位记录

- **windows-gnu + cdylib**：mingw ld 导出序号上限 65535，全量导出报 "export ordinal too large"。`.cargo/config.toml` 对 x86_64-pc-windows-gnu 加 `--exclude-all-symbols`；host 侧 cdylib 无消费者，wasm 走 wasm-ld 不受影响。
- **CI 的 rustup**：`rust-toolchain.toml` 钉 `stable-x86_64-pc-windows-gnu`，新版 rustup 对裸 `rustup target add` 报 "target tuple in channel name"，须显式 `--toolchain stable`（门禁首跑拦下）。
- **推送**：本机直连 GitHub 不通，push 走本机代理 127.0.0.1:7890；CI 状态可用 `git credential fill` 的 token 查认证 API（匿名限流 60 次/时）。
- **trunk 的 wasm-opt 下载**：`trunk build --release` 强制跑 wasm-opt，但只从 GitHub release 下载 binaryen（本机直连/代理均超时）。绕法：npmmirror 装 npm `binaryen`（Node 版 wasm-opt 132）到 `tools/.cache/npm-bin/`，用 `tools/wasm-opt-shim.rs`（已入库）编译 shim 转发参数到 Node 脚本，放进 trunk 工具缓存 `%LOCALAPPDATA%/trunkrs/trunk/cache/wasm-opt-<版本>/bin/wasm-opt.exe` 命中。**trunk 升级后需重放**：trunk 按内部版本号找缓存目录（0.22.2 是 `version_131`），版本变了目录名就变，shim 会静默失效、trunk 重新尝试下载——届时用 `strings trunk.exe | grep -oE "version_[0-9]+"` 查新版本号，重编 shim 放进新目录（脚本头有完整安装步骤）。`tools/.cache/` 为本地缓存（源字体 / npm 包 / 编译产物），已 gitignore。`index.html` 的 `data-wasm-opt` 属性：`"0"` = 跳过优化（测未优化上限用），`"z"` = -Oz（生产档）。

- **headless 复现 no-webgpu 不可靠**：新版 Edge 用 `--disable-features=WebGPU` / `--disable-blink-features=WebGPU` 都消灭不了 `navigator.gpu`（API、adapter、device 全通，wasm 照进；headless 黑屏只是无渲染输出）。真机复现 no-webgpu 用 `?fauxno=1` 自检入口；adapter-failed 则 `--disable-gpu` 真机稳定复现（`navigator.gpu` 在、`requestAdapter()` 返回 null）。

## 下一步（按 roadmap 顺序）

1. A1.3 首屏分阶段 loading（wasm / 数据解压 / 首帧，失败可重试；弱网 Fast 3G 验收）
2. A1.4 静态托管上线（Cloudflare Pages / GitHub Pages + 自定义域 + 缓存头 + 一键回滚；需账号配合）
