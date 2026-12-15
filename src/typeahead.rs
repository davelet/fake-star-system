//! 免输入框的打字搜索（type-to-search）。
//!
//! 按任意字母立即在「英文名 / 拼音」里筛选，回车或空格跳到第一个结果，方向键换选。
//! 没有输入框：字符来自全局 [`egui::Event::Text`]，导航键在 [`crate::app`] 里用
//! `consume_key` 从事件流里吃掉——所以搜索期间方向键不会同时把镜头推走。
//!
//! 匹配面一共四个：中文名（需要中文输入法）、英文名、拼音音节、拼音首字母。
//! 每条命中都带「靠哪个字段命中的 + 命中了哪几个字」，HUD 据此标出原因并高亮字母。

use eframe::egui::text::{LayoutJob, TextFormat};
use eframe::egui::{self, Align2, Color32, FontId, Rect, RichText, Stroke, Vec2};

use crate::app::{FG, PRESETS, SUB, WARM, panel_frame};
use crate::camera::Camera;
use crate::linalg::Vec3;
use crate::world::{AU_KM, Cat, LY_AU, World, fmt_dist, shells, zones};

/// 条目类别：既是排序权重（越靠前越"主角"），也是 HUD 上的小标签。
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Debug)]
pub enum Kind {
    Sun,
    Planet,
    Dwarf,
    Asteroid,
    Moon,
    /// 系外行星（绕其他恒星运行）
    ExoPlanet,
    Probe,
    Star,
    Galaxy,
    Zone,
    Preset,
}

impl Kind {
    pub fn label(self) -> &'static str {
        match self {
            Self::Sun | Self::Star => "恒星",
            Self::Planet => "行星",
            Self::Dwarf => "矮行星",
            Self::Asteroid => "小行星",
            Self::Moon => "卫星",
            Self::ExoPlanet => "系外行星",
            Self::Probe => "探测器",
            Self::Galaxy => "星系",
            Self::Zone => "区域",
            Self::Preset => "视角",
        }
    }
}

/// 命中之后怎么跳。
#[derive(Clone, Copy)]
pub enum Jump {
    /// 有确定位置的天体：飞到跟前（`r_au` 是真实半径，0 表示探测器这类点目标）
    Body { pos: Vec3, r_au: f64 },
    /// 星系：飞到盘外不远处，`r_au` 是盘半径（取景比例与天体不同，见 `FOCUS_GALAXY_FRAC`）
    Galaxy { pos: Vec3, r_au: f64 },
    /// 区域/视角：注视太阳，按视野半径拉远
    View { r_au: f64 },
}

impl Jump {
    /// 跳转目标的世界坐标（视角类回到太阳）
    pub fn pos(&self) -> Vec3 {
        match *self {
            Self::Body { pos, .. } | Self::Galaxy { pos, .. } => pos,
            Self::View { .. } => Vec3::ZERO,
        }
    }
}

/// 靠哪个字段命中——HUD 上「为什么它在结果里」就是它。
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Field {
    /// 中文名（需要中文输入法，直接在输入法里打「火星」）
    Name,
    /// 英文名，如 `mars`
    En,
    /// 拼音全拼或某个音节，如 `huoxing` / `xing`
    Py,
    /// 拼音首字母，如 `hx` → 火星
    Initials,
}

impl Field {
    pub fn label(self) -> &'static str {
        match self {
            Self::Name => "中文名",
            Self::En => "英文",
            Self::Py => "拼音",
            Self::Initials => "拼音首字母",
        }
    }
}

/// 一条命中：哪一条、靠哪个字段、命中字符落在 `display` 的哪几个位置。
pub struct Hit {
    /// 在 [`Catalog`] 里的下标
    pub idx: usize,
    pub field: Field,
    /// 高亮展示用的串（拼音全拼 / 英文名 / 中文名）
    pub display: String,
    /// 命中字符在 `display` 里的下标（升序）
    pub spans: Vec<usize>,
    tier: u8,
}

