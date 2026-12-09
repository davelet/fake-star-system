//! 天体数据、坐标换算与格式化。
//!
//! 行星方位取 J2000 历元平均黄经（示意），轨道按正圆处理；
//! 恒星按赤经/赤纬换算到黄道坐标，再沿投影方向放到真实距离处。
//!
//! 天体数据的唯一来源是外部文件 `data/world.json`（人可编辑），
//! 打包时由 `build.rs` gzip 压缩嵌入二进制，运行时解压解析
//! （见 [`load_tables`]）——改数据只需要改 JSON 后重新打包。

use std::f64::consts::PI;
use std::sync::LazyLock;

use serde::Deserialize;

pub const AU_KM: f64 = 149_597_870.7;
pub const LY_AU: f64 = 63_241.077_084;
/// 光速，AU/秒
pub const C_AU_PER_S: f64 = 1.0 / 499.004_784;

const OBLIQ: f64 = 23.439_291 * PI / 180.0;

/// RGB 配色
type Rgb = [u8; 3];

#[derive(Clone, Copy, PartialEq, Eq, Debug, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Cat {
    Star,
    Planet,
    Dwarf,
}

#[derive(Clone, Copy)]
pub struct Body {
    pub id: &'static str,
    pub name: &'static str,
    pub cat: Cat,
    /// 轨道半长轴（AU），太阳为 0
    pub dist: f64,
    /// 半径（km）
    pub rkm: f64,
    pub lon_deg: f64,
    pub rgb: [u8; 3],
    pub pri: i32,
    pub x: f64,
    pub y: f64,
}

#[derive(Clone, Copy)]
pub struct Moon {
    pub name: &'static str,
    pub parent: &'static str,
    /// 到母星的距离（AU）
    pub a: f64,
    pub rkm: f64,
    pub rgb: [u8; 3],
    pub x: f64,
    pub y: f64,
}

#[derive(Clone, Copy)]
pub struct Probe {
    pub name: &'static str,
    pub dist: f64,
    pub rgb: [u8; 3],
    pub pri: i32,
    pub note: &'static str,
    pub x: f64,
    pub y: f64,
}

#[derive(Clone, Copy)]
pub struct Star {
    pub name: &'static str,
    /// 距离（光年）
    pub d_ly: f64,
    pub rgb: [u8; 3],
    pub pri: i32,
    pub far: bool,
    pub x: f64,
    pub y: f64,
    pub lat_deg: f64,
}

#[derive(Clone, Copy)]
pub struct Zone {
    pub name: &'static str,
    pub r0: f64,
    pub r1: f64,
    pub rgb: [u8; 3],
    pub alpha: u8,
}

#[derive(Clone, Copy)]
pub struct Shell {
    pub name: &'static str,
    pub r: f64,
    pub rgb: [u8; 3],
}

fn ra_dec_to_ecl(ra_h: f64, dec_deg: f64) -> (f64, f64) {
    let ra = ra_h * 15.0 * PI / 180.0;
    let dec = dec_deg * PI / 180.0;
    let sin_b = dec.sin() * OBLIQ.cos() - dec.cos() * OBLIQ.sin() * ra.sin();
    let beta = sin_b.clamp(-1.0, 1.0).asin();
    let y = ra.sin() * OBLIQ.cos() + dec.tan() * OBLIQ.sin();
    let x = ra.cos();
    (y.atan2(x), beta)
}

/* ============================ 外部数据装载 ============================ */

/// 打包时压缩嵌入的天体数据（源文件 `data/world.json`，由 build.rs 生成）。
pub(crate) const WORLD_JSON_GZ: &[u8] = include_bytes!(concat!(env!("OUT_DIR"), "/world.json.gz"));

/* ---- JSON 反序列化结构（对应 data/world.json 的键名）---- */

#[derive(Deserialize)]
struct WorldJson {
    bodies: Vec<BodyJson>,
    moons: Vec<MoonJson>,
    probes: Vec<ProbeJson>,
    stars: Vec<StarJson>,
    zones: Vec<ZoneJson>,
    shells: Vec<ShellJson>,
}

#[derive(Deserialize)]
struct BodyJson {
    id: String,
    name: String,
    cat: Cat,
    dist_au: f64,
    rkm: f64,
    lon_deg: f64,
    rgb: Rgb,
    pri: i32,
}

