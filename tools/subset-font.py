#!/usr/bin/env python3
# -*- coding: utf-8 -*-
"""生成 CJK 字体子集（roadmap A0.5）。

取材三路并集：
  1. 源码中文串：src/*.rs 全部非 ASCII 字符（含 format! 拼接模板与注释里的 UI 文案）
  2. data/world.json 与 data/cards.json 全部非 ASCII 字符（天体中文名、悬停卡片正文等字段）
  3. 运行时动态字表：ASCII 可打印 + CJK 标点 + 全角形式 + 常用符号 + 希腊字母

源字体（只需本地缓存，不入库）：
  tools/.cache/NotoSansSC-Regular.otf
  下载自 https://raw.githubusercontent.com/notofonts/noto-cjk/main/
        Sans/SubsetOTF/SC/NotoSansSC-Regular.otf
  （仓库已从 googlefonts/noto-cjk 迁移到 notofonts/noto-cjk）

输出：assets/NotoSansSC-subset.otf（验收：体积 ≤ 1 MB）

用法：python tools/subset-font.py
依赖：pip install fonttools
"""

import json
import sys
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
SRC_DIR = ROOT / "src"
WORLD_JSON = ROOT / "data" / "world.json"
CARDS_JSON = ROOT / "data" / "cards.json"
SRC_FONT = ROOT / "tools" / ".cache" / "NotoSansSC-Regular.otf"
OUT_FONT = ROOT / "assets" / "NotoSansSC-subset.otf"

MAX_BYTES = 1024 * 1024  # A0.5 验收：≤ 1 MB


def dynamic_charset() -> set:
    """运行时动态字表：不依赖源码扫描也不会缺的兜底字符集。"""
    chars = set()
    # ASCII 可打印（子集作兜底，防默认字体缺席时拉丁也缺）
    chars.update(chr(c) for c in range(0x20, 0x7F))
    # CJK 标点与符号（、。「」！？：；…—）
    chars.update(chr(c) for c in range(0x3000, 0x3040))
    # 全角形式（，！？：；（）０-９Ａ-Ｚ）
    chars.update(chr(c) for c in range(0xFF00, 0xFF66))
    # Latin-1 补充（é 等外来拼写）+ 希腊字母（α β 等可能出现在读数里）
    chars.update(chr(c) for c in range(0x00A0, 0x0100))
    chars.update(chr(c) for c in range(0x0391, 0x03AA))
    chars.update(chr(c) for c in range(0x03B1, 0x03CA))
    # 常用符号：°±×÷≤≥≈∞·–‘’“”…→←↑↓★☆✓✗⚠※
    chars.update("°±×÷≤≥≈∞·–—‘’“”…→←↑↓★☆✓✗⚠※〜")
    return chars


def scan_file(path: Path) -> set:
    return {c for c in path.read_text(encoding="utf-8") if ord(c) > 0x7F}


def main() -> int:
    if not SRC_FONT.exists():
        print(f"缺源字体 {SRC_FONT}，请先下载 NotoSansSC-Regular.otf 到该路径", file=sys.stderr)
        return 1

    chars = dynamic_charset()
    for rs in sorted(SRC_DIR.glob("*.rs")):
        chars |= scan_file(rs)
    chars |= scan_file(WORLD_JSON)
    chars |= scan_file(CARDS_JSON)

    # 剔除控制字符与非字符码位，防字体工具报错
    chars = {c for c in chars if ord(c) >= 0x20 and not 0xD800 <= ord(c) <= 0xDFFF}

    from fontTools import subset

    options = subset.Options()
    options.layout_features = ["*"]
    options.name_IDs = ["*"]
    options.notdef_outline = True
    options.recalc_bounds = True
    options.drop_tables += ["DSIG"]

    font = subset.load_font(str(SRC_FONT), options)
    subsetter = subset.Subsetter(options=options)
    subsetter.populate(text="".join(sorted(chars)))
    subsetter.subset(font)

    OUT_FONT.parent.mkdir(parents=True, exist_ok=True)
    subset.save_font(font, str(OUT_FONT), options)

    size = OUT_FONT.stat().st_size
    print(f"字符集 {len(chars)} 个 → {OUT_FONT.relative_to(ROOT)} {size / 1024:.0f} KB")
    if size > MAX_BYTES:
        print(f"超出 {MAX_BYTES / 1024:.0f} KB 预算（roadmap A0.5 验收）", file=sys.stderr)
        return 1
    return 0


if __name__ == "__main__":
    sys.exit(main())