pub struct Entry {
    pub name: &'static str,
    pub kind: Kind,
    /// HUD 副标题：距离 / 半径
    pub sub: String,
    pub rgb: [u8; 3],
    pub(crate) jump: Jump,
    /// 英文名，空格分词（小写）
    en: String,
    /// 拼音音节，空格分词（小写），如 `huo xing`
    py: String,
    /// 英文名去空格：整串前缀/子串匹配用
    en_compact: String,
    /// 拼音去空格：整串前缀/子串匹配用
    py_compact: String,
    /// `en_compact` 每个字符在 `en` 里的字符下标（用来把命中位置映射回带空格的原文）
    en_at: Vec<usize>,
    /// `py_compact` 每个字符在 `py` 里的字符下标
    py_at: Vec<usize>,
    /// 每个音节在 `py_compact` 里的字符下标
    onsets: Vec<usize>,
    /// 拼音首字母（每个音节一个字母）
    initials: String,
    /// 同权重时的次级排序键（日心距，越小越靠前）
    sort_dist: f64,
}

impl Entry {
    /// `keys` 是（英文名, 拼音音节）这一对检索串，其余字段直接进 HUD。
    fn new(
        name: &'static str,
        kind: Kind,
        sub: String,
        rgb: [u8; 3],
        jump: Jump,
        keys: (&str, &str),
        sort_dist: f64,
    ) -> Self {
        let (en, py) = keys;
        let en = en.trim().to_ascii_lowercase();
        let py = py.trim().to_ascii_lowercase();
        let en_compact: String = en.split_whitespace().collect();

        let mut py_compact = String::new();
        let mut onsets = Vec::new();
        let mut initials = String::new();
        for syllable in py.split_whitespace() {
            onsets.push(py_compact.chars().count());
            py_compact.push_str(syllable);
            if let Some(c) = syllable.chars().next() {
                initials.push(c);
            }
        }

        Self {
            name,
            kind,
            sub,
            rgb,
            jump,
            en_at: gap_map(&en),
            py_at: gap_map(&py),
            en,
            py,
            en_compact,
            py_compact,
            onsets,
            initials,
            sort_dist,
        }
    }
}

/// 全部可搜索条目，进程内构建一次。
pub struct Catalog {
    entries: Vec<Entry>,
}