#[derive(Deserialize)]
struct MoonJson {
    name: String,
    parent: String,
    a_au: f64,
    rkm: f64,
    ang_deg: f64,
    rgb: Rgb,
}

#[derive(Deserialize)]
struct ProbeJson {
    name: String,
    dist_au: f64,
    ra_h: f64,
    dec_deg: f64,
    rgb: Rgb,
    pri: i32,
    note: String,
}

#[derive(Deserialize)]
struct StarJson {
    name: String,
    d_ly: f64,
    ra_h: f64,
    dec_deg: f64,
    rgb: Rgb,
    pri: i32,
    far: bool,
}

#[derive(Deserialize)]
struct ZoneJson {
    name: String,
    r0_au: f64,
    r1_au: f64,
    rgb: Rgb,
    alpha: u8,
}

#[derive(Deserialize)]
struct ShellJson {
    name: String,
    r_au: f64,
    rgb: Rgb,
}

/// 解析后的天体表（进程内只装载一次）。
struct Tables {
    bodies: Vec<Body>,
    moons: Vec<Moon>,
    probes: Vec<Probe>,
    stars: Vec<Star>,
    zones: Vec<Zone>,
    shells: Vec<Shell>,
}

static TABLES: LazyLock<Tables> = LazyLock::new(load_tables);

/// 区域带（柯伊伯带、奥尔特云），数据来自外部 `data/world.json`。
pub fn zones() -> &'static [Zone] {
    &TABLES.zones
}

/// 壳层（终端激波、日球层顶），数据来自外部 `data/world.json`。
pub fn shells() -> &'static [Shell] {
    &TABLES.shells
}

/// 把字符串泄漏成 `&'static str`：数据只装载一次，进程生命周期内有效，
/// 换来 `Body` 等结构体保持 `Copy`，绘制层零改动。
fn leak(s: String) -> &'static str {
    Box::leak(s.into_boxed_str())
}

/// 解压内嵌数据并构建天体表。打包期已校验 JSON 语法，
/// 这里解析失败属程序/数据缺陷，直接 panic（进 crash.log）。
fn load_tables() -> Tables {
    use std::io::Read;

    let mut json = String::new();
    flate2::read::GzDecoder::new(WORLD_JSON_GZ)
        .read_to_string(&mut json)
        .expect("解压内嵌 world.json.gz 失败");
    let raw: WorldJson = serde_json::from_str(&json).expect("解析内嵌 world.json 失败");

    let mut bodies: Vec<Body> = raw
        .bodies
        .into_iter()
        .map(|b| Body {
            id: leak(b.id),
            name: leak(b.name),
            cat: b.cat,
            dist: b.dist_au,
            rkm: b.rkm,
            lon_deg: b.lon_deg,
            rgb: b.rgb,
            pri: b.pri,
            x: 0.0,
            y: 0.0,
        })
        .collect();
    for b in &mut bodies {
        let l = b.lon_deg.to_radians();
        b.x = b.dist * l.cos();
        b.y = -b.dist * l.sin();
    }
    let by_id = |id: &str| -> (f64, f64) {
        bodies
            .iter()
            .find(|b| b.id == id)
            .map(|b| (b.x, b.y))
            .unwrap_or((0.0, 0.0))
    };

    let moons = raw
        .moons
        .into_iter()
        .map(|m| {
            let (px, py) = by_id(&m.parent);
            let t = m.ang_deg.to_radians();
            Moon {
                name: leak(m.name),
                parent: leak(m.parent),
                a: m.a_au,
                rkm: m.rkm,
                rgb: m.rgb,
                x: px + m.a_au * t.cos(),
                y: py - m.a_au * t.sin(),
            }
        })
        .collect();

    let probes = raw
        .probes
        .into_iter()
        .map(|p| {
            let (lon, _) = ra_dec_to_ecl(p.ra_h, p.dec_deg);
            Probe {
                name: leak(p.name),
                dist: p.dist_au,
                rgb: p.rgb,
                pri: p.pri,
                note: leak(p.note),
                x: p.dist_au * lon.cos(),
                y: -p.dist_au * lon.sin(),
            }
        })
        .collect();

    let stars = raw
        .stars
        .into_iter()
        .map(|s| {
            let (lon, lat) = ra_dec_to_ecl(s.ra_h, s.dec_deg);
            let dist_au = s.d_ly * LY_AU;
            Star {
                name: leak(s.name),
                d_ly: s.d_ly,
                rgb: s.rgb,
                pri: s.pri,
                far: s.far,
                x: dist_au * lon.cos(),
                y: -dist_au * lon.sin(),
                lat_deg: lat.to_degrees(),
            }
        })
        .collect();

    let zones = raw
        .zones
        .into_iter()
        .map(|z| Zone {
            name: leak(z.name),
            r0: z.r0_au,
            r1: z.r1_au,
            rgb: z.rgb,
            alpha: z.alpha,
        })
        .collect();

    let shells = raw
        .shells
        .into_iter()
        .map(|s| Shell {
            name: leak(s.name),
            r: s.r_au,
            rgb: s.rgb,
        })
        .collect();

    Tables {
        bodies,
        moons,
        probes,
        stars,
        zones,
        shells,
    }
}

