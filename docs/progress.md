# 进度快照

> 更新：2026-12-16 · 未来规划见 [roadmap.md](roadmap.md)
> 本文件记录「走到哪了、下一步做什么」：每完成一个工作包更新一次状态表，不重复 roadmap 的细节。

## 当前版本

- **v0.4.0**（2026-12-16 发布）：画质三档自适应（硬件探测 + 帧时治理）。GitHub Release 挂三平台二进制，154 项测试。
- 活跃分支：`feat/a0-browser-foundation` —— 浏览器化 A0 地基改造（roadmap 准备期）。

## 工作包状态（对照 roadmap 第 3 节）

| 编号 | 工作 | 状态 | 备注 |
|---|---|---|---|
| A0.1 | 入口拆分 | ✅ | `src/lib.rs` 承载业务 mod 与 `new_app(cc)`；`main.rs` 只留桌面入口，wasm 目标下空壳 |
| A0.2 | 双目标 Cargo | ✅ | `crate-type=["cdylib","rlib"]` + wasm32 依赖块；`cargo check --target wasm32-unknown-unknown` 全目标通过 |
| A0.3 | trunk 骨架 | ✅ | `index.html`（全屏 canvas + 无 WebGPU 兜底页）/ `Trunk.toml` / `src/web.rs` wasm 入口；`trunk build` / `trunk serve` 验收通过 |
| A0.4 | 时间参数化（`days` 注入） | ✅ | `now_unix_s()` 双端时钟；`reposition(days)` 按需求解、`World.days` 缓存键、`with_days/set_days`；业务层零 `now_days()` 残留；双端对拍 + 切换刷新测试（156 项） |
| A0.5 | CJK 字体子集 | ⬜ | 扫源码 + `world.json` + 动态字表 |
| A0.6 | 崩溃路径分叉 | ⬜ | wasm 用 `console_error_panic_hook`，桌面保留 `crash.log` |
| A0.7 | WebGPU 前置检测 | ⬜ | 不可用显示静态说明页 |
| A0.8 | 体积/异步回读 spike | ⬜ | **go/no-go**：首包 ≤ 4 MB gzip、`map_async` 不阻塞主线程 |
| A0.9 | CI 门禁时序前移 | ✅ | 分支 push / PR 跑门禁（含 wasm check），tag 只发 release |

## 跨期坑位记录

- **windows-gnu + cdylib**：mingw ld 导出序号上限 65535，全量导出报 "export ordinal too large"。`.cargo/config.toml` 对 x86_64-pc-windows-gnu 加 `--exclude-all-symbols`；host 侧 cdylib 无消费者，wasm 走 wasm-ld 不受影响。
- **CI 的 rustup**：`rust-toolchain.toml` 钉 `stable-x86_64-pc-windows-gnu`，新版 rustup 对裸 `rustup target add` 报 "target tuple in channel name"，须显式 `--toolchain stable`（门禁首跑拦下）。
- **推送**：本机直连 GitHub 不通，push 走本机代理 127.0.0.1:7890；CI 状态可用 `git credential fill` 的 token 查认证 API（匿名限流 60 次/时）。

## 下一步（按 roadmap 顺序）

1. A0.5 CJK 字体子集（扫源码 + `world.json` + 动态字表，≤ 1 MB）
2. A0.6 崩溃路径分叉 + A0.7 WebGPU 前置检测完善
3. A0.8 体积/异步回读 spike（**go/no-go**：首包 ≤ 4 MB gzip、`map_async` 不阻塞主线程），不达标即调 A3.3 目标或砍 A2.2