impl Catalog {
    pub fn build(world: &World) -> Self {
        let mut entries: Vec<Entry> = Vec::new();

        for b in &world.bodies {
            entries.push(Entry::new(
                b.name,
                match b.cat {
                    Cat::Star => Kind::Sun,
                    Cat::Planet => Kind::Planet,
                    Cat::Dwarf => Kind::Dwarf,
                    Cat::Asteroid => Kind::Asteroid,
                },
                if b.dist > 0.0 {
                    format!("距日 {}", fmt_dist(b.dist))
                } else {
                    "太阳系中心".to_string()
                },
                b.rgb,
                Jump::Body {
                    pos: b.pos(),
                    r_au: b.rkm / AU_KM,
                },
                (b.en, b.py),
                b.dist,
            ));
        }

        for m in &world.moons {
            let parent = world
                .bodies
                .iter()
                .find(|b| b.id == m.parent)
                .map_or("母星", |b| b.name);
            entries.push(Entry::new(
                m.name,
                Kind::Moon,
                format!("距{parent} {}", fmt_dist(m.a)),
                m.rgb,
                Jump::Body {
                    pos: m.pos(),
                    r_au: m.rkm / AU_KM,
                },
                (m.en, m.py),
                m.a,
            ));
        }

        for x in &world.exoplanets {
            let sub = if x.hz {
                format!("距{} {} · 宜居带", x.parent, fmt_dist(x.a))
            } else {
                format!("距{} {}", x.parent, fmt_dist(x.a))
            };
            entries.push(Entry::new(
                x.name,
                Kind::ExoPlanet,
                sub,
                x.rgb,
                Jump::Body {
                    pos: x.pos(),
                    r_au: x.rkm / AU_KM,
                },
                (x.en, x.py),
                x.a,
            ));
        }

        for p in &world.probes {
            entries.push(Entry::new(
                p.name,
                Kind::Probe,
                format!("距日 {}", fmt_dist(p.dist)),
                p.rgb,
                // 探测器没有真实半径：跳转按点目标处理
                Jump::Body {
                    pos: p.pos(),
                    r_au: 0.0,
                },
                (p.en, p.py),
                p.dist,
            ));
        }

        for s in &world.stars {
            entries.push(Entry::new(
                s.name,
                Kind::Star,
                fmt_dist(s.dist_au()),
                s.rgb,
                Jump::Body {
                    pos: s.pos(),
                    // 有行星的按整个行星系取景，无行星的按 1 R☉
                    r_au: world.system_radius_au(s.name),
                },
                (s.en, s.py),
                s.d_ly * LY_AU,
            ));
        }

        // 银河系排第一个：她是「本星系群」清单里我们自己的那一张盘
        let mw = &world.milky_way;
        entries.push(Entry::new(
            mw.name,
            Kind::Galaxy,
            format!(
                "盘半径 {} 光年",
                crate::world::group_thousands(mw.radius_ly().round() as u64)
            ),
            mw.rgb,
            Jump::Galaxy {
                pos: mw.pos(),
                r_au: mw.radius_au(),
            },
            (mw.en, mw.py),
            mw.dist_au(),
        ));

        for g in &world.galaxies {
            entries.push(Entry::new(
                g.name,
                Kind::Galaxy,
                format!("{} · {}", fmt_dist(g.dist_au()), g.kind),
                g.rgb,
                // 星系有确定位置：飞到盘外不远处，按盘半径取景
                Jump::Galaxy {
                    pos: g.pos(),
                    r_au: g.radius_au(),
                },
                (g.en, g.py),
                g.dist_au(),
            ));
        }

        for z in zones() {
            entries.push(Entry::new(
                z.name,
                Kind::Zone,
                format!("{} – {}", fmt_dist(z.r0), fmt_dist(z.r1)),
                z.rgb,
                Jump::View { r_au: z.r1 },
                (z.en, z.py),
                z.r0,
            ));
        }

        for s in shells() {
            entries.push(Entry::new(
                s.name,
                Kind::Zone,
                format!("半径 {}", fmt_dist(s.r)),
                s.rgb,
                Jump::View { r_au: s.r },
                (s.en, s.py),
                s.r,
            ));
        }

        // 预设视角：名字与区域带重复的（柯伊伯带 / 奥尔特云）跳过，免得 HUD 里出现两行同名
        let zone_names: Vec<&str> = zones().iter().map(|z| z.name).collect();
        for &(key, name, r_au) in PRESETS {
            if zone_names.contains(&name) {
                continue;
            }
            let (en, py) = preset_alias(key);
            entries.push(Entry::new(
                name,
                Kind::Preset,
                format!("视野 ±{}", fmt_dist(r_au)),
                [150, 190, 255],
                Jump::View { r_au },
                (en, py),
                r_au,
            ));
        }

        Self { entries }
    }

    pub fn entry(&self, i: usize) -> &Entry {
        &self.entries[i]
    }

    /// 命中列表：先按匹配档位、再按检索串长短、再按类别、最后按日心距排序。
    ///
    /// 档位 0 整串前缀 / 1 拼音整串前缀 / 2 词首·音节首·拼音首字母 /
    /// 3 子串 / 4 子序列。单个字母只用 0–2 档，否则「a」这种万能字母
    /// 会因为拼音里到处是 a 而命中全表。
    ///
    /// 档位内先比检索串长短：打字是在拼一个名字，短串说明打到的就是完整词。
    /// 「yinhe」同时前缀命中「银河系」(yinhexi) 和「银河系中心」(yinhexizhongxin)，
    /// 用户要的是前者，不能靠类别或距离把它挤下去。子串/子序列档不比长短。
    pub fn search(&self, q: &str) -> Vec<Hit> {
        let mut hits: Vec<(u8, usize, Kind, f64, Hit)> = Vec::new();
        for (i, e) in self.entries.iter().enumerate() {
            if let Some(mut hit) = match_entry(e, q) {
                hit.idx = i;
                let key_len = if hit.tier <= 2 {
                    if e.py_compact.is_empty() {
                        e.en_compact.chars().count()
                    } else {
                        e.py_compact.chars().count()
                    }
                } else {
                    0
                };
                hits.push((hit.tier, key_len, e.kind, e.sort_dist, hit));
            }
        }
        hits.sort_by(|a, b| {
            a.0.cmp(&b.0)
                .then(a.1.cmp(&b.1))
                .then(a.2.cmp(&b.2))
                .then(a.3.total_cmp(&b.3))
        });
        hits.into_iter().map(|(_, _, _, _, h)| h).collect()
    }
}