pub struct World {
    pub bodies: Vec<Body>,
    pub moons: Vec<Moon>,
    pub probes: Vec<Probe>,
    pub stars: Vec<Star>,
}

impl World {
    pub fn new() -> Self {
        let t = &*TABLES;
        Self {
            bodies: t.bodies.clone(),
            moons: t.moons.clone(),
            probes: t.probes.clone(),
            stars: t.stars.clone(),
        }
    }

    pub fn body(&self, id: &str) -> &Body {
        self.bodies
            .iter()
            .find(|b| b.id == id)
            .expect("unknown body id")
    }
}

impl Star {
    /// 距太阳距离（AU）
    pub fn dist_au(&self) -> f64 {
        self.d_ly * LY_AU
    }
}

/* ---------- 格式化 ---------- */

pub fn group_thousands(n: u64) -> String {
    let s = n.to_string();
    let bytes = s.as_bytes();
    let mut out = String::new();
    for (i, ch) in s.chars().enumerate() {
        if i > 0 && (bytes.len() - i).is_multiple_of(3) {
            out.push(',');
        }
        out.push(ch);
    }
    out
}

/// 距离单位。
///
/// 调用方需要判断「这段文本是不是已经是光年」时，看 `Dist::unit`，
/// 不要去 `text.contains("光年")`——单位换个说法就会静默出错。
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum DistUnit {
    /// 公里（含「亿 km」写法）
    Km,
    /// 天文单位
    Au,
    /// 万天文单位
    WanAu,
    /// 光年
    Ly,
}

/// 格式化后的距离：文本 + 单位
pub struct Dist {
    pub text: String,
    pub unit: DistUnit,
}

impl Dist {
    pub fn is_ly(&self) -> bool {
        self.unit == DistUnit::Ly
    }
}

fn round_to(v: f64, decimals: i32) -> f64 {
    let f = 10f64.powi(decimals);
    (v * f).round() / f
}

/// 距离分级：km → AU → 万 AU → 光年。
///
/// 每一级的阈值刻意连续且互不重叠，保证每档都能真的走到：
/// `<0.01 AU` 用 km；`0.01–100 AU` 用 AU（1~2 位小数）；`100–1e4 AU` 用带千分位的 AU；
/// `1e4 AU – 1 光年` 用万 AU；`≥1 光年` 用光年。
pub fn dist(au: f64) -> Dist {
    if !au.is_finite() || au < 0.0 {
        // NaN / 负数没有物理意义：显示占位符，而不是 "inf 光年" / "-1.49 亿 km"
        return Dist {
            text: "—".to_string(),
            unit: DistUnit::Au,
        };
    }
    if au == 0.0 {
        return Dist {
            text: "0".to_string(),
            unit: DistUnit::Au,
        };
    }
    let ly = au / LY_AU;
    if ly >= 1.0 {
        let d = if ly >= 100.0 {
            round_to(ly, 0)
        } else if ly >= 10.0 {
            round_to(ly, 1)
        } else {
            round_to(ly, 2)
        };
        return Dist {
            text: format!("{d} 光年"),
            unit: DistUnit::Ly,
        };
    }
    if au >= 1e4 {
        return Dist {
            text: format!("{} 万 AU", round_to(au / 1e4, 1)),
            unit: DistUnit::WanAu,
        };
    }
    if au >= 100.0 {
        return Dist {
            text: format!("{} AU", group_thousands(au.round() as u64)),
            unit: DistUnit::Au,
        };
    }
    if au >= 0.01 {
        let d = if au >= 10.0 {
            round_to(au, 1)
        } else {
            round_to(au, 2)
        };
        return Dist {
            text: format!("{d} AU"),
            unit: DistUnit::Au,
        };
    }
    let km = au * AU_KM;
    if km >= 1e8 {
        return Dist {
            text: format!("{} 亿 km", round_to(km / 1e8, 2)),
            unit: DistUnit::Km,
        };
    }
    if km >= 1e4 {
        return Dist {
            text: format!("{} km", group_thousands(km.round() as u64)),
            unit: DistUnit::Km,
        };
    }
    Dist {
        text: format!("{} km", km.round()),
        unit: DistUnit::Km,
    }
}

