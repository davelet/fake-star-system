# Web 部署与回滚手册（A1.4 / D2）

> 目标：一条 URL 打开即用；版本可追溯到 tag；回滚 ≤ 1 分钟。
> 前置：web 门禁（`.github/workflows/ci.yml` 的 `web-build` + `web-smoke`）已绿。

## 产物

`trunk build --release` 产出 `dist/`：

| 文件 | 用途 | 缓存策略 |
|---|---|---|
| `index.html` | 页面骨架 + WebGPU 检测 + 分阶段 loading + Trunk loader | 不缓存（`must-revalidate`） |
| `fake-star-system-<hash>_bg.wasm` | wasm 主体（含 CJK 字体与 31 KB 数据） | 长缓存 `immutable`（文件名带 hash） |
| `fake-star-system-<hash>.js` | wasm-bindgen glue | 长缓存 `immutable`（文件名带 hash） |
| `version.json` | `{version, commit, built_at, wasm, js}` | 不缓存 |
| `_headers` | Cloudflare Pages 缓存头规则 | — |

`version.json` 与 `_headers` 由 `tools/prepare-deploy.mjs` 在 CI 里生成（本地预览不会自动生成，用 `trunk serve` 不需要）。

首包 gzip 合计 ≤ 4 MB（CI 的 `web-build` 每次抽查，A0.8 go/no-go 基线 3.04 MiB）。

## 路径：不依赖部署在哪一层子路径

`Trunk.toml` 的 loader 里，wasm 与 glue 的 URL 由 `new URL('{wasm}', document.baseURI)` / `new URL('{js}', document.baseURI)` 相对页面解析，**不拼 trunk 的 `{base}`**。所以同一份 `dist/` 在下面三种位置都能跑：

- 域根：`https://example.com/`
- GitHub Pages 项目页：`https://<owner>.github.io/<repo>/`
- Cloudflare Pages / 任意子目录：`https://example.com/sub/`

> 早期版本拼的是 `{base}{wasm}`（`{base}` = `/`），项目页会请求 `/fake-star-system-…_bg.wasm`，落空 404、进度卡在「正在下载运行时…」。改配置时不要退回绝对路径。

## 本地预检（推 tag 前先跑一遍子路径）

```powershell
trunk build --release
node tools/prepare-deploy.mjs v0.4.0-local HEAD    # 生成 dist\version.json 与 dist\_headers
$repo = "fake-star-system"
New-Item -ItemType Directory -Force "preview\$repo" | Out-Null
Copy-Item "dist\*" "preview\$repo\" -Recurse -Force
Push-Location preview; python -m http.server 8123
# 打开 http://127.0.0.1:8123/fake-star-system/ ，确认进度走完、首帧出现、Esc 有反应
```

最小验证（wasm 应回 200，404 就说明子路径解析坏了）：

```powershell
$w = "fake-star-system-<hash>_bg.wasm"      # 取 dist 里的实际文件名
curl.exe -o NUL -w "%{http_code}`n" "http://127.0.0.1:8123/fake-star-system/"
curl.exe -o NUL -w "%{http_code}`n" "http://127.0.0.1:8123/fake-star-system/$w"
node tools/smoke.mjs "http://127.0.0.1:8123/fake-star-system/"   # 首帧 + 自动聚焦 + 输入链路
```

CI 的 `web-smoke` 也按同样形状跑（`dist` 拷到 `$RUNNER_TEMP/site/fake-star-system/`，服务器起在 `site`），所以「退回绝对根路径」这类回归在门禁里就会红。

## 方案 A：GitHub Pages（默认，零额外账号）

仓库已配 `deploy-pages` job，推 `v*` tag 且门禁全绿后自动部署；也可用 **Actions → CI → Run workflow**（`workflow_dispatch`）从分支直接发预览，不必为预览造 tag（tag 只留给正式发布）。

首次需要仓库管理员做一次性设置：

1. 仓库 **Settings → Pages → Build and deployment**
2. **Source** 选 **GitHub Actions**（不是 "Deploy from a branch"）
3. 保存后推一个 tag 触发；`deploy-pages` job 日志会给出页面 URL（形如 `https://<owner>.github.io/<repo>/`）