/// 预设视角的检索名（不是天体数据，所以放在代码里而不是 world.json）。
fn preset_alias(key: &str) -> (&'static str, &'static str) {
    match key {
        "sun" => ("surface", "tai yang biao mian"),
        "inner" => ("inner inner system", "nei tai yang xi"),
        "planets" => ("eight planets", "ba da xing xing"),
        "belt" => ("asteroid belt main belt", "xiao xing xing dai"),
        "helio" => ("heliosheath voyager", "ri qiu ceng"),
        "stars" => ("nearby stars", "lin ju xing xing"),
        "far" => ("galactic landmarks", "yin he xi di biao"),
        "localgroup" => ("local group", "ben xi xi qun"),
        _ => ("", ""),
    }
}

/// 一条条目的匹配：返回档位、字段、高亮串与命中位置。
///
/// 高亮串用的是带空格的原文（`huo xing` / `sun sol`），命中位置已经映射回原文下标；
/// 只有「音节 / 单词整段命中」时才单独显示那一段，避免 HUD 被长串撑满。
fn match_entry(e: &Entry, q: &str) -> Option<Hit> {
    if q.is_empty() || (e.en.is_empty() && e.py.is_empty() && e.name.is_empty()) {
        return None;
    }
    let qlen = q.chars().count();
    let strict = qlen <= 1;
    // compact 下标 -> 带空格原文下标
    let at = |map: &[usize], idx: &[usize]| -> Vec<usize> {
        idx.iter().filter_map(|i| map.get(*i).copied()).collect()
    };

    // 中文名：只有查询里带汉字才走这条路（需要中文输入法）
    if q.chars().any(is_han) {
        if e.name.starts_with(q) {
            return Some(hit(Field::Name, e.name.to_string(), (0..qlen).collect(), 0));
        }
        if let Some(spans) = span_at(e.name, q) {
            return Some(hit(Field::Name, e.name.to_string(), spans, 3));
        }
        return None;
    }

    let head: Vec<usize> = (0..qlen).collect();

    // 整串完全相等优先于前缀：「银河系」(yinhe) 不该被更长的「银河系中心」(yinhezhongxin) 压住
    if e.en_compact == q {
        return Some(hit(Field::En, e.en.clone(), at(&e.en_at, &head), 0));
    }
    if e.py_compact == q {
        return Some(hit(Field::Py, e.py.clone(), at(&e.py_at, &head), 0));
    }
    if e.en_compact.starts_with(q) {
        return Some(hit(Field::En, e.en.clone(), at(&e.en_at, &head), 0));
    }
    if e.py_compact.starts_with(q) {
        return Some(hit(Field::Py, e.py.clone(), at(&e.py_at, &head), 1));
    }

    // 词首 / 音节首 / 拼音首字母
    // 单字母查询不认单字母词：「格利泽 15 A」里的 `a` 是伴星编号，不该被单键 `a` 捞出来
    let word_ok = |w: &str| !strict || w.chars().count() >= 2;
    if let Some(w) =
        e.en.split_whitespace()
            .find(|w| word_ok(w) && w.starts_with(q))
    {
        return Some(hit(Field::En, w.to_string(), head, 2));
    }
    if let Some(s) =
        e.py.split_whitespace()
            .find(|s| word_ok(s) && s.starts_with(q))
    {
        return Some(hit(Field::Py, s.to_string(), head, 2));
    }
    if e.initials.starts_with(q) {
        // 高亮每个命中音节的第一个字母：huo xing 里的 h 与 x
        let onsets: Vec<usize> = e.onsets.iter().take(qlen).copied().collect();
        return Some(hit(Field::Initials, e.py.clone(), at(&e.py_at, &onsets), 2));
    }

    if strict {
        return None;
    }

    if let Some(spans) = span_at(&e.py_compact, q) {
        return Some(hit(Field::Py, e.py.clone(), at(&e.py_at, &spans), 3));
    }
    if let Some(spans) = span_at(&e.en_compact, q) {
        return Some(hit(Field::En, e.en.clone(), at(&e.en_at, &spans), 3));
    }
    if let Some(spans) = subseq_indices(&e.py_compact, q) {
        return Some(hit(Field::Py, e.py.clone(), at(&e.py_at, &spans), 4));
    }
    if let Some(spans) = subseq_indices(&e.en_compact, q) {
        return Some(hit(Field::En, e.en.clone(), at(&e.en_at, &spans), 4));
    }
    if let Some(idx) = subseq_indices(&e.initials, q) {
        // 首字母命中：把位置映射回拼音里的音节起点
        let onsets: Vec<usize> = idx
            .iter()
            .filter_map(|i| e.onsets.get(*i).copied())
            .collect();
        return Some(hit(Field::Initials, e.py.clone(), at(&e.py_at, &onsets), 4));
    }
    None
}

