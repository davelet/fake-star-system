//! 天体数据、坐标换算与格式化。
//!
//! 轨道按**开普勒近似**（J2000 平均要素 + 二体外推）计算三维位置；
//! 恒星/探测器按赤经/赤纬换算到黄道三维直角坐标。
//!
//! 天体数据的唯一来源是外部文件 `data/world.json`（人可编辑），
//! 打包时由 `build.rs` gzip 压缩嵌入二进制，运行时解压解析
//! （见 [`load_tables`]）——改数据只需要改 JSON 后重新打包。

use std::f64::consts::PI;
use std::sync::LazyLock;

use serde::Deserialize;

use crate::linalg::Vec3;

pub const AU_KM: f64 = 149_597_870.7;
pub const LY_AU: f64 = 63_241.077_084;
/// 恒星半径的占位值（1 R☉，AU）：数据里没有恒星半径，贴脸看时按太阳大小画。
pub const STAR_RADIUS_AU: f64 = 0.00465;
/// 光速，AU/秒
pub const C_AU_PER_S: f64 = 1.0 / 499.004_784;
/// J2000 历元（儒略日 2451545.0）对应的 Unix 日（2000-01-01 12:00 TT ≈ 946728000 s）
pub const J2000_UNIX_S: f64 = 946_728_000.0;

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

/// 轨道六根数（J2000 平均要素，度）。缺省整组时退回正圆。
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Elements {
    /// 半长轴（AU）
    pub a: f64,
    pub ecc: f64,
    pub incl_deg: f64,
    pub node_deg: f64,
    pub argp_deg: f64,
    /// J2000 历元平近点角（deg）
    pub m0_deg: f64,
}

impl Elements {
    /// 公转周期（天），开普勒第三定律：P = a^1.5 年
    pub fn period_days(&self) -> f64 {
        if self.a <= 0.0 {
            return 0.0;
        }
        self.a.powf(1.5) * 365.256_363
    }

    /// 给定时刻（J2000 起算的天数）的日心/母心位置（AU）。
    pub fn position_at(&self, days_since_j2000: f64) -> Vec3 {
        if self.a <= 0.0 {
            return Vec3::ZERO;
        }
        let period = self.period_days().max(1e-9);
        let m = (self.m0_deg + 360.0 * days_since_j2000 / period).to_radians();
        let e = self.ecc.clamp(0.0, 0.999_99);
        // 开普勒方程 M = E - e sin E，牛顿迭代
        let mut big_e = m;
        for _ in 0..12 {
            let f = big_e - e * big_e.sin() - m;
            let fp = 1.0 - e * big_e.cos();
            let d = f / fp;
            big_e -= d;
            if d.abs() < 1e-12 {
                break;
            }
        }
        let cos_e = big_e.cos();
        let sin_e = big_e.sin();
        let r = self.a * (1.0 - e * cos_e);
        // 轨道平面内
        let xp = self.a * (cos_e - e);
        let yp = self.a * (1.0 - e * e).max(0.0).sqrt() * sin_e;
        let _ = r;

        let w = self.argp_deg.to_radians();
        let om = self.node_deg.to_radians();
        let i = self.incl_deg.to_radians();
        // 近日点幅角 → 升交点 → 倾角
        let x1 = xp * w.cos() - yp * w.sin();
        let y1 = xp * w.sin() + yp * w.cos();
        let x2 = x1;
        let y2 = y1 * i.cos();
        let z2 = y1 * i.sin();
        Vec3::new(
            x2 * om.cos() - y2 * om.sin(),
            x2 * om.sin() + y2 * om.cos(),
            z2,
        )
    }

    /// 采样整条椭圆（3D，相对母心/日心），供轨道线绘制。
    pub fn sample_orbit(&self, segments: usize, days_since_j2000: f64) -> Vec<Vec3> {
        if self.a <= 0.0 {
            return Vec::new();
        }
        let period = self.period_days().max(1e-9);
        let t0 = days_since_j2000 - (days_since_j2000.rem_euclid(period));
        // 从当前平均近点角前后各采样半圈，覆盖整圈
        let m_now = self.m0_deg + 360.0 * days_since_j2000 / period;
        let mut out = Vec::with_capacity(segments + 1);
        for k in 0..=segments {
            let m = m_now + 360.0 * (k as f64) / (segments as f64);
            let days = t0 + (m - self.m0_deg) * period / 360.0;
            out.push(self.position_at(days));
        }
        out
    }
}

fn opt_f64(v: Option<f64>, d: f64) -> f64 {
    v.unwrap_or(d)
}