自定义域（可选）：Settings → Pages → Custom domain 填域名，DNS 加 CNAME/A 记录，勾 "Enforce HTTPS"。

**限制**：GitHub Pages 不读 `_headers`，缓存由平台默认策略控制（通常对静态资源有短时缓存）。hash 文件名保证了内容更新不会命中旧缓存，但 `immutable` 的长缓存收益拿不到。要严格缓存头走方案 B。

## 方案 B：Cloudflare Pages（hash 长缓存 + 一键回滚）

Cloudflare Pages 原生支持 `_headers`，是 A1.4 的完整形态。二选一，不要两套同时部署到同一域。

首次设置（需 Cloudflare 账号）：

1. Pages → Create a project → Connect to Git → 选本仓库
2. Build settings：
   - Framework preset: **None**
   - Build command: `trunk build --release && node tools/prepare-deploy.mjs "$CF_PAGES_COMMIT_SHA" "$CF_PAGES_COMMIT_SHA"`
   - Build output directory: `dist`
   - Root directory: `/`
   - 环境变量 `TRUNK_VERSION=0.22.2`（若 trunk 版本变动需同步 shim，见 progress.md 坑位）
3. 自定义域与 HTTPS 在 project → Custom domains 配置

这样 `dist/_headers` 生效：wasm/js 走 `max-age=31536000, immutable`，`index.html` / `version.json` 每次回源。

> 注：Cloudflare 构建环境拉 wasm-opt 走本机同款代理问题不适用（Cloudflare 直连 GitHub release 正常），shim 是否需要在 Cloudflare 侧复用取决于其 trunk 版本；若构建卡在 wasm-opt 下载，按 progress.md 的 shim 装法在 build command 里前置安装。

## 回滚（≤ 1 分钟）

**GitHub Pages**：Pages 保留每次部署历史。进入 `https://github.com/<owner>/<repo>/deployments`，找到上一个健康的 deployment，点 **Redeploy**。或重跑对应 tag 的 `deploy-pages` workflow run（Actions → 选旧 run → Re-run jobs），几十秒内生效。

**Cloudflare Pages**：project → Deployments → 目标部署右侧 **… → Rollback to this deployment**。

两种方案都不要手动改 `dist/`——产物由 tag 唯一决定，手改会破坏可追溯性。

## 版本核对

部署后访问 `https://<域>/version.json`，应返回：

```json
{
  "version": "0.4.0",
  "commit": "<git sha>",
  "built_at": "...",
  "wasm": { "file": "fake-star-system-<hash>_bg.wasm", "bytes": ... },
  "js": { "file": "fake-star-system-<hash>.js", "bytes": ... }
}
```

`version` 应与桌面 release 的 tag 一致（D2 发布同版）。不一致说明部署了错误的 workflow run。

## 故障排查

- **页面停在 loading / 进度不动**：先看 Network 面板 `*.wasm` 的 URL。若请求的是域根绝对路径（`/fake-star-system-…_bg.wasm`）而非页面相对路径，说明 `Trunk.toml` 的 loader 被改回了拼 `{base}`——见上文「路径」一节。若 URL 正确但 pending，是网络/回源问题。
- **卡在 75% / 90% 然后转失败**：30 s 启动看门狗生效（从 `data` 阶段起算），通常是 GPU 初始化卡住、适配器失效或驱动被重置，刷新重试即可；反复出现按设备排查。
- **显示「未检测到 WebGPU」/「适配器失败」**：不是部署问题，是浏览器/设备不具备 WebGPU；见页面的排查清单（A1.1）。
- **中文方块**：字体子集缺字。`python tools/subset-font.py` 重生成（扫源码 + world.json + 动态字表），提交前 `cargo test` 的字体门禁会拦住缺字。
- **首包超 4 MB**：CI `web-build` 会红并打印各文件 gzip 大小；按 roadmap A3.3 收敛（wasm-opt -Oz、字体分包），不要动画质抽稀旋钮。