/// `spaced` 里第 i 个非空格字符的下标表：用来把去空格串的命中位置映射回原文。
fn gap_map(spaced: &str) -> Vec<usize> {
    spaced
        .chars()
        .enumerate()
        .filter(|(_, c)| !c.is_whitespace())
        .map(|(i, _)| i)
        .collect()
}

fn hit(field: Field, display: String, spans: Vec<usize>, tier: u8) -> Hit {
    Hit {
        idx: 0,
        field,
        display,
        spans,
        tier,
    }
}

/// `q` 在 `hay` 里第一次出现的字符下标区间。
fn span_at(hay: &str, q: &str) -> Option<Vec<usize>> {
    let byte = hay.find(q)?;
    let start = hay[..byte].chars().count();
    let n = q.chars().count();
    Some((start..start + n).collect())
}

/// 子序列匹配，返回每个字符命中位置的字符下标（贪心取最左）。
fn subseq_indices(hay: &str, q: &str) -> Option<Vec<usize>> {
    let h: Vec<char> = hay.chars().collect();
    let mut out = Vec::with_capacity(q.chars().count());
    let mut cursor = 0;
    for want in q.chars() {
        let mut found = None;
        while cursor < h.len() {
            let c = h[cursor];
            cursor += 1;
            if c == want {
                found = Some(cursor - 1);
                break;
            }
        }
        out.push(found?);
    }
    Some(out)
}

/// 汉字（含扩展 A 与兼容区）：这类字符只跟中文名比。
pub(crate) fn is_han(c: char) -> bool {
    matches!(c as u32, 0x3400..=0x4DBF | 0x4E00..=0x9FFF | 0xF900..=0xFAFF)
}

/// 一次打字搜索的会话状态。
pub struct TypeSearch {
    query: String,
    hits: Vec<Hit>,
    sel: usize,
    /// 上一次被拒收的按键时刻（秒），用来闪红
    reject_at: Option<f64>,
}

impl TypeSearch {
    /// 用第一个字符开一局；这个字符一个都命中时不开启（按错了就当没按）。
    pub fn open(cat: &Catalog, first: char) -> Option<Self> {
        let query = first.to_lowercase().to_string();
        let hits = cat.search(&query);
        if hits.is_empty() {
            return None;
        }
        Some(Self {
            query,
            hits,
            sel: 0,
            reject_at: None,
        })
    }

    pub fn query(&self) -> &str {
        &self.query
    }

    pub fn count(&self) -> usize {
        self.hits.len()
    }

    pub fn sel(&self) -> usize {
        self.sel
    }

    /// 当前选中的条目下标。
    pub fn pick(&self) -> usize {
        self.hits[self.sel.min(self.hits.len().saturating_sub(1))].idx
    }