/// 距离文本，等价于 `dist(au).text`
pub fn fmt_dist(au: f64) -> String {
    dist(au).text
}

/// 光走过某段时间
pub fn fmt_light(s: f64) -> String {
    if s < 1e-3 {
        return format!("{} 微秒", (s * 1e6).round());
    }
    if s < 1.0 {
        return format!("{} 毫秒", (s * 1e3).round());
    }
    if s < 60.0 {
        return format!("{} 秒", (s * 10.0).round() / 10.0);
    }
    if s < 3600.0 {
        return format!("{} 分钟", (s / 60.0 * 10.0).round() / 10.0);
    }
    if s < 86_400.0 {
        return format!("{} 小时", (s / 3600.0 * 100.0).round() / 100.0);
    }
    if s < 86_400.0 * 365.25 {
        return format!("{} 天", (s / 86_400.0 * 100.0).round() / 100.0);
    }
    let y = s / (86_400.0 * 365.25);
    if y >= 100.0 {
        format!("{} 年", y.round())
    } else {
        format!("{} 年", (y * 100.0).round() / 100.0)
    }
}

/// 取一个「好看」的刻度：1 / 2 / 5 × 10^n，且不小于 v
pub fn nice_step(v: f64) -> f64 {
    let p = 10f64.powf(v.log10().floor());
    let m = v / p;
    if m <= 1.0 {
        p
    } else if m <= 2.0 {
        2.0 * p
    } else if m <= 5.0 {
        5.0 * p
    } else {
        10.0 * p
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fmt_scale() {
        assert_eq!(fmt_dist(1.0), "1 AU");
        assert_eq!(fmt_dist(0.0), "0");
        assert!(fmt_dist(LY_AU).contains("光年"));
        assert!(fmt_dist(0.001 * AU_KM / AU_KM).contains("AU") || fmt_dist(0.001).contains("km"));
    }

    /// 每一级单位都必须真的可达，且切换点连续
    #[test]
    fn dist_unit_ladder_reachable() {
        // km：太阳直径这种量级
        assert_eq!(fmt_dist(0.001), "149,598 km");
        // 地月距离落在 km 档
        assert_eq!(dist(0.002_569_6).unit, DistUnit::Km);
        assert!(fmt_dist(0.002_569_6).starts_with("384,4"));
        // AU 小数
        assert_eq!(fmt_dist(0.5), "0.5 AU");
        // AU 整数 + 千分位
        assert_eq!(fmt_dist(30.07), "30.1 AU");
        assert_eq!(fmt_dist(2000.0), "2,000 AU");
        // 万 AU：1e4 ~ 1 光年
        assert_eq!(fmt_dist(1e4), "1 万 AU");
        assert_eq!(dist(1e4).unit, DistUnit::WanAu);
        assert_eq!(fmt_dist(30_000.0), "3 万 AU");
        // 光年：≥1 光年
        assert_eq!(fmt_dist(LY_AU), "1 光年");
        assert_eq!(fmt_dist(LY_AU * 4.2465), "4.25 光年");
        assert_eq!(dist(LY_AU).unit, DistUnit::Ly);
        // 非法输入给占位符，不能漏出 "inf 光年" / "-1.49 亿 km"
        for bad in [f64::NAN, f64::INFINITY, f64::NEG_INFINITY, -1.0] {
            assert_eq!(fmt_dist(bad), "—", "fmt_dist({bad})");
        }
    }

    #[test]
    fn fmt_time() {
        assert_eq!(fmt_light(8.3 * 60.0), "8.3 分钟");
    }

    #[test]
    fn star_distance() {
        let w = World::new();
        let p = w.stars.iter().find(|s| s.name == "比邻星").unwrap();
        let d = (p.x * p.x + p.y * p.y).sqrt();
        assert!((d / LY_AU - 4.2465).abs() < 1e-6);
    }
}
