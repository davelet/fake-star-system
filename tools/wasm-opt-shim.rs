// wasm-opt 本地 shim：让 trunk 的 wasm-opt 管线用 npmmirror 装的 Node 版 binaryen。
//
// 背景：trunk build --release 强制跑 wasm-opt，但只从 GitHub release 下载
// binaryen（本机直连/代理均超时）。此 shim 转发全部参数给 node 脚本版 wasm-opt。
//
// 安装（trunk 升级后需重放！trunk 按版本号找缓存目录，版本变了目录名就变）：
//   1. npm install binaryen --registry=https://registry.npmmirror.com
//      装到 tools/.cache/npm-bin/（已在 .gitignore）
//   2. rustc -O tools/wasm-opt-shim.rs -o wasm-opt-shim.exe
//   3. 把 wasm-opt-shim.exe 复制为 trunk 工具缓存里的 wasm-opt.exe：
//      %LOCALAPPDATA%/trunkrs/trunk/cache/wasm-opt-<trunk 期望版本>/bin/wasm-opt.exe
//      （当前 trunk 0.22.2 期望 version_131；缓存版本号用
//       strings trunk.exe | grep -oE "version_[0-9]+" 查）
//
// node 脚本定位顺序：环境变量 WASM_OPT_NODE_SCRIPT > 本文件相对路径 > 手写路径。
use std::path::PathBuf;
use std::process::Command;

fn find_script() -> Option<PathBuf> {
    if let Ok(p) = std::env::var("WASM_OPT_NODE_SCRIPT") {
        let p = PathBuf::from(p);
        if p.exists() {
            return Some(p);
        }
    }
    // 优先相对本仓库（cargo 编译时拿 manifest 目录；裸 rustc 编译则退回 cwd）
    let root = option_env!("CARGO_MANIFEST_DIR").map_or_else(
        || PathBuf::from("."),
        PathBuf::from,
    );
    let local = root.join("tools/.cache/npm-bin/node_modules/binaryen/bin/wasm-opt");
    if local.exists() {
        return Some(local);
    }
    // 兜底：本机绝对路径（trunk 从非项目 cwd 调用时）
    let abs = PathBuf::from(
        r"E:\development-programs\rust\fake-star-system\tools\.cache\npm-bin\node_modules\binaryen\bin\wasm-opt",
    );
    if abs.exists() {
        return Some(abs);
    }
    None
}

fn main() {
    let Some(script) = find_script() else {
        eprintln!(
            "wasm-opt shim: 找不到 node 版 wasm-opt 脚本。\
             请 npm install binaryen 到 tools/.cache/npm-bin/，\
             或设置环境变量 WASM_OPT_NODE_SCRIPT 指向 wasm-opt 脚本"
        );
        std::process::exit(1);
    };
    let args: Vec<String> = std::env::args().skip(1).collect();
    match Command::new("node").arg(&script).args(&args).status() {
        Ok(s) => std::process::exit(s.code().unwrap_or(1)),
        Err(e) => {
            eprintln!("wasm-opt shim: failed to spawn node: {e}");
            std::process::exit(1);
        }
    }
}