    /// 当前选中的那条命中（HUD 要拿它的字段与高亮区间）。
    pub fn current(&self) -> &Hit {
        &self.hits[self.sel.min(self.hits.len().saturating_sub(1))]
    }

    /// 追加一个字符；会让结果集变空就拒收（查询永远保持有结果，不会进死状态）。
    pub fn push(&mut self, cat: &Catalog, c: char, now: f64) -> bool {
        let mut q = self.query.clone();
        q.push(c.to_lowercase().next().unwrap_or(c));
        let hits = cat.search(&q);
        if hits.is_empty() {
            self.reject_at = Some(now);
            return false;
        }
        self.query = q;
        self.hits = hits;
        self.sel = 0;
        true
    }

    /// 退格；返回 false 表示查询已空、该退出搜索了。
    pub fn back(&mut self, cat: &Catalog) -> bool {
        self.query.pop();
        if self.query.is_empty() {
            return false;
        }
        self.hits = cat.search(&self.query);
        self.sel = self.sel.min(self.hits.len().saturating_sub(1));
        true
    }

    /// 在结果里前后挪一格（首尾循环）。
    pub fn step(&mut self, delta: i32) {
        let n = self.hits.len();
        if n == 0 {
            return;
        }
        let n = n as i32;
        self.sel = (((self.sel as i32 + delta) % n + n) % n) as usize;
    }

    /// 闪红强度 0..=1：拒收后 0.35 秒线性衰减。
    fn flash(&self, now: f64) -> f32 {
        self.reject_at
            .map_or(0.0, |t| (1.0 - (now - t) / 0.35).clamp(0.0, 1.0) as f32)
    }
}

/// 顶部居中的搜索 HUD，返回它的屏幕矩形（由调用方塞进 `panel_rects`，
/// 避免指针落在 HUD 上时画布还在响应悬停/点击）。
pub fn hud(ctx: &egui::Context, cat: &Catalog, s: &TypeSearch, now: f64) -> Rect {
    let hit = s.current();
    let e = cat.entry(hit.idx);
    let flash = s.flash(now);
    let qcolor = mix(WARM, Color32::from_rgb(255, 92, 92), flash);

    egui::Area::new(egui::Id::unique("typeahead_hud"))
        .anchor(Align2::CENTER_TOP, Vec2::new(0.0, 14.0))
        .movable(false)
        .show(ctx, |ui| {
            panel_frame(ui.style()).show(ui, |ui| {
                ui.set_min_width(392.0);
                ui.set_max_width(560.0);
                ui.horizontal(|ui| {
                    ui.label(
                        RichText::new(format!("{}▏", s.query()))
                            .monospace()
                            .size(17.0)
                            .color(qcolor),
                    );
                    ui.add_space(6.0);
                    ui.label(
                        RichText::new(format!("{}/{}", s.sel() + 1, s.count()))
                            .size(11.0)
                            .color(SUB),
                    );
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        ui.label(RichText::new(e.kind.label()).size(11.0).color(SUB));
                    });
                });
                ui.add_space(4.0);
                ui.horizontal(|ui| {
                    let (dot, _) = ui.allocate_exact_size(Vec2::splat(10.0), egui::Sense::hover());
                    ui.painter().circle_filled(
                        dot.center(),
                        4.0,
                        Color32::from_rgb(e.rgb[0], e.rgb[1], e.rgb[2]),
                    );
                    ui.label(RichText::new(e.name).size(14.0).color(FG));
                    ui.label(RichText::new(e.sub.as_str()).size(11.0).color(SUB));
                });
                ui.add_space(2.0);
                // 命中原因 + 高亮：把「为什么它排在这」摆出来，省得用户猜
                ui.horizontal(|ui| {
                    ui.label(RichText::new("匹配").size(10.0).color(SUB));
                    ui.label(RichText::new(hit.field.label()).size(10.0).color(WARM));
                    ui.label(highlight_job(&hit.display, &hit.spans));
                });
                ui.add_space(2.0);
                ui.label(
                    RichText::new("回车/空格 跳转 · ↑↓ 切换 · Esc 取消")
                        .size(10.0)
                        .color(SUB),
                );
            });
        })
        .response
        .rect
}