#[derive(Clone, Copy)]
#[allow(dead_code)]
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
    /// 黄道坐标（AU）。`dist` 仍保留供 2D 语义/读数使用
    pub x: f64,
    pub y: f64,
    pub z: f64,
    /// 轨道要素；太阳为 None
    pub elem: Option<Elements>,
    /// 自转周期（小时，负 = 逆转）
    pub rot_h: f64,
    /// 轴倾角（deg）
    pub tilt_deg: f64,
    /// 是否有环
    pub rings: bool,
}

impl Body {
    pub fn pos(&self) -> Vec3 {
        Vec3::new(self.x, self.y, self.z)
    }
}

#[derive(Clone, Copy)]
#[allow(dead_code)]
pub struct Moon {
    pub name: &'static str,
    pub parent: &'static str,
    /// 半长轴（AU，到母星）
    pub a: f64,
    pub rkm: f64,
    pub rgb: [u8; 3],
    pub x: f64,
    pub y: f64,
    pub z: f64,
    pub elem: Option<Elements>,
    /// 公转周期（天）
    pub period_d: f64,
    /// 潮汐锁定
    pub tidal_lock: bool,
}

impl Moon {
    pub fn pos(&self) -> Vec3 {
        Vec3::new(self.x, self.y, self.z)
    }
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
    pub z: f64,
    /// 绕日探测器（如帕克）的轨道要素；星际飞离探测器为 None，位置由 ra/dec 定。
    pub elem: Option<Elements>,
}

impl Probe {
    pub fn pos(&self) -> Vec3 {
        Vec3::new(self.x, self.y, self.z)
    }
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
    pub z: f64,
    pub lat_deg: f64,
}

impl Star {
    pub fn pos(&self) -> Vec3 {
        Vec3::new(self.x, self.y, self.z)
    }
    /// 距太阳距离（AU）
    pub fn dist_au(&self) -> f64 {
        self.d_ly * LY_AU
    }
}

#[derive(Clone, Copy)]
pub struct Zone {
    pub name: &'static str,
    pub r0: f64,
    pub r1: f64,
    #[allow(dead_code)] // 圈线移除后保留数据（后续膜着色/标签配色用）
    pub rgb: [u8; 3],
    #[allow(dead_code)]
    pub alpha: u8,
}

#[derive(Clone, Copy)]
pub struct Shell {
    pub name: &'static str,
    pub r: f64,
    #[allow(dead_code)] // 圈线移除后保留数据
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

/// 三维方向：赤经赤纬 + 距离 → 黄道直角坐标（AU）。
fn dir_to_ecl_pos(ra_h: f64, dec_deg: f64, dist_au: f64) -> (f64, f64, f64) {
    let (lon, lat) = ra_dec_to_ecl(ra_h, dec_deg);
    (
        dist_au * lon.cos() * lat.cos(),
        dist_au * lon.sin() * lat.cos(),
        dist_au * lat.sin(),
    )
}

/// 距 J2000 的天数（可给定 unix 秒）。
pub fn days_since_j2000(unix_s: f64) -> f64 {
    (unix_s - J2000_UNIX_S) / 86_400.0
}

/// 当前时刻距 J2000 的天数。
pub fn now_days() -> f64 {
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs_f64())
        .unwrap_or(J2000_UNIX_S);
    days_since_j2000(now)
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
    a_au: Option<f64>,
    ecc: Option<f64>,
    incl_deg: Option<f64>,
    node_deg: Option<f64>,
    argp_deg: Option<f64>,
    m0_deg: Option<f64>,
    rot_h: Option<f64>,
    tilt_deg: Option<f64>,
    rings: Option<bool>,
}

#[derive(Deserialize)]
struct MoonJson {
    name: String,
    parent: String,
    a_au: f64,
    rkm: f64,
    ang_deg: f64,
    rgb: Rgb,
    ecc: Option<f64>,
    incl_deg: Option<f64>,
    node_deg: Option<f64>,
    argp_deg: Option<f64>,
    m0_deg: Option<f64>,
    period_d: Option<f64>,
    tidal_lock: Option<bool>,
}

