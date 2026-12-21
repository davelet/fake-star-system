//! CJK 字体子集注册（roadmap A0.5）。
//!
//! egui 默认字体只有拉丁/西里尔，浏览器里也没有系统字体兜底，
//! 中文必须自带：`assets/NotoSansSC-subset.otf` 由 `tools/subset-font.py`
//! 从源码中文串 + `data/world.json` / `data/cards.json` 中文字段 + 动态字表
//! 三路取材子集化生成。
//!
//! 注册为 Proportional / Monospace 的**兜底**（`FontPriority::Lowest`）：
//! 拉丁仍走默认字体，缺字才落到子集，桌面/浏览器行为一致。

use eframe::egui::{self, FontData, FontFamily, FontInsert, FontPriority, InsertFontFamily};

/// 子集字体（≤ 1 MB，A0.5 验收）。build 后随二进制/wasm 一起打包。
pub static CJK_SUBSET: &[u8] = include_bytes!("../assets/NotoSansSC-subset.otf");

/// 把 CJK 子集注册进 egui 字体族兜底位。
pub fn install(ctx: &egui::Context) {
    ctx.add_font(FontInsert::new(
        "NotoSansSC-subset",
        FontData::from_static(CJK_SUBSET),
        vec![
            InsertFontFamily {
                family: FontFamily::Proportional,
                priority: FontPriority::Lowest,
            },
            InsertFontFamily {
                family: FontFamily::Monospace,
                priority: FontPriority::Lowest,
            },
        ],
    ));
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::world::World;

    /// A0.5 验收：搜索命中任意天体中文名不缺字——
    /// 世界表里所有天体名（中文名/英文名/拼音）的每个字符都必须在子集 cmap 里。
    #[test]
    fn subset_covers_every_body_name() {
        let face = ttf_parser::Face::parse(CJK_SUBSET, 0).expect("子集字体可解析");
        let world = World::new();
        let names = world
            .bodies
            .iter()
            .map(|b| (b.name, b.en, b.py))
            .chain(world.moons.iter().map(|m| (m.name, m.en, m.py)))
            .chain(world.probes.iter().map(|p| (p.name, p.en, p.py)))
            .chain(world.stars.iter().map(|s| (s.name, s.en, s.py)))
            .chain(world.exoplanets.iter().map(|p| (p.name, p.en, p.py)))
            .chain(world.galaxies.iter().map(|g| (g.name, g.en, g.py)));
        let mut missing = Vec::new();
        for (name, en, py) in names {
            for (kind, s) in [("名", name), ("en", en), ("py", py)] {
                for c in s.chars() {
                    if face.glyph_index(c).is_none() {
                        missing.push(format!("{kind} {s:?} 缺 U+{:04X} {c:?}", c as u32));
                    }
                }
            }
        }
        assert!(missing.is_empty(), "子集字体缺字:\n{}", missing.join("\n"));
    }

    /// A0.5 验收：体积 ≤ 1 MB。
    #[test]
    fn subset_font_within_budget() {
        assert!(
            CJK_SUBSET.len() <= 1024 * 1024,
            "子集字体 {} KB 超出 1 MB 预算",
            CJK_SUBSET.len() / 1024
        );
    }

    /// 防退化：子集必须覆盖运行时动态字表里的格式化符号（fmt_dist / fmt_light 会拼这些）。
    #[test]
    fn subset_covers_dynamic_chars() {
        let face = ttf_parser::Face::parse(CJK_SUBSET, 0).expect("子集字体可解析");
        for s in [
            "0123456789.,-+ ",
            "万千米秒光年天文单位",
            "°±×÷≤≥≈∞·–—‘’“”…→←↑↓",
        ] {
            for c in s.chars() {
                assert!(
                    face.glyph_index(c).is_some(),
                    "动态字表缺 U+{:04X} {c:?}",
                    c as u32
                );
            }
        }
    }

    /// A0.5 验收补洞：源码里全部非 ASCII 字符（UI 文案、format! 模板、注释中文）都必须
    /// 在子集里。扫描口径与 `tools/subset-font.py` 一致（src/*.rs + data/world.json），
    /// 保证「子集与当前源码同步」——源码新增中文后忘重生成子集会在这里挂掉。
    #[test]
    fn subset_covers_source_strings() {
        let face = ttf_parser::Face::parse(CJK_SUBSET, 0).expect("子集字体可解析");
        let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR"));
        let mut missing = Vec::new();
        let mut scan = |path: &std::path::Path| {
            let text = std::fs::read_to_string(path)
                .unwrap_or_else(|e| panic!("读 {} 失败: {e}", path.display()));
            for c in text.chars() {
                if !c.is_ascii() && face.glyph_index(c).is_none() {
                    missing.push(format!(
                        "{:?} 缺 U+{:04X} {c:?}",
                        path.file_name().unwrap_or_default(),
                        c as u32
                    ));
                }
            }
        };
        for entry in std::fs::read_dir(root.join("src")).expect("src 目录可读") {
            let path = entry.expect("目录项").path();
            if path.extension().is_some_and(|ext| ext == "rs") {
                scan(&path);
            }
        }
        scan(&root.join("data").join("world.json"));
        scan(&root.join("data").join("cards.json"));
        assert!(
            missing.is_empty(),
            "子集字体缺源码字符:\n{}",
            missing.join("\n")
        );
    }
}
