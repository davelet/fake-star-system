//! 天体数据、坐标换算与格式化。
//!
//! 行星方位取 J2000 历元平均黄经（示意），轨道按正圆处理；
//! 恒星按赤经/赤纬换算到黄道坐标，再沿投影方向放到真实距离处。

use std::f64::consts::PI;

pub const AU_KM: f64 = 149_597_870.7;
pub const LY_AU: f64 = 63_241.077_084;
/// 光速，AU/秒
pub const C_AU_PER_S: f64 = 1.0 / 499.004_784;

const OBLIQ: f64 = 23.439_291 * PI / 180.0;

/// RGB 配色
type Rgb = [u8; 3];
/// (id, 名称, 分类, 轨道半长轴, 半径km, 平均黄经, 配色, 标签优先级)
type BodyRaw = (&'static str, &'static str, Cat, f64, f64, f64, Rgb, i32);
/// (名称, 母星, 距母星 AU, 半径km, 示意方位角, 配色)
type MoonRaw = (&'static str, &'static str, f64, f64, f64, Rgb);
/// (名称, 距日 AU, 赤经h, 赤纬°, 配色, 标签优先级, 备注)
type ProbeRaw = (&'static str, f64, f64, f64, Rgb, i32, &'static str);
/// (名称, 距离光年, 赤经h, 赤纬°, 配色, 标签优先级, 是否为远距离地标)
type StarRaw = (&'static str, f64, f64, f64, Rgb, i32, bool);

#[derive(Clone, Copy, PartialEq, Eq)]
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

const BODIES_RAW: &[BodyRaw] = &[
    (
        "sun",
        "太阳",
        Cat::Star,
        0.0,
        695_700.0,
        0.0,
        [255, 210, 122],
        0,
    ),
    (
        "mercury",
        "水星",
        Cat::Planet,
        0.387,
        2_439.7,
        252.25,
        [184, 176, 165],
        8,
    ),
    (
        "venus",
        "金星",
        Cat::Planet,
        0.723,
        6_051.8,
        181.98,
        [232, 201, 138],
        7,
    ),
    (
        "earth",
        "地球",
        Cat::Planet,
        1.000,
        6_371.0,
        100.46,
        [90, 169, 230],
        1,
    ),
    (
        "mars",
        "火星",
        Cat::Planet,
        1.524,
        3_389.5,
        355.45,
        [224, 112, 74],
        6,
    ),
    (
        "ceres",
        "谷神星",
        Cat::Dwarf,
        2.767,
        469.7,
        153.90,
        [168, 162, 154],
        20,
    ),
    (
        "jupiter",
        "木星",
        Cat::Planet,
        5.203,
        69_911.0,
        34.40,
        [217, 160, 116],
        3,
    ),
    (
        "saturn",
        "土星",
        Cat::Planet,
        9.537,
        58_232.0,
        49.94,
        [227, 207, 154],
        4,
    ),
    (
        "uranus",
        "天王星",
        Cat::Planet,
        19.191,
        25_362.0,
        313.23,
        [159, 216, 224],
        5,
    ),
    (
        "neptune",
        "海王星",
        Cat::Planet,
        30.07,
        24_622.0,
        304.88,
        [95, 127, 224],
        5,
    ),
    (
        "pluto",
        "冥王星",
        Cat::Dwarf,
        39.48,
        1_188.3,
        238.93,
        [201, 184, 168],
        12,
    ),
    (
        "eris",
        "阋神星",
        Cat::Dwarf,
        67.86,
        1_163.0,
        35.0,
        [208, 200, 224],
        16,
    ),
];

const MOONS_RAW: &[MoonRaw] = &[
    ("月球", "earth", 0.002_569_6, 1_737.4, 40.0, [207, 207, 207]),
    (
        "木卫一",
        "jupiter",
        0.002_819_6,
        1_821.6,
        130.0,
        [232, 210, 122],
    ),
    (
        "木卫二",
        "jupiter",
        0.004_486_0,
        1_560.8,
        220.0,
        [216, 210, 196],
    ),
    (
        "木卫三",
        "jupiter",
        0.007_155_2,
        2_634.1,
        310.0,
        [185, 176, 164],
    ),
    (
        "木卫四",
        "jupiter",
        0.012_585_0,
        2_410.3,
        20.0,
        [157, 150, 140],
    ),
    (
        "土卫六",
        "saturn",
        0.008_167_7,
        2_574.7,
        150.0,
        [224, 176, 96],
    ),
    (
        "海卫一",
        "neptune",
        0.002_371_4,
        1_353.4,
        260.0,
        [200, 216, 232],
    ),
    ("卡戎", "pluto", 0.000_131_0, 606.0, 80.0, [176, 176, 176]),
];

const PROBES_RAW: &[ProbeRaw] = &[
    (
        "旅行者 1 号",
        173.1,
        17.217,
        12.42,
        [255, 180, 84],
        2,
        "1 光日",
    ),
    ("旅行者 2 号", 144.0, 19.92, -55.0, [255, 180, 84], 10, ""),
    ("新视野号", 64.0, 19.00, -21.0, [255, 143, 107], 14, ""),
];

const STARS_RAW: &[StarRaw] = &[
    (
        "比邻星",
        4.2465,
        14.4953,
        -62.679,
        [255, 176, 160],
        2,
        false,
    ),
    (
        "南门二 A/B",
        4.344,
        14.6601,
        -60.834,
        [255, 241, 201],
        3,
        false,
    ),
    ("巴纳德星", 5.963, 17.9634, 4.693, [255, 156, 138], 9, false),
    (
        "沃尔夫 359",
        7.856,
        10.9412,
        7.015,
        [255, 156, 138],
        13,
        false,
    ),
    (
        "拉兰德 21185",
        8.307,
        11.0556,
        35.970,
        [255, 156, 138],
        15,
        false,
    ),
    ("天狼星", 8.60, 6.7525, -16.716, [219, 233, 255], 4, false),
    (
        "波江座 ε",
        10.47,
        3.5489,
        -9.458,
        [255, 217, 168],
        17,
        false,
    ),
    ("南河三", 11.46, 7.6551, 5.225, [255, 244, 220], 6, false),
    (
        "鲸鱼座 τ",
        11.91,
        1.7345,
        -15.937,
        [255, 233, 196],
        18,
        false,
    ),
    ("牛郎星", 16.73, 19.8464, 8.868, [234, 242, 255], 8, false),
    ("织女星", 25.04, 18.6157, 38.784, [214, 230, 255], 7, false),
    (
        "北落师门",
        25.13,
        22.9608,
        -29.622,
        [234, 242, 255],
        11,
        false,
    ),
    ("北河三", 33.78, 7.7553, 28.026, [255, 217, 168], 19, false),
    ("大角星", 36.7, 14.2611, 19.182, [255, 201, 143], 10, false),
    ("五车二", 42.9, 5.2782, 45.998, [255, 240, 200], 12, false),
    ("昴星团", 444.0, 3.7900, 24.117, [159, 196, 255], 5, true),
    (
        "猎户座大星云",
        1344.0,
        5.5881,
        -5.391,
        [255, 159, 208],
        6,
        true,
    ),
    ("天津四", 2600.0, 20.6906, 45.280, [219, 233, 255], 8, true),
    (
        "银河系中心",
        26_670.0,
        17.7611,
        -29.008,
        [255, 210, 122],
        4,
        true,
    ),
];

pub const ZONES: &[Zone] = &[
    Zone {
        name: "柯伊伯带",
        r0: 30.0,
        r1: 50.0,
        rgb: [120, 180, 255],
        alpha: 26,
    },
    Zone {
        name: "奥尔特云",
        r0: 2_000.0,
        r1: 100_000.0,
        rgb: [190, 200, 230],
        alpha: 16,
    },
];

pub const SHELLS: &[Shell] = &[
    Shell {
        name: "终端激波",
        r: 94.0,
        rgb: [255, 180, 120],
    },
    Shell {
        name: "日球层顶",
        r: 120.0,
        rgb: [255, 150, 90],
    },
];

pub struct World {
    pub bodies: Vec<Body>,
    pub moons: Vec<Moon>,
    pub probes: Vec<Probe>,
    pub stars: Vec<Star>,
}

impl World {
    pub fn new() -> Self {
        let mut bodies: Vec<Body> = BODIES_RAW
            .iter()
            .map(|(id, name, cat, dist, rkm, lon, rgb, pri)| Body {
                id,
                name,
                cat: *cat,
                dist: *dist,
                rkm: *rkm,
                lon_deg: *lon,
                rgb: *rgb,
                pri: *pri,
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

        let moons = MOONS_RAW
            .iter()
            .map(|(name, parent, a, rkm, ang, rgb)| {
                let (px, py) = by_id(parent);
                let t = ang.to_radians();
                Moon {
                    name,
                    parent,
                    a: *a,
                    rkm: *rkm,
                    rgb: *rgb,
                    x: px + a * t.cos(),
                    y: py - a * t.sin(),
                }
            })
            .collect();

        let probes = PROBES_RAW
            .iter()
            .map(|(name, dist, ra, dec, rgb, pri, note)| {
                let (lon, _) = ra_dec_to_ecl(*ra, *dec);
                Probe {
                    name,
                    dist: *dist,
                    rgb: *rgb,
                    pri: *pri,
                    note,
                    x: dist * lon.cos(),
                    y: -dist * lon.sin(),
                }
            })
            .collect();

        let stars = STARS_RAW
            .iter()
            .map(|(name, d_ly, ra, dec, rgb, pri, far)| {
                let (lon, lat) = ra_dec_to_ecl(*ra, *dec);
                let dist_au = d_ly * LY_AU;
                Star {
                    name,
                    d_ly: *d_ly,
                    rgb: *rgb,
                    pri: *pri,
                    far: *far,
                    x: dist_au * lon.cos(),
                    y: -dist_au * lon.sin(),
                    lat_deg: lat.to_degrees(),
                }
            })
            .collect();

        Self {
            bodies,
            moons,
            probes,
            stars,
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