#[derive(Deserialize)]
struct ProbeJson {
    name: String,
    /// 静态深空定位（距日 AU + 赤经 h + 赤纬 deg）：与 `a_au` 二选一，必须成套。
    dist_au: Option<f64>,
    ra_h: Option<f64>,
    dec_deg: Option<f64>,
    rgb: Rgb,
    pri: i32,
    note: String,
    /// 可选轨道六根数：给了就按开普勒椭圆绕日运行。
    a_au: Option<f64>,
    ecc: Option<f64>,
    incl_deg: Option<f64>,
    node_deg: Option<f64>,
    argp_deg: Option<f64>,
    m0_deg: Option<f64>,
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

fn body_elements(b: &BodyJson) -> Option<Elements> {
    // 太阳无轨道；a_au 缺省或为 0 时视为无要素（退回正圆摆放）
    let a = b.a_au.unwrap_or(b.dist_au);
    if a <= 0.0 {
        return None;
    }
    Some(Elements {
        a,
        ecc: opt_f64(b.ecc, 0.0).clamp(0.0, 0.999),
        incl_deg: opt_f64(b.incl_deg, 0.0),
        node_deg: opt_f64(b.node_deg, 0.0),
        argp_deg: opt_f64(b.argp_deg, 0.0),
        m0_deg: opt_f64(b.m0_deg, b.lon_deg),
    })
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

    let days = now_days();

    let mut bodies: Vec<Body> = raw
        .bodies
        .into_iter()
        .map(|b| {
            let elem = body_elements(&b);
            let pos = elem.map(|e| e.position_at(days)).unwrap_or_else(|| {
                let l = b.lon_deg.to_radians();
                Vec3::new(b.dist_au * l.cos(), -b.dist_au * l.sin(), 0.0)
            });
            Body {
                id: leak(b.id),
                name: leak(b.name),
                cat: b.cat,
                dist: b.dist_au,
                rkm: b.rkm,
                lon_deg: b.lon_deg,
                rgb: b.rgb,
                pri: b.pri,
                x: pos.x,
                y: pos.y,
                z: pos.z,
                elem,
                rot_h: opt_f64(b.rot_h, 0.0),
                tilt_deg: opt_f64(b.tilt_deg, 0.0),
                rings: b.rings.unwrap_or(false),
            }
        })
        .collect();
    // 保持太阳在原点（开普勒无意义）
    if let Some(sun) = bodies.iter_mut().find(|b| b.id == "sun") {
        sun.x = 0.0;
        sun.y = 0.0;
        sun.z = 0.0;
        sun.elem = None;
    }

    let by_id = |id: &str| -> Vec3 {
        bodies
            .iter()
            .find(|b| b.id == id)
            .map(|b| b.pos())
            .unwrap_or(Vec3::ZERO)
    };

    let moons = raw
        .moons
        .into_iter()
        .map(|m| {
            let parent = by_id(&m.parent);
            let a = m.a_au;
            let el = Elements {
                a,
                ecc: opt_f64(m.ecc, 0.0).clamp(0.0, 0.9),
                incl_deg: opt_f64(m.incl_deg, 0.0),
                node_deg: opt_f64(m.node_deg, 0.0),
                argp_deg: opt_f64(m.argp_deg, 0.0),
                m0_deg: opt_f64(m.m0_deg, m.ang_deg),
            };
            let rel = el.position_at(days);
            let period_d = opt_f64(m.period_d, 0.0);
            Moon {
                name: leak(m.name),
                parent: leak(m.parent),
                a,
                rkm: m.rkm,
                rgb: m.rgb,
                x: parent.x + rel.x,
                y: parent.y + rel.y,
                z: parent.z + rel.z,
                elem: Some(el),
                period_d,
                tidal_lock: m.tidal_lock.unwrap_or(false),
            }
        })
        .collect();

    let probes = raw
        .probes
        .into_iter()
        .map(|p| {
            // 两种定位方式二选一，缺一即报数据错误（带探测器名），避免静默落到日心原点：
            //   1) 绕日探测器：给 a_au（轨道六根数），位置随当前时刻变化；
            //   2) 星际探测器：给 dist_au + ra_h + dec_deg，静态方向定位。
            let elem = p.a_au.filter(|a| *a > 0.0).map(|a| Elements {
                a,
                ecc: opt_f64(p.ecc, 0.0).clamp(0.0, 0.999),
                incl_deg: opt_f64(p.incl_deg, 0.0),
                node_deg: opt_f64(p.node_deg, 0.0),
                argp_deg: opt_f64(p.argp_deg, 0.0),
                m0_deg: opt_f64(p.m0_deg, 0.0),
            });
            let (dist, x, y, z) = match elem {
                Some(e) => {
                    let pos = e.position_at(days);
                    (pos.length(), pos.x, pos.y, pos.z)
                }
                None => {
                    // 无轨道时必须有完整的静态定位三件套，否则明确失败
                    let (Some(dist_au), Some(ra_h), Some(dec_deg)) = (p.dist_au, p.ra_h, p.dec_deg)
                    else {
                        panic!(
                            "探测器「{}」定位数据不完整：需给 a_au，或同时给 dist_au/ra_h/dec_deg",
                            p.name
                        );
                    };
                    let (x, y, z) = dir_to_ecl_pos(ra_h, dec_deg, dist_au);
                    (dist_au, x, y, z)
                }
            };
            Probe {
                name: leak(p.name),
                dist,
                rgb: p.rgb,
                pri: p.pri,
                note: leak(p.note),
                x,
                y,
                z,
                elem,
            }
        })
        .collect();

    let stars = raw
        .stars
        .into_iter()
        .map(|s| {
            let dist_au = s.d_ly * LY_AU;
            let (x, y, z) = dir_to_ecl_pos(s.ra_h, s.dec_deg, dist_au);
            let (_, lat) = ra_dec_to_ecl(s.ra_h, s.dec_deg);
            Star {
                name: leak(s.name),
                d_ly: s.d_ly,
                rgb: s.rgb,
                pri: s.pri,
                far: s.far,
                x,
                y,
                z,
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
    }

    /// 每一级单位都必须真的可达，且切换点连续
    #[test]
    fn dist_unit_ladder_reachable() {
        assert_eq!(fmt_dist(0.001), "149,598 km");
        assert_eq!(dist(0.002_569_6).unit, DistUnit::Km);
        assert!(fmt_dist(0.002_569_6).starts_with("384,4"));
        assert_eq!(fmt_dist(0.5), "0.5 AU");
        assert_eq!(fmt_dist(30.07), "30.1 AU");
        assert_eq!(fmt_dist(2000.0), "2,000 AU");
        assert_eq!(fmt_dist(1e4), "1 万 AU");
        assert_eq!(dist(1e4).unit, DistUnit::WanAu);
        assert_eq!(fmt_dist(30_000.0), "3 万 AU");
        assert_eq!(fmt_dist(LY_AU), "1 光年");
        assert_eq!(fmt_dist(LY_AU * 4.2465), "4.25 光年");
        assert_eq!(dist(LY_AU).unit, DistUnit::Ly);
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
        let d = p.pos().length();
        assert!((d / LY_AU - 4.2465).abs() < 1e-6);
    }

    #[test]
    fn kepler_ellipse_geometry() {
        // e=0.5 的椭圆：r_min = a(1-e)、r_max = a(1+e)
        let e = Elements {
            a: 1.0,
            ecc: 0.5,
            incl_deg: 0.0,
            node_deg: 0.0,
            argp_deg: 0.0,
            m0_deg: 0.0,
        };
        let period = e.period_days();
        let r_near = e.position_at(0.0).length();
        let r_far = e.position_at(period / 2.0).length();
        assert!((r_near - 0.5).abs() < 1e-3, "r_near={r_near}");
        assert!((r_far - 1.5).abs() < 1e-3, "r_far={r_far}");
    }

    #[test]
    fn kepler_inclination_lifts_z() {
        let e = Elements {
            a: 1.0,
            ecc: 0.0,
            incl_deg: 10.0,
            node_deg: 0.0,
            argp_deg: 0.0,
            m0_deg: 90.0,
        };
        let p = e.position_at(0.0);
        assert!(p.z.abs() > 0.1, "z={}", p.z);
    }

    #[test]
    fn orbit_sample_is_closed_ellipse() {
        let e = Elements {
            a: 2.0,
            ecc: 0.3,
            incl_deg: 5.0,
            node_deg: 20.0,
            argp_deg: 40.0,
            m0_deg: 10.0,
        };
        let pts = e.sample_orbit(64, now_days());
        assert_eq!(pts.len(), 65);
        // 半径应在 [a(1-e), a(1+e)] 内
        for p in &pts {
            let r = p.length();
            assert!(r > 2.0 * 0.7 - 0.05 && r < 2.0 * 1.3 + 0.05, "r={r}");
        }
    }

    #[test]
    fn world_tables_from_external_json() {
        let w = World::new();
        assert_eq!(w.bodies.len(), 12);
        assert_eq!(w.moons.len(), 8);
        assert_eq!(w.probes.len(), 4);
        assert_eq!(w.stars.len(), 19);
        assert_eq!(zones().len(), 2);
        assert_eq!(shells().len(), 2);

        let earth = w.body("earth");
        assert!(earth.elem.is_some());
        assert!((earth.rot_h - 23.934).abs() < 1e-6);
        assert!((earth.tilt_deg - 23.44).abs() < 1e-6);

        let saturn = w.body("saturn");
        assert!(saturn.rings);

        let moon = w.moons.iter().find(|m| m.name == "月球").unwrap();
        assert_eq!(moon.parent, "earth");
        assert!(moon.tidal_lock);
        // 月球应靠近地球
        let d = (moon.pos() - earth.pos()).length();
        assert!(d > 0.001 && d < 0.01, "moon-parent dist={d}");
    }

    #[test]
    fn probes_keep_full_3d_direction() {
        let w = World::new();
        let v1 = w
            .probes
            .iter()
            .find(|p| p.name.contains("旅行者 1"))
            .unwrap();
        let r = v1.pos().length();
        assert!((r - v1.dist).abs() < 1e-6, "r={r} dist={}", v1.dist);
        // 三维方向不应全在黄道面
        assert!(v1.z.abs() > 0.1, "z={}", v1.z);
    }

    #[test]
    fn parker_orbit_is_extreme_ellipse() {
        let w = World::new();
        let p = w
            .probes
            .iter()
            .find(|p| p.name.contains("帕克"))
            .expect("帕克太阳探测器应在探测器表里");
        let e = p.elem.expect("帕克应带轨道要素");
        assert!((e.a - 0.388).abs() < 1e-6);
        assert!((e.ecc - 0.8814).abs() < 1e-6);
        // 近日点/远日点：0.046 / 0.73 AU
        assert!((e.a * (1.0 - e.ecc) - 0.046).abs() < 1e-3);
        assert!((e.a * (1.0 + e.ecc) - 0.73).abs() < 1e-3);
        // 88 天一圈
        assert!((e.period_days() - 88.28).abs() < 0.5);
        // 当前位置必须落在轨道半径区间内，且 dist 与位置自洽（供标签/光速演示用）
        let r = p.pos().length();
        assert!((0.046 - 1e-3..=0.73 + 1e-3).contains(&r), "r={r}");
        assert!((r - p.dist).abs() < 1e-6, "r={r} dist={}", p.dist);
        // 星际探测器仍无轨道要素
        let v1 = w
            .probes
            .iter()
            .find(|p| p.name.contains("旅行者 1"))
            .unwrap();
        assert!(v1.elem.is_none());
    }

    /// 方位锁定：形状对了还不够，长轴朝向也得对（否则整条椭圆绕日心转过一个角）。
    #[test]
    fn parker_orbit_orientation_is_locked() {
        let w = World::new();
        let p = w.probes.iter().find(|p| p.name.contains("帕克")).unwrap();
        let e = p.elem.unwrap();

        // 2026-12-01 00:00 UT = 第 30 次近日点，此处日心距应≈0.046 AU。
        // 用 Unix 秒构造历元（与 days_since_j2000 同一口径）。
        let periunix = 1_796_083_200.0_f64; // 2026-12-01T00:00:00Z
        let peri = days_since_j2000(periunix);
        let r_peri = e.position_at(peri).length();
        assert!(
            (r_peri - 0.046).abs() < 2e-3,
            "近日点应≈0.046 AU，实得 {r_peri}"
        );

        // 方位必须钉在**观测历元**上算，不能拿 `p.pos()`（= 加载那一刻）去比：
        // 帕克在这个相位上每天走 1.7°，用实时位置比固定观测值，测试会在两天内自己变红，
        // 之后随轨道周期红绿闪烁——它锁的不是方位，是"今天恰好路过"。
        let obsunix = 1_796_947_200.0_f64; // 2026-12-11T00:00:00Z，观测时刻
        let pos = e.position_at(days_since_j2000(obsunix));
        let r = pos.length();

        // 观测：RA 17h17m31s / Dec −23°23′50″ → 黄经 260.26°、黄纬 −0.316°。
        // i≠0 时黄经和黄纬是两个独立约束（一起定住 Ω 与 ω 的拆分），所以两个都要钉。
        let lon = pos.y.atan2(pos.x).to_degrees().rem_euclid(360.0);
        let beta = (pos.z / r).asin().to_degrees();
        assert!(
            (lon - 260.26).abs().min(360.0 - (lon - 260.26).abs()) < 3.0,
            "2026-12-11 黄经应≈260.26°，实得 {lon}"
        );
        assert!(
            beta.abs() < 1.0 && (beta + 0.316).abs() < 0.5,
            "黄纬应≈−0.32°，实得 {beta}"
        );
        assert!((r - 0.40).abs() < 0.05, "+10 天应≈0.40 AU，实得 {r}");
    }

    #[test]
    fn star_has_z_out_of_ecliptic() {
        let w = World::new();
        let p = w.stars.iter().find(|s| s.name == "比邻星").unwrap();
        assert!(p.z.abs() > 0.0, "比邻星应在黄道面外");
        assert!(p.lat_deg.abs() > 10.0);
    }
}
