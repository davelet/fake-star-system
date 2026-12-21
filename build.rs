//! 构建脚本：把外部数据 `data/world.json` 与 `data/cards.json` 压缩嵌入二进制。
//!
//! 打包（`cargo build` / `run.bat`）时把 JSON gzip 压进 `OUT_DIR`，
//! 运行时解压解析（见 `src/world.rs` 的 `load_tables` / `load_cards`）。
//! JSON 语法在构建期就校验——坏文件直接编译失败，不留到运行时。

use std::env;
use std::fs;
use std::io::Write;
use std::path::PathBuf;

/// 校验并压缩一个数据文件到 `OUT_DIR/<name>.gz`。
fn embed(name: &str) {
    println!("cargo:rerun-if-changed=data/{name}");
    let src = fs::read_to_string(format!("data/{name}"))
        .unwrap_or_else(|e| panic!("build.rs: 读取 data/{name} 失败: {e}"));
    // 构建期先验一把 JSON 语法，坏文件直接编译失败
    serde_json::from_str::<serde_json::Value>(&src)
        .unwrap_or_else(|e| panic!("build.rs: data/{name} 不是合法 JSON: {e}"));
    let mut enc = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::best());
    enc.write_all(src.as_bytes())
        .expect("build.rs: gzip 压缩失败");
    let gz = enc.finish().expect("build.rs: gzip 收尾失败");
    let out = PathBuf::from(env::var("OUT_DIR").expect("OUT_DIR")).join(format!("{name}.gz"));
    fs::write(&out, gz).unwrap_or_else(|e| panic!("build.rs: 写出 {name}.gz 失败: {e}"));
}

fn main() {
    embed("world.json");
    embed("cards.json");
}