/// 把命中字符染成暖色并加下划线，其余保持弱色——「高亮匹配字母」就是这段。
fn highlight_job(display: &str, spans: &[usize]) -> LayoutJob {
    let mut job = LayoutJob::default();
    for (i, c) in display.chars().enumerate() {
        let on = spans.binary_search(&i).is_ok();
        let fmt = TextFormat {
            font_id: FontId::monospace(11.0),
            color: if on { WARM } else { SUB },
            underline: if on {
                Stroke::new(1.0, WARM)
            } else {
                Stroke::NONE
            },
            ..Default::default()
        };
        job.append(&c.to_string(), 0.0, fmt);
    }
    job
}

/// 在画布上标出当前选中的目标：屏幕内画呼吸圈，屏幕外画边缘箭头。
pub fn draw_target(painter: &egui::Painter, camera: &Camera, rect: Rect, e: &Entry, now: f64) {
    if matches!(e.jump, Jump::View { .. }) {
        // 区域/视角类目标没有可指的点，HUD 里的名字就够
        return;
    }
    let pos = e.jump.pos();
    let pulse = 0.5 + 0.5 * (now * 4.0).sin() as f32;
    let rgba = |base: f32| {
        let a = (base * (0.55 + 0.45 * pulse)).clamp(0.0, 255.0) as u8;
        Color32::from_rgba_unmultiplied(255, 210, 122, a)
    };
    // 画面内画呼吸圈。不能用 `project`：它放行到画布外一整个屏幕（标签避让要用），
    // 刚出屏的目标会在画布外画一个谁也看不见的圈，边缘箭头反而不出现
    let on_screen = camera.project_raw(pos, &rect).filter(|p| rect.contains(*p));
    if let Some(p) = on_screen {
        let r = 9.0 + 4.0 * pulse;
        painter.circle_stroke(p, r, Stroke::new(1.6, rgba(230.0)));
        painter.circle_stroke(p, r * 0.55, Stroke::new(1.0, rgba(120.0)));
    } else if let Some((dir, _)) = camera.bearing(pos)
        && dir.length_sq() > 1e-6
    {
        edge_arrow(painter, rect, dir.normalized());
    }
}

/// 目标在屏幕外时，贴着画布内边画一个指向它的三角。
/// `dir` 是目标相对视线的屏幕方向（单位向量），目标在相机背后时同样成立。
fn edge_arrow(painter: &egui::Painter, rect: Rect, dir: egui::Vec2) {
    let center = rect.center();
    let d = dir;
    if !d.x.is_finite() || !d.y.is_finite() || d.length() < 1.0 {
        return;
    }
    let half = Vec2::new(
        (rect.width() * 0.5 - 56.0).max(20.0),
        (rect.height() * 0.5 - 56.0).max(20.0),
    );
    // 沿指向方向走到内边矩形上：两个方向的比例取小的一边
    let k = (half.x / d.x.abs().max(1e-3)).min(half.y / d.y.abs().max(1e-3));
    let tip = center + d * k;
    let n = d.normalized();
    let side = Vec2::new(-n.y, n.x);
    painter.add(egui::Shape::convex_polygon(
        vec![
            tip + n * 11.0,
            tip - n * 7.0 + side * 8.0,
            tip - n * 7.0 - side * 8.0,
        ],
        Color32::from_rgba_unmultiplied(255, 210, 122, 200),
        Stroke::NONE,
    ));
}

/// 两个颜色按 t 线性混合（0 = a，1 = b）。
fn mix(a: Color32, b: Color32, t: f32) -> Color32 {
    let t = t.clamp(0.0, 1.0);
    let f = |x: u8, y: u8| (f32::from(x) + (f32::from(y) - f32::from(x)) * t) as u8;
    Color32::from_rgb(f(a.r(), b.r()), f(a.g(), b.g()), f(a.b(), b.b()))
}
