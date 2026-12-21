//! 天体数据、坐标换算与格式化。
//!
//! 轨道按**开普勒近似**（J2000 平均要素 + 二体外推）计算三维位置；
//! 恒星/探测器按赤经/赤纬换算到黄道三维直角坐标。
//!
//! 天体数据的唯一来源是外部文件 `data/world.json`（人可编辑），
//! 打包时由 `build.rs` gzip 压缩嵌入二进制，运行时解压解析
//! （见 [`load_tables`]）——改数据只需要改 JSON 后重新打包。

use std::f64::consts::{PI, TAU};
use std::sync::LazyLock;

use serde::Deserialize;

use crate::linalg::Vec3;

pub const AU_KM: f64 = 149_597_870.7;
pub const LY_AU: f64 = 63_241.077_084;
/// 恒星半径的占位值（1 R☉，AU）：数据里没有恒星半径，贴脸看时按太阳大小画。
pub const STAR_RADIUS_AU: f64 = 0.00465;
/// 行星系跳转取景半径的上限（AU）：超宽轨道伴侣不撑爆视野，见 [`World::system_radius_au`]。
pub const SYSTEM_FRAME_CAP_AU: f64 = 100.0;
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
    /// 小行星（主带里够大的几颗，有真实轨道要素与半径）
    Asteroid,
}

/// 一条行星环带：内/外半径（km）与不透明度（0~1，按真实光学厚度折算）。
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct RingBand {
    pub r0_km: f64,
    pub r1_km: f64,
    pub opacity: f32,
}

/// 环系：环面由极轴定，环带按真实半径排布。`bands` 与 `pole` 都直接来自 `data/world.json`。
#[derive(Clone, Copy)]
pub struct Ring {
    pub r_in_km: f64,
    pub r_out_km: f64,
    pub bands: &'static [RingBand],
    /// 环面内的两条单位轴（黄道系），`normal()` 是环面法线（= 极轴）
    axis_a: Vec3,
    axis_b: Vec3,
}

impl Ring {
    /// 环面法线（= 行星北极方向的黄道系单位向量）
    pub fn normal(&self) -> Vec3 {
        self.axis_a.cross(self.axis_b).normalized()
    }

    pub fn axis_a(&self) -> Vec3 {
        self.axis_a
    }

    pub fn axis_b(&self) -> Vec3 {
        self.axis_b
    }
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
    /// 检索用的英文名（小写、空格分词），打字搜索用
    pub en: &'static str,
    /// 检索用的拼音音节（小写、空格分词，如 `huo xing`），首字母由它派生
    pub py: &'static str,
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
    /// 环系（土星、天王星）；无环为 None
    pub ring: Option<Ring>,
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
    pub en: &'static str,
    /// 检索用的拼音音节（小写、空格分词，如 `huo xing`），首字母由它派生
    pub py: &'static str,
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
    pub en: &'static str,
    /// 检索用的拼音音节（小写、空格分词，如 `huo xing`），首字母由它派生
    pub py: &'static str,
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
    pub en: &'static str,
    /// 检索用的拼音音节（小写、空格分词，如 `huo xing`），首字母由它派生
    pub py: &'static str,
    /// 距离（光年）
    pub d_ly: f64,
    pub rgb: [u8; 3],
    pub pri: i32,
    pub far: bool,
    /// 行星系统一句话说明（如「3 颗行星 · 1 颗位于宜居带」）；无行星为空
    pub note: &'static str,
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

/// 系外行星：绕**别的恒星**运行的行星，位置 = 母星位置 + 局部轨道偏移。
///
/// 轨道要素是示意取向（真实系统的轨道倾角/升交点大多未知），
/// 半长轴与周期是真实测量值；半径有实测用实测，仅有质量时按质量-半径关系估算。
#[derive(Clone, Copy)]
#[allow(dead_code)]
pub struct ExoPlanet {
    pub name: &'static str,
    pub en: &'static str,
    /// 检索用的拼音音节（小写、空格分词，如 `bi lin xing b`）
    pub py: &'static str,
    /// 母恒星显示名（与 [`Star::name`] 对应）
    pub parent: &'static str,
    /// 母恒星位置（黄道 AU）：轨道采样以此为中心
    pub parent_pos: Vec3,
    /// 母恒星距太阳（光年）：距离过滤时和恒星一起进退
    pub parent_ly: f64,
    /// 半长轴（AU，到母星）
    pub a: f64,
    /// 半径（km）
    pub rkm: f64,
    /// 质量（地球质量，未知为 0）
    pub mass_me: f64,
    /// 公转周期（天，未知为 0）
    pub period_d: f64,
    /// 位于宜居带
    pub hz: bool,
    /// 一句话说明
    pub note: &'static str,
    pub rgb: [u8; 3],
    pub pri: i32,
    /// 黄道坐标（AU）
    pub x: f64,
    pub y: f64,
    pub z: f64,
    pub elem: Option<Elements>,
}

impl ExoPlanet {
    pub fn pos(&self) -> Vec3 {
        Vec3::new(self.x, self.y, self.z)
    }
}

/// 星系盘的外观类型：决定着色器里用哪套程序化图案。
#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum GalaxyShape {
    /// 旋涡星系：对数旋臂 + 核球（可有棒）
    Spiral,
    /// 麦哲伦型不规则星系：偏心的棒 + 零散的亮斑，没有清晰旋臂
    Magellanic,
    /// 椭圆星系：平滑的椭圆光晕 + 亮核
    Elliptical,
    /// 矮椭球星系：又暗又弥散的一团
    Dwarf,
}

impl GalaxyShape {
    /// 送进 shader 的编号（与 `GALAXY_WGSL` 里的分支一一对应）
    pub fn id(self) -> f32 {
        match self {
            Self::Spiral => 0.0,
            Self::Magellanic => 1.0,
            Self::Elliptical => 2.0,
            Self::Dwarf => 3.0,
        }
    }
}

/// 一个星系（河外星系，或我们自己所在的银河系）。
///
/// 尺寸给的是**视直径**（度），真实大小由距离反推，这样「看起来多大」和真实
/// 尺度自洽。盘面姿态由「长轴位置角 + 长短轴比 + 近侧朝向」反推（见
/// [`disk_axes`]），绘制时是一张躺在这个平面里的贴片，旋臂/核球/尘埃由
/// 着色器按盘面坐标现算。
#[derive(Clone, Copy)]
pub struct Galaxy {
    pub name: &'static str,
    pub en: &'static str,
    /// 检索用的拼音音节（小写、空格分词）
    pub py: &'static str,
    /// 中心距太阳的距离（光年）
    pub d_ly: f64,
    /// 形态分类（如 `SB(s)m`）
    pub kind: &'static str,
    /// 一句话说明
    pub note: &'static str,
    pub rgb: [u8; 3],
    pub pri: i32,
    x: f64,
    y: f64,
    z: f64,
    /// 盘面长轴半径（AU）
    radius_au: f64,
    pub shape: GalaxyShape,
    /// 棒的半长（以盘半径为单位；0 = 无棒）
    pub bar: f32,
    /// 盘面内的长轴单位向量（黄道系）
    pub axis_a: Vec3,
    /// 盘面内的短轴单位向量（黄道系）
    pub axis_b: Vec3,
    /// 沿短轴的缩放（椭圆星系 = 视短轴/长轴；薄盘 = 1，压扁靠倾角自己完成）
    pub axis_ratio: f64,
    /// 程序化图案的随机种子（0~1），同名星系每次启动长得一样
    pub seed: f32,
}

impl Galaxy {
    pub fn pos(&self) -> Vec3 {
        Vec3::new(self.x, self.y, self.z)
    }
    /// 中心距太阳距离（AU）
    pub fn dist_au(&self) -> f64 {
        self.d_ly * LY_AU
    }
    /// 盘面长轴半径（AU）。
    ///
    /// 河外星系由视直径长轴与距离反推：M31 视直径 3.17°、距离 254 万光年 →
    /// 半径约 7.0 万光年（直径 14 万光年），与文献的 15 万光年一致。
    pub fn radius_au(&self) -> f64 {
        self.radius_au
    }
    /// 盘面长轴半径（光年）
    pub fn radius_ly(&self) -> f64 {
        self.radius_au / LY_AU
    }
    /// 盘面法线（黄道系，单位向量）。目前只有测试用来核对盘面姿态。
    #[cfg(test)]
    pub fn normal(&self) -> Vec3 {
        self.axis_a.cross(self.axis_b).normalized()
    }
    /// 相机离开这张盘有多远：0 = 还在盘内，1 = 已经完全到了盘外。
    ///
    /// 银河系专用：相机在太阳系里时它是 0（银河系只在身后当背景），一旦拉远到
    /// 盘半径的 0.7 倍以外就开始显形，1.1 倍处完全显示为一张旋涡盘（太阳在 0.61R 处，仍算盘内）。
    pub fn exit_fade(&self, eye: Vec3) -> f32 {
        let d = (eye - self.pos()).length() / self.radius_au.max(1e-12);
        smooth01((d - 0.70) / 0.40)
    }
}

fn smooth01(t: f64) -> f32 {
    let t = t.clamp(0.0, 1.0);
    (t * t * (3.0 - 2.0 * t)) as f32
}

/// 程序化图案的随机种子：名字的字节和取模，同名星系每次启动长得一样。
fn name_seed(name: &str) -> f32 {
    (name.bytes().map(u32::from).sum::<u32>() % 997) as f32 / 997.0
}

/* ---- 盘面姿态 ---- */

/// 赤道坐标（J2000）下的视线方向与天球切平面：`(k, 北, 东)`，都是单位向量。
fn sky_basis(ra_h: f64, dec_deg: f64) -> (Vec3, Vec3, Vec3) {
    let (ra, dec) = (ra_h * 15.0 * PI / 180.0, dec_deg * PI / 180.0);
    let (sa, ca, sd, cd) = (ra.sin(), ra.cos(), dec.sin(), dec.cos());
    let k = Vec3::new(cd * ca, cd * sa, sd);
    let north = Vec3::new(-sd * ca, -sd * sa, cd);
    let east = Vec3::new(-sa, ca, 0.0);
    (k, north, east)
}

/// 赤道直角坐标 → 黄道直角坐标（绕 X 轴转一个黄赤交角；与 [`ra_dec_to_ecl`] 同一个旋转）。
fn eq_vec_to_ecl(v: Vec3) -> Vec3 {
    let (s, c) = OBLIQ.sin_cos();
    Vec3::new(v.x, v.y * c + v.z * s, -v.y * s + v.z * c)
}

/// 盘星系的姿态 → 盘面内的两条单位轴（黄道系）。
///
/// * `pa_deg`：长轴在天球上的位置角（自北向东，度）；
/// * `ratio`：视短轴 / 视长轴。薄盘的倾角就是 `acos(ratio)`，所以不必另外给；
/// * `near_sign`：哪半边离我们近（+1 = 位置角 +90° 那侧，−1 = 反一侧）。它决定
///   盘面朝哪边翻——近侧的盘面压在核球前面，远侧藏在后面。
///
/// 返回 `(a, b)`：a 沿长轴、b 沿短轴，都躺在盘面里。从太阳看过去，这张
/// `±a ±b` 的正方形正好投成观测到的椭圆。
fn disk_axes(ra_h: f64, dec_deg: f64, pa_deg: f64, ratio: f64, near_sign: f64) -> (Vec3, Vec3) {
    let (k, north, east) = sky_basis(ra_h, dec_deg);
    let (sp, cp) = pa_deg.to_radians().sin_cos();
    // 长轴投影方向；短轴（位置角 +90°）在天球上的方向
    let m = north * cp + east * sp;
    let p = north * (-sp) + east * cp;
    // 盘面法线：与视线夹角 = 倾角，偏向 `p`（或其反向）
    let incl = ratio.clamp(0.0, 1.0).acos();
    let (si, ci) = incl.sin_cos();
    let n = k * ci + p * (near_sign * si);
    // b：把 `p` 里垂直于法线的分量留下（它仍投影回 +p 方向），近侧朝向因此保持正确
    let mut b = p - n * p.dot(n);
    if b.length() < 1e-6 {
        // 正好侧视（b 的投影长度为 0）：随便取一条盘面内的轴即可
        b = n.cross(m);
    }
    (eq_vec_to_ecl(m), eq_vec_to_ecl(b.normalized()))
}

/// 已知法线的盘（银河系）：法线 = 银道北极方向，两条轴由一条参考方向张出来。
fn plane_axes(pole_ra_h: f64, pole_dec_deg: f64, ref_ra_h: f64, ref_dec_deg: f64) -> (Vec3, Vec3) {
    let (n_eq, _, _) = sky_basis(pole_ra_h, pole_dec_deg);
    let (k, _, _) = sky_basis(ref_ra_h, ref_dec_deg);
    let n = eq_vec_to_ecl(n_eq);
    let k = eq_vec_to_ecl(k);
    // a：太阳→银心方向落进盘面（就是 Sun–中心连线）
    let mut a = k - n * k.dot(n);
    if a.length() < 1e-6 {
        a = n.cross(Vec3::Z);
    }
    let a = a.normalized();
    (a, n.cross(a).normalized())
}

/// 正对视线的椭圆（椭圆星系/矮星系没有薄盘可翻）：长轴沿位置角，返回
/// `(a, b, 沿 b 的缩放)`，缩放 = 视短轴 / 视长轴。
fn billboard_axes(ra_h: f64, dec_deg: f64, pa_deg: f64, ratio: f64) -> (Vec3, Vec3, f64) {
    let (_, north, east) = sky_basis(ra_h, dec_deg);
    let (sp, cp) = pa_deg.to_radians().sin_cos();
    let a = north * cp + east * sp;
    let b = north * (-sp) + east * cp;
    (eq_vec_to_ecl(a), eq_vec_to_ecl(b), ratio.clamp(0.02, 1.0))
}

#[derive(Clone, Copy)]
pub struct Zone {
    pub name: &'static str,
    pub en: &'static str,
    /// 检索用的拼音音节（小写、空格分词，如 `huo xing`），首字母由它派生
    pub py: &'static str,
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
    pub en: &'static str,
    /// 检索用的拼音音节（小写、空格分词，如 `huo xing`），首字母由它派生
    pub py: &'static str,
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

/// 当前 unix 秒（业务层唯一时钟入口，roadmap A0.4）。
/// wasm32 上 `SystemTime::now()` 会直接 panic，浏览器侧走 `js_sys::Date`。
pub fn now_unix_s() -> f64 {
    #[cfg(target_arch = "wasm32")]
    {
        js_sys::Date::now() / 1000.0
    }
    #[cfg(not(target_arch = "wasm32"))]
    {
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_secs_f64())
            .unwrap_or(J2000_UNIX_S)
    }
}

/// 当前时刻距 J2000 的天数。业务层只在 [`World::new`] 取一次时钟，
/// 其余一律使用注入的 `days`（[`World::days`] / [`World::set_days`]），
/// 桌面与浏览器在同一 `days` 下必须逐项一致。
pub fn now_days() -> f64 {
    days_since_j2000(now_unix_s())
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
    /// 系外行星（绕其他恒星运行；可缺省）
    #[serde(default)]
    exoplanets: Vec<ExoPlanetJson>,
    galaxies: Vec<GalaxyJson>,
    /// 我们自己的星系：单独一条，不在「河外星系」清单里
    milky_way: GalaxyJson,
    zones: Vec<ZoneJson>,
    shells: Vec<ShellJson>,
    /// 小行星带的统计背景（可选：缺省则不画背景，只留具名小行星）
    belt: Option<BeltJson>,
}

#[derive(Deserialize)]
struct BeltJson {
    count: usize,
    a_min_au: f64,
    a_max_au: f64,
    e_mean: f64,
    e_max: f64,
    i_mean_deg: f64,
    i_max_deg: f64,
    a_peak_au: f64,
    a_width_au: f64,
    #[serde(default)]
    kirkwood: Vec<[f64; 2]>,
}

#[derive(Deserialize)]
struct BodyJson {
    id: String,
    name: String,
    /// 检索别名（可选；缺省时该条目只能靠类别排序被翻到，打字搜不到）
    #[serde(default)]
    en: Option<String>,
    #[serde(default)]
    py: Option<String>,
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
    /// 行星极轴（赤道坐标，RA 用**度**，IAU 口径）：环面法线由它定，`rings: true` 时必须成套给
    pole_ra_deg: Option<f64>,
    pole_dec_deg: Option<f64>,
    /// 环系内外缘（km，到行星中心）
    ring_in_km: Option<f64>,
    ring_out_km: Option<f64>,
    /// 环带：[内半径, 外半径, 不透明度]
    #[serde(default)]
    ring_bands: Vec<[f64; 3]>,
}

#[derive(Deserialize)]
struct MoonJson {
    name: String,
    #[serde(default)]
    en: Option<String>,
    #[serde(default)]
    py: Option<String>,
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
    #[serde(default)]
    en: Option<String>,
    #[serde(default)]
    py: Option<String>,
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
    #[serde(default)]
    en: Option<String>,
    #[serde(default)]
    py: Option<String>,
    d_ly: f64,
    ra_h: f64,
    dec_deg: f64,
    rgb: Rgb,
    pri: i32,
    far: bool,
    /// 行星系统一句话说明（可选）
    #[serde(default)]
    note: String,
}

#[derive(Deserialize)]
struct ExoPlanetJson {
    name: String,
    /// 母恒星的 `name`（必须能在 `stars` 里找到）
    parent: String,
    #[serde(default)]
    en: Option<String>,
    #[serde(default)]
    py: Option<String>,
    /// 半长轴（AU，到母星）
    a_au: f64,
    /// 半径（km）
    rkm: f64,
    /// 质量（地球质量，可选，仅元数据）
    #[serde(default)]
    mass_me: f64,
    /// 公转周期（天，可选，仅元数据）
    #[serde(default)]
    period_d: f64,
    /// 是否位于宜居带
    #[serde(default)]
    hz: bool,
    #[serde(default)]
    note: String,
    rgb: Rgb,
    pri: i32,
    /// 局部轨道要素（相对母星；缺省整组时退回正圆、示意取向）
    ecc: Option<f64>,
    incl_deg: Option<f64>,
    node_deg: Option<f64>,
    argp_deg: Option<f64>,
    m0_deg: Option<f64>,
}

#[derive(Deserialize)]
struct GalaxyJson {
    name: String,
    #[serde(default)]
    en: Option<String>,
    #[serde(default)]
    py: Option<String>,
    /// 中心距太阳的距离（光年）
    d_ly: f64,
    ra_h: f64,
    dec_deg: f64,
    /// 视直径长轴 / 短轴（度）。银河系不给：她在我们脚下，没有"视直径"可言。
    major_deg: Option<f64>,
    minor_deg: Option<f64>,
    /// 银河系专用：盘半径（光年）
    radius_ly: Option<f64>,
    /// 银河系专用：银道北极的赤经赤纬（盘面法线）
    pole_ra_h: Option<f64>,
    pole_dec_deg: Option<f64>,
    /// 外观类型（旋臂 / 麦哲伦型 / 椭圆 / 矮星系）
    #[serde(default = "default_shape")]
    shape: GalaxyShape,
    /// 长轴在天球上的位置角（自北向东，度）
    #[serde(default)]
    pa_deg: f64,
    /// 哪半边离我们近：+1 = 位置角 +90° 一侧，−1 = 反一侧
    #[serde(default = "default_near")]
    near_sign: f64,
    /// 棒的半长（盘半径为单位；缺省无棒）
    #[serde(default)]
    bar: f64,
    #[serde(default)]
    kind: String,
    #[serde(default)]
    note: String,
    rgb: Rgb,
    pri: i32,
}

fn default_shape() -> GalaxyShape {
    GalaxyShape::Spiral
}

fn default_near() -> f64 {
    1.0
}

#[derive(Deserialize)]
struct ZoneJson {
    name: String,
    #[serde(default)]
    en: Option<String>,
    #[serde(default)]
    py: Option<String>,
    r0_au: f64,
    r1_au: f64,
    rgb: Rgb,
    alpha: u8,
}

#[derive(Deserialize)]
struct ShellJson {
    name: String,
    #[serde(default)]
    en: Option<String>,
    #[serde(default)]
    py: Option<String>,
    r_au: f64,
    rgb: Rgb,
}

/// 解析后的天体表（进程内只装载一次）。
struct Tables {
    bodies: Vec<Body>,
    moons: Vec<Moon>,
    probes: Vec<Probe>,
    stars: Vec<Star>,
    exoplanets: Vec<ExoPlanet>,
    galaxies: Vec<Galaxy>,
    milky_way: Galaxy,
    zones: Vec<Zone>,
    shells: Vec<Shell>,
    belt: Vec<BeltPoint>,
    /// 生成参数留档；只有测试通过 [`belt_params`] 读，bin 构建下不读
    #[cfg_attr(not(test), allow(dead_code))]
    belt_params: BeltParams,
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

/* ============================ 行星环 ============================ */

/// 极轴（赤道坐标 RA/Dec，单位**度**，IAU 行星极轴口径）→ 黄道系单位法线。
///
/// 注意与恒星/星系的 `sky_basis(ra_h, …)` 不同：行星极轴的 IAU 值是度，不是小时。
fn pole_normal(pole_ra_deg: f64, pole_dec_deg: f64) -> Vec3 {
    let (ra, dec) = (pole_ra_deg.to_radians(), pole_dec_deg.to_radians());
    let (sa, ca, sd, cd) = (ra.sin(), ra.cos(), dec.sin(), dec.cos());
    eq_vec_to_ecl(Vec3::new(cd * ca, cd * sa, sd)).normalized()
}

/// 由 `rings: true` 的那几条数据建环系。缺极轴或内外缘即数据错误，直接 panic
/// （带天体名），不让环悄悄消失。
/// 环带必须落在内外缘之间且内外有序——这几条也是 `rings_are_real` 测试的断言点。
fn build_ring(b: &BodyJson) -> Option<Ring> {
    if !b.rings.unwrap_or(false) {
        return None;
    }
    let (pr, pd) = match (b.pole_ra_deg, b.pole_dec_deg) {
        (Some(pr), Some(pd)) => (pr, pd),
        _ => panic!("{}: rings=true 但缺 pole_ra_deg / pole_dec_deg", b.name),
    };
    let r_in = b
        .ring_in_km
        .unwrap_or_else(|| panic!("{}: rings=true 但缺 ring_in_km", b.name));
    let r_out = b
        .ring_out_km
        .unwrap_or_else(|| panic!("{}: rings=true 但缺 ring_out_km", b.name));
    assert!(
        r_in > 0.0 && r_out > r_in,
        "{}: 环系内外缘不成立 {r_in}..{r_out} km",
        b.name
    );

    let n = pole_normal(pr, pd);
    // 环面内任意一条正交基：先挑一条与法线不平行参考轴，再叉出来
    let mut a = n.cross(Vec3::Z);
    if a.length() < 1e-6 {
        a = n.cross(Vec3::X);
    }
    let a = a.normalized();
    let axis_b = n.cross(a).normalized();

    let bands: Vec<RingBand> = if b.ring_bands.is_empty() {
        // 只给内外缘：当作一整条均匀环
        vec![RingBand {
            r0_km: r_in,
            r1_km: r_out,
            opacity: 0.45,
        }]
    } else {
        b.ring_bands
            .iter()
            .map(|&[r0, r1, op]| {
                assert!(
                    r0 >= r_in - 1.0 && r1 <= r_out + 1.0 && r1 > r0,
                    "{}: 环带 {r0}..{r1} km 越出环系 {r_in}..{r_out}",
                    b.name
                );
                RingBand {
                    r0_km: r0,
                    r1_km: r1,
                    opacity: op.clamp(0.0, 1.0) as f32,
                }
            })
            .collect()
    };

    Some(Ring {
        r_in_km: r_in,
        r_out_km: r_out,
        bands: Box::leak(bands.into_boxed_slice()),
        axis_a: a,
        axis_b,
    })
}

/* ============================ 小行星带 ============================ */

/// 小行星带的一粒背景：日心黄道坐标（AU）+ 亮度权重（0.4~1）+ 半长轴。
///
/// `a_au` 不参与几何（位置已按开普勒椭圆解算），只用来让远处（日距大、受光弱）的
/// 颗粒略暗一点——太阳辐照按 1/a² 掉，取平方根压平动态范围。
#[derive(Clone, Copy)]
pub struct BeltPoint {
    pub pos: Vec3,
    pub brightness: f32,
    pub a_au: f32,
}

/// 生成参数（全部来自 `data/world.json` 的 `belt` 段）。
#[derive(Clone, Copy, Debug)]
pub struct BeltParams {
    pub count: usize,
    pub a_min_au: f64,
    pub a_max_au: f64,
    pub e_mean: f64,
    pub e_max: f64,
    pub i_mean_deg: f64,
    pub i_max_deg: f64,
    pub a_peak_au: f64,
    pub a_width_au: f64,
    /// 柯克伍德空隙：(中心日距, 半宽)
    pub kirkwood: &'static [(f64, f64)],
}

impl BeltParams {
    /// 径向数密度：高斯峰 × 各条空隙的凹陷。`a` 越靠近共振中心越稀。
    pub fn density(&self, a: f64) -> f64 {
        if a < self.a_min_au || a > self.a_max_au {
            return 0.0;
        }
        let z = (a - self.a_peak_au) / self.a_width_au;
        let mut d = (-0.5 * z * z).exp();
        for &(center, half) in self.kirkwood {
            let t = (a - center) / half;
            d *= 1.0 - 0.92 * (-0.5 * t * t).exp();
        }
        d
    }

    /// 径向累计分布表：**构造一次**，4 万次采样共用（否则每粒都要重算 512 段积分）。
    fn cdf(&self) -> BeltCdf {
        const N: usize = 512;
        let (lo, hi) = (self.a_min_au, self.a_max_au);
        let step = (hi - lo) / N as f64;
        let mut cum = vec![0.0f64; N + 1];
        for i in 0..N {
            let a0 = lo + step * i as f64;
            let a1 = a0 + step;
            cum[i + 1] = cum[i] + 0.5 * (self.density(a0) + self.density(a1)) * step;
        }
        BeltCdf { lo, step, cum }
    }
}

/// 径向累计分布（反函数采样用）。
struct BeltCdf {
    lo: f64,
    step: f64,
    cum: Vec<f64>,
}

impl BeltCdf {
    /// 反函数采样：给一个 `u ∈ [0,1]`，二分出对应的日距。
    /// 这样空隙/峰值是真实形状，而不是"拒绝采样"碰运气。
    fn sample(&self, u: f64) -> f64 {
        let n = self.cum.len() - 1;
        let total = self.cum[n];
        if total <= 0.0 {
            return self.lo + 0.5 * self.step * n as f64;
        }
        let target = u.clamp(0.0, 1.0) * total;
        let (mut l, mut r) = (0usize, n);
        while r - l > 1 {
            let m = (l + r) / 2;
            if self.cum[m] <= target {
                l = m;
            } else {
                r = m;
            }
        }
        let seg = self.cum[r] - self.cum[l];
        let frac = if seg > 0.0 {
            (target - self.cum[l]) / seg
        } else {
            0.5
        };
        self.lo + self.step * (l as f64 + frac)
    }
}

/// 确定性伪随机（xorshift64*）：同一个种子每次启动给出同一片小行星带，
/// 截图/测试可比对；也不必为了 4 万个点引入 rand 依赖。
struct Rng(u64);

impl Rng {
    fn new(seed: u64) -> Self {
        Self(seed | 1)
    }

    fn next_u64(&mut self) -> u64 {
        let mut x = self.0;
        x ^= x >> 12;
        x ^= x << 25;
        x ^= x >> 27;
        self.0 = x;
        x.wrapping_mul(0x2545_F491_4F6C_DD1D)
    }

    fn unit(&mut self) -> f64 {
        (self.next_u64() >> 11) as f64 / (1u64 << 53) as f64
    }

    fn range(&mut self, a: f64, b: f64) -> f64 {
        a + (b - a) * self.unit()
    }
}

/// 按真实分布撒点：日距走累计密度（含柯克伍德空隙），偏心率与倾角走瑞利分布，
/// 再按开普勒椭圆把 `(a, e, i, ν, ω, Ω)` 变成黄道坐标。
///
/// 这是**统计背景**：单颗小行星的相位、升交点都是随机抽样，但径向密度、
/// 空隙位置、e/i 的量级都取自观测（主带 e 中位数 0.14，i 中位数 ~9.5°）。
fn build_belt(p: &BeltParams) -> Vec<BeltPoint> {
    let mut rng = Rng::new(0x4D45_5445_4F52_2026);
    let cdf = p.cdf();
    let mut out = Vec::with_capacity(p.count);
    let e_scale = p.e_mean.max(1e-6);
    let i_scale = p.i_mean_deg.to_radians().max(1e-6);
    for _ in 0..p.count {
        let a = cdf.sample(rng.unit());
        // 瑞利分布：e = sigma*sqrt(-2 ln u)，截到 e_max
        let e = (e_scale * (-2.0 * rng.unit().max(1e-12).ln()).sqrt()).min(p.e_max);
        let i =
            (i_scale * (-2.0 * rng.unit().max(1e-12).ln()).sqrt()).min(p.i_max_deg.to_radians());
        let node = rng.range(0.0, TAU);
        let argp = rng.range(0.0, TAU);
        let nu = rng.range(0.0, TAU);
        // 轨道平面内的位置（近点角 ν）
        let r = a * (1.0 - e * e) / (1.0 + e * nu.cos());
        let (u, v) = (r * nu.cos(), r * nu.sin());
        // 近点幅角 → 升交点 → 倾角 的三次旋转（`sin_cos()` 返回的是 (sin, cos)）
        let (sw, cw) = argp.sin_cos();
        let (sn, cn) = node.sin_cos();
        let (si, ci) = i.sin_cos();
        let (xp, yp) = (u * cw - v * sw, u * sw + v * cw);
        let pos = Vec3::new(xp * cn - yp * ci * sn, xp * sn + yp * ci * cn, yp * si);
        // 亮度：小行星反照率差异很大，按 0.4~1.0 抖动，让带子有颗粒感
        out.push(BeltPoint {
            pos,
            brightness: rng.range(0.4, 1.0) as f32,
            a_au: a as f32,
        });
    }
    out
}

/// 小行星带的生成参数（测试断言用）。
#[cfg(test)]
pub fn belt_params() -> BeltParams {
    TABLES.belt_params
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

/// 一条星系数据 → 运行时结构：位置、半径、盘面姿态都在这里定下来。
fn build_galaxy(g: GalaxyJson) -> Galaxy {
    let dist_au = g.d_ly * LY_AU;
    let (x, y, z) = dir_to_ecl_pos(g.ra_h, g.dec_deg, dist_au);
    let (radius_au, axis_a, axis_b, axis_ratio);
    if let (Some(pr), Some(pd)) = (g.pole_ra_h, g.pole_dec_deg) {
        // 银河系：盘面由银道北极定，太阳就在盘内
        radius_au = g.radius_ly.unwrap_or(43_700.0) * LY_AU;
        let (a, b) = plane_axes(pr, pd, g.ra_h, g.dec_deg);
        axis_a = a;
        axis_b = b;
        axis_ratio = 1.0;
    } else {
        let major = g
            .major_deg
            .filter(|v| v.is_finite() && *v > 0.0)
            .unwrap_or(1.0);
        let minor = g
            .minor_deg
            .filter(|v| v.is_finite() && *v > 0.0)
            .unwrap_or(major);
        radius_au = dist_au * (major.to_radians() * 0.5).tan();
        let ratio = (minor / major).clamp(0.02, 1.0);
        match g.shape {
            // 薄盘：压扁靠倾角自己完成，贴片在盘面里是正方形
            GalaxyShape::Spiral | GalaxyShape::Magellanic => {
                let (a, b) = disk_axes(g.ra_h, g.dec_deg, g.pa_deg, ratio, g.near_sign);
                axis_a = a;
                axis_b = b;
                axis_ratio = 1.0;
            }
            // 椭圆/矮星系：没有可翻的薄盘，直接摆一个对应轴比的椭圆
            GalaxyShape::Elliptical | GalaxyShape::Dwarf => {
                let (a, b, q) = billboard_axes(g.ra_h, g.dec_deg, g.pa_deg, ratio);
                axis_a = a;
                axis_b = b;
                axis_ratio = q;
            }
        }
    }
    let seed = name_seed(&g.name);
    Galaxy {
        name: leak(g.name),
        en: leak(g.en.unwrap_or_default()),
        py: leak(g.py.unwrap_or_default()),
        d_ly: g.d_ly,
        kind: leak(g.kind),
        note: leak(g.note),
        rgb: g.rgb,
        pri: g.pri,
        x,
        y,
        z,
        radius_au,
        shape: g.shape,
        bar: if g.bar.is_finite() {
            g.bar.clamp(0.0, 0.8) as f32
        } else {
            0.0
        },
        axis_a,
        axis_b,
        axis_ratio,
        seed,
    }
}

/// 解压内嵌数据并构建天体表。打包期已校验 JSON 语法，
/// 这里解析失败属程序/数据缺陷，直接 panic（进 crash.log）。
///
/// 时变位置（有轨道的 bodies / moons / probes / exoplanets）**不在这烘焙**，
/// 占位为零、由 [`reposition`] 按注入的 `days` 求解（roadmap A0.4）：
/// 时间不再藏在装载期，同一 `days` 桌面/浏览器逐项一致。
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
        .map(|b| {
            let elem = body_elements(&b);
            let ring = build_ring(&b);
            // 有轨道：位置时变，留给 reposition；无轨道：静态定位烘一次
            let pos = if elem.is_some() {
                Vec3::ZERO
            } else {
                let l = b.lon_deg.to_radians();
                Vec3::new(b.dist_au * l.cos(), -b.dist_au * l.sin(), 0.0)
            };
            Body {
                id: leak(b.id),
                name: leak(b.name),
                en: leak(b.en.unwrap_or_default()),
                py: leak(b.py.unwrap_or_default()),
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
                ring,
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

    let moons = raw
        .moons
        .into_iter()
        .map(|m| {
            let a = m.a_au;
            let el = Elements {
                a,
                ecc: opt_f64(m.ecc, 0.0).clamp(0.0, 0.9),
                incl_deg: opt_f64(m.incl_deg, 0.0),
                node_deg: opt_f64(m.node_deg, 0.0),
                argp_deg: opt_f64(m.argp_deg, 0.0),
                m0_deg: opt_f64(m.m0_deg, m.ang_deg),
            };
            let period_d = opt_f64(m.period_d, 0.0);
            Moon {
                name: leak(m.name),
                en: leak(m.en.unwrap_or_default()),
                py: leak(m.py.unwrap_or_default()),
                parent: leak(m.parent),
                a,
                rkm: m.rkm,
                rgb: m.rgb,
                // 时变：reposition 按 days 求解（母星新位置 + 相对位置）
                x: 0.0,
                y: 0.0,
                z: 0.0,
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
                // 绕日探测器：时变，reposition 按 days 求解（含 dist = |pos|）
                Some(_) => (0.0, 0.0, 0.0, 0.0),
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
                en: leak(p.en.unwrap_or_default()),
                py: leak(p.py.unwrap_or_default()),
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

    let stars: Vec<Star> = raw
        .stars
        .into_iter()
        .map(|s| {
            let dist_au = s.d_ly * LY_AU;
            let (x, y, z) = dir_to_ecl_pos(s.ra_h, s.dec_deg, dist_au);
            let (_, lat) = ra_dec_to_ecl(s.ra_h, s.dec_deg);
            Star {
                name: leak(s.name),
                en: leak(s.en.unwrap_or_default()),
                py: leak(s.py.unwrap_or_default()),
                d_ly: s.d_ly,
                rgb: s.rgb,
                pri: s.pri,
                far: s.far,
                note: leak(s.note),
                x,
                y,
                z,
                lat_deg: lat.to_degrees(),
            }
        })
        .collect();

    // 系外行星：位置 = 母星位置 + 局部轨道偏移（母星必须在 stars 里注册过）
    let exoplanets = raw
        .exoplanets
        .into_iter()
        .map(|p| {
            let parent = stars
                .iter()
                .find(|s| s.name == p.parent)
                .unwrap_or_else(|| {
                    panic!("系外行星「{}」的母星「{}」不在 stars 里", p.name, p.parent)
                });
            let a = p.a_au;
            let el = Elements {
                a,
                ecc: opt_f64(p.ecc, 0.0).clamp(0.0, 0.9),
                incl_deg: opt_f64(p.incl_deg, 0.0),
                node_deg: opt_f64(p.node_deg, 0.0),
                argp_deg: opt_f64(p.argp_deg, 0.0),
                // 相位只是让同系统行星错开，没有观测约束；缺省按名字哈希撒开
                m0_deg: opt_f64(p.m0_deg, name_hash_deg(&p.name)),
            };
            // 母星静止：parent_pos 装载期烘一次；自身位置时变，留给 reposition
            let parent_pos = parent.pos();
            ExoPlanet {
                name: leak(p.name),
                en: leak(p.en.unwrap_or_default()),
                py: leak(p.py.unwrap_or_default()),
                parent: leak(p.parent),
                parent_pos,
                parent_ly: parent.d_ly,
                a,
                rkm: p.rkm,
                mass_me: p.mass_me,
                period_d: p.period_d,
                hz: p.hz,
                note: leak(p.note),
                rgb: p.rgb,
                pri: p.pri,
                // 时变：reposition 按 days 求解（parent_pos + 局部轨道偏移）
                x: 0.0,
                y: 0.0,
                z: 0.0,
                elem: Some(el),
            }
        })
        .collect();

    let galaxies: Vec<Galaxy> = raw.galaxies.into_iter().map(build_galaxy).collect();
    let milky_way = build_galaxy(raw.milky_way);

    let zones = raw
        .zones
        .into_iter()
        .map(|z| Zone {
            name: leak(z.name),
            en: leak(z.en.unwrap_or_default()),
            py: leak(z.py.unwrap_or_default()),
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
            en: leak(s.en.unwrap_or_default()),
            py: leak(s.py.unwrap_or_default()),
            r: s.r_au,
            rgb: s.rgb,
        })
        .collect();

    // 小行星带背景：参数缺失时留空（只画具名小行星）
    let belt_params = match &raw.belt {
        Some(b) => {
            assert!(
                b.a_max_au > b.a_min_au && b.count > 0,
                "belt: 日距范围或点数不成立"
            );
            BeltParams {
                count: b.count,
                a_min_au: b.a_min_au,
                a_max_au: b.a_max_au,
                e_mean: b.e_mean,
                e_max: b.e_max,
                i_mean_deg: b.i_mean_deg,
                i_max_deg: b.i_max_deg,
                a_peak_au: b.a_peak_au,
                a_width_au: b.a_width_au,
                kirkwood: Box::leak(
                    b.kirkwood
                        .iter()
                        .map(|&[c, w]| (c, w))
                        .collect::<Vec<_>>()
                        .into_boxed_slice(),
                ),
            }
        }
        None => BeltParams {
            count: 0,
            a_min_au: 2.06,
            a_max_au: 3.28,
            e_mean: 0.14,
            e_max: 0.35,
            i_mean_deg: 9.5,
            i_max_deg: 30.0,
            a_peak_au: 2.75,
            a_width_au: 0.42,
            kirkwood: &[],
        },
    };
    let belt = build_belt(&belt_params);

    Tables {
        bodies,
        moons,
        probes,
        stars,
        exoplanets,
        galaxies,
        milky_way,
        zones,
        shells,
        belt,
        belt_params,
    }
}

/// 按 `days` 重算全部时变位置（roadmap A0.4 的位置求解唯一入口）：
/// - bodies：有轨道的取 `elem.position_at(days)`（太阳无轨道、天然跳过）
/// - moons：母星**新**位置 + 相对轨道偏移
/// - probes：绕日探测器位置与 `dist = |pos|`（星际探测器无轨道、静态）
/// - exoplanets：`parent_pos`（母星静止不变）+ 相对轨道偏移
fn reposition(
    bodies: &mut [Body],
    moons: &mut [Moon],
    probes: &mut [Probe],
    exoplanets: &mut [ExoPlanet],
    days: f64,
) {
    for b in bodies.iter_mut() {
        let Some(e) = b.elem else { continue };
        let p = e.position_at(days);
        b.x = p.x;
        b.y = p.y;
        b.z = p.z;
    }
    let parent_pos = |id: &str| -> Vec3 {
        bodies
            .iter()
            .find(|b| b.id == id)
            .map(|b| b.pos())
            .unwrap_or(Vec3::ZERO)
    };
    for m in moons.iter_mut() {
        let Some(e) = m.elem else { continue };
        let p = parent_pos(m.parent);
        let rel = e.position_at(days);
        m.x = p.x + rel.x;
        m.y = p.y + rel.y;
        m.z = p.z + rel.z;
    }
    for pr in probes.iter_mut() {
        let Some(e) = pr.elem else { continue };
        let p = e.position_at(days);
        pr.x = p.x;
        pr.y = p.y;
        pr.z = p.z;
        pr.dist = p.length();
    }
    for x in exoplanets.iter_mut() {
        let Some(e) = x.elem else { continue };
        let rel = e.position_at(days);
        x.x = x.parent_pos.x + rel.x;
        x.y = x.parent_pos.y + rel.y;
        x.z = x.parent_pos.z + rel.z;
    }
}

/// 由名字派生的确定性角度（0~360°）：给缺省轨道相位用，保证每次启动布局一致。
fn name_hash_deg(name: &str) -> f64 {
    let mut h: u64 = 0xcbf2_9ce4_8422_2325;
    for b in name.as_bytes() {
        h ^= u64::from(*b);
        h = h.wrapping_mul(0x0000_0100_0000_01b3);
    }
    (h % 360_000) as f64 / 1000.0
}

pub struct World {
    /// 全部 `pos` 对应的时刻（距 J2000 天数）——位置缓存键（roadmap A0.4）。
    /// 深链 `t=` / 时间轴拖动都通过 [`World::set_days`] 切换。
    pub days: f64,
    pub bodies: Vec<Body>,
    pub moons: Vec<Moon>,
    pub probes: Vec<Probe>,
    pub stars: Vec<Star>,
    /// 系外行星：绕其他恒星运行，位置为世界坐标
    pub exoplanets: Vec<ExoPlanet>,
    /// 河外星系（本星系群），尺度在十万到百万光年量级
    pub galaxies: Vec<Galaxy>,
    /// 银河系：中心在银心（距太阳 26,670 光年），太阳在盘内
    pub milky_way: Galaxy,
    /// 小行星带的统计背景（4 万粒），只有位置与亮度——不参与命中与读数
    pub belt: Vec<BeltPoint>,
}

impl Default for World {
    fn default() -> Self {
        Self::new()
    }
}

impl World {
    /// 以「现在」建世界。业务层唯一允许读时钟的地方，其余用注入的 `days`。
    pub fn new() -> Self {
        Self::with_days(now_days())
    }

    /// 以给定时刻建世界：同一 `days` 下位置确定，桌面/浏览器逐项一致。
    pub fn with_days(days: f64) -> Self {
        let t = &*TABLES;
        let mut bodies = t.bodies.clone();
        let mut moons = t.moons.clone();
        let mut probes = t.probes.clone();
        let mut exoplanets = t.exoplanets.clone();
        reposition(&mut bodies, &mut moons, &mut probes, &mut exoplanets, days);
        Self {
            days,
            bodies,
            moons,
            probes,
            stars: t.stars.clone(),
            exoplanets,
            galaxies: t.galaxies.clone(),
            milky_way: t.milky_way,
            belt: t.belt.clone(),
        }
    }

    /// 切换时刻：重算 bodies/moons/probes/exoplanets 的位置。
    /// `days` 未变则原样不动（缓存键语义）。
    pub fn set_days(&mut self, days: f64) {
        if days == self.days {
            return;
        }
        reposition(
            &mut self.bodies,
            &mut self.moons,
            &mut self.probes,
            &mut self.exoplanets,
            days,
        );
        self.days = days;
    }

    pub fn body(&self, id: &str) -> &Body {
        self.bodies
            .iter()
            .find(|b| b.id == id)
            .expect("unknown body id")
    }

    /// 有行星的恒星跳转取景半径（AU）：外圈行星轨道 × 1.35；
    /// 无行星的恒星按 1 R☉（[`STAR_RADIUS_AU`]），贴脸看才有实体。
    ///
    /// 超宽轨道伴侣（最外圈 > [`SYSTEM_FRAME_CAP_AU`]）不当取景依据：
    /// 罗斯 458 这类单颗伴星远在 1000 AU 外，按外圈取景会把恒星缩成一个点、画面全空；
    /// 此时单星退回恒星特写，多星改用次远轨道看内圈——宽伴星留作平移发现。
    /// 取景半径同时封顶 [`SYSTEM_FRAME_CAP_AU`]，再大的空轨道也不配撑爆视野。
    pub fn system_radius_au(&self, star_name: &str) -> f64 {
        let mut orbits: Vec<f64> = self
            .exoplanets
            .iter()
            .filter(|p| p.parent == star_name)
            .map(|p| p.a)
            .collect();
        orbits.sort_by(|a, b| b.partial_cmp(a).unwrap_or(std::cmp::Ordering::Equal));
        // 1.35 倍留边只给「真的有轨道」的情况；恒星特写本身不再放大
        match orbits.as_slice() {
            [] => STAR_RADIUS_AU,
            [only] => {
                if *only > SYSTEM_FRAME_CAP_AU {
                    STAR_RADIUS_AU
                } else {
                    (*only * 1.35).clamp(STAR_RADIUS_AU, SYSTEM_FRAME_CAP_AU)
                }
            }
            [outer, second, ..] => {
                let basis = if *outer > SYSTEM_FRAME_CAP_AU {
                    *second
                } else {
                    *outer
                };
                (basis * 1.35).clamp(STAR_RADIUS_AU, SYSTEM_FRAME_CAP_AU)
            }
        }
    }
}

/* ============================ 悬停卡片 ============================ */

/// 打包时压缩嵌入的人工描述（源文件 `data/cards.json`，由 build.rs 生成）。
const CARDS_JSON_GZ: &[u8] = include_bytes!(concat!(env!("OUT_DIR"), "/cards.json.gz"));

#[derive(Deserialize)]
struct CardJson {
    name: String,
    #[serde(default)]
    kind: String,
    #[serde(default)]
    facts: Vec<(String, String)>,
    #[serde(default)]
    summary: String,
}

#[derive(Deserialize)]
struct CardsJson {
    cards: Vec<CardJson>,
}

/// 人工撰写的卡片正文（按天体名索引；没写的由 [`World::card`] 自动生成）。
pub struct Card {
    pub kind: &'static str,
    /// (参数名, 值) 两列
    pub facts: &'static [(&'static str, &'static str)],
    pub summary: &'static str,
}

static CARDS: LazyLock<Vec<(&'static str, Card)>> = LazyLock::new(load_cards);

fn load_cards() -> Vec<(&'static str, Card)> {
    use std::io::Read;

    let mut json = String::new();
    flate2::read::GzDecoder::new(CARDS_JSON_GZ)
        .read_to_string(&mut json)
        .expect("解压内嵌 cards.json.gz 失败");
    let raw: CardsJson = serde_json::from_str(&json).expect("解析内嵌 cards.json 失败");
    raw.cards
        .into_iter()
        .map(|c| {
            let facts: Vec<(&'static str, &'static str)> = c
                .facts
                .into_iter()
                .map(|(k, v)| (leak(k), leak(v)))
                .collect();
            (
                leak(c.name),
                Card {
                    kind: leak(c.kind),
                    facts: Box::leak(facts.into_boxed_slice()),
                    summary: leak(c.summary),
                },
            )
        })
        .collect()
}

/// 人工卡片（没写返回 None）。
pub fn curated_card(name: &str) -> Option<&'static Card> {
    CARDS.iter().find(|(n, _)| *n == name).map(|(_, c)| c)
}

/// 全部人工卡片：测试用核对「名字都真实存在」「正文不为空」。
pub fn curated_cards() -> impl Iterator<Item = (&'static str, &'static Card)> {
    CARDS.iter().map(|(n, c)| (*n, c))
}

/// 一张可直接上屏的卡片：人工描述优先，缺省按真实数据自动拼。
#[derive(Clone, Debug)]
pub struct CardView {
    pub name: String,
    pub kind: String,
    pub facts: Vec<(String, String)>,
    pub summary: String,
}

/// 「1 AU 相当于多少个该天体直径」——太阳/行星尺度的直观标尺。
fn au_per_diameter(rkm: f64, name: &str) -> String {
    let n = AU_KM / (2.0 * rkm);
    let num = if n >= 1000.0 {
        group_thousands(n.round() as u64)
    } else if n >= 10.0 {
        format!("{n:.1}")
    } else {
        format!("{n:.2}")
    };
    format!("{num} 个{name}直径")
}

impl World {
    /// 悬停卡片：按天体名取。人工卡片优先；目录里没写描述的小星、
    /// 系外行星按当前真实数据自动拼一张，保证「每个星体都点得开」。
    pub fn card(&self, name: &str) -> Option<CardView> {
        if let Some(c) = curated_card(name) {
            let mut facts: Vec<(String, String)> = c
                .facts
                .iter()
                .map(|(k, v)| ((*k).to_string(), (*v).to_string()))
                .collect();
            // 太阳/行星/矮行星/小行星统一补一条 AU 标尺，数值一律按真实半径现算
            if let Some(b) = self.bodies.iter().find(|b| b.name == name)
                && b.rkm > 0.0
            {
                facts.push(("1 AU".to_string(), au_per_diameter(b.rkm, b.name)));
            }
            return Some(CardView {
                name: name.to_string(),
                kind: c.kind.to_string(),
                facts,
                summary: c.summary.to_string(),
            });
        }
        self.auto_card(name)
    }

    /// 没写人工描述的条目：半径、轨道、周期、距离全部来自 `data/world.json`。
    fn auto_card(&self, name: &str) -> Option<CardView> {
        let diameter = |rkm: f64| format!("{} km", group_thousands((rkm * 2.0).round() as u64));
        // 周期用 fmt_light 走同一套分级：<1 天给小时、>1 年给年
        let period = |days: f64| fmt_light(days * 86_400.0);
        let view = |kind: String, facts: Vec<(String, String)>| CardView {
            name: name.to_string(),
            kind,
            facts,
            summary: String::new(),
        };

        if let Some(b) = self.bodies.iter().find(|b| b.name == name) {
            let kind = match b.cat {
                Cat::Star => "恒星",
                Cat::Planet => "行星",
                Cat::Dwarf => "矮行星",
                Cat::Asteroid => "小行星",
            };
            let mut facts = Vec::new();
            if b.dist > 0.0 {
                facts.push(("距日".to_string(), fmt_dist(b.dist)));
            }
            facts.push(("直径".to_string(), diameter(b.rkm)));
            if let Some(e) = b.elem {
                facts.push(("公转".to_string(), period(e.period_days())));
            }
            if b.rot_h != 0.0 {
                facts.push(("自转".to_string(), fmt_light(b.rot_h.abs() * 3600.0)));
            }
            if b.tilt_deg.abs() > 0.01 {
                facts.push(("轴倾角".to_string(), format!("{:.1}°", b.tilt_deg)));
            }
            if b.ring.is_some() {
                facts.push(("环系".to_string(), "有".to_string()));
            }
            facts.push(("1 AU".to_string(), au_per_diameter(b.rkm, b.name)));
            return Some(view(kind.to_string(), facts));
        }

        if let Some(m) = self.moons.iter().find(|m| m.name == name) {
            let parent = self
                .bodies
                .iter()
                .find(|b| b.id == m.parent)
                .map_or("", |b| b.name);
            let mut facts = vec![
                ("母星".to_string(), parent.to_string()),
                ("直径".to_string(), diameter(m.rkm)),
                ("轨道半径".to_string(), fmt_dist(m.a)),
                ("公转".to_string(), period(m.period_d)),
            ];
            if m.tidal_lock {
                facts.push(("潮汐锁定".to_string(), "是，永远同一面朝向母星".to_string()));
            }
            return Some(view(format!("卫星 · 绕{parent}运行"), facts));
        }

        if let Some(p) = self.probes.iter().find(|p| p.name == name) {
            let mut facts = vec![("距日".to_string(), fmt_dist(p.dist))];
            if !p.note.is_empty() {
                facts.push(("备注".to_string(), p.note.to_string()));
            }
            return Some(view("探测器".to_string(), facts));
        }

        if let Some(s) = self.stars.iter().find(|s| s.name == name) {
            let mut facts = vec![(
                "距离".to_string(),
                format!("{} 光年（{}）", s.d_ly, fmt_dist(s.dist_au())),
            )];
            if s.lat_deg.abs() > 0.5 {
                facts.push(("黄纬".to_string(), format!("{:.1}°", s.lat_deg)));
            }
            if !s.note.is_empty() {
                facts.push(("行星系统".to_string(), s.note.to_string()));
            }
            return Some(view("恒星".to_string(), facts));
        }

        if let Some(x) = self.exoplanets.iter().find(|x| x.name == name) {
            let mut facts = vec![
                ("母星".to_string(), x.parent.to_string()),
                ("轨道半长轴".to_string(), fmt_dist(x.a)),
            ];
            if x.period_d > 0.0 {
                facts.push(("公转".to_string(), period(x.period_d)));
            }
            if x.mass_me > 0.0 {
                facts.push(("质量".to_string(), format!("{:.2} 个地球", x.mass_me)));
            }
            facts.push((
                "宜居带".to_string(),
                if x.hz { "是" } else { "否" }.to_string(),
            ));
            if !x.note.is_empty() {
                facts.push(("备注".to_string(), x.note.to_string()));
            }
            return Some(view("系外行星".to_string(), facts));
        }

        let galaxy = if self.milky_way.name == name {
            Some(&self.milky_way)
        } else {
            self.galaxies.iter().find(|g| g.name == name)
        };
        if let Some(g) = galaxy {
            let mut facts = vec![
                (
                    "距离".to_string(),
                    format!(
                        "{} 光年",
                        group_thousands((g.dist_au() / LY_AU).round() as u64)
                    ),
                ),
                (
                    "盘半径".to_string(),
                    format!("{} 光年", group_thousands(g.radius_ly().round() as u64)),
                ),
            ];
            if !g.note.is_empty() {
                facts.push(("备注".to_string(), g.note.to_string()));
            }
            return Some(view(g.kind.to_string(), facts));
        }

        None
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
    /// 万光年（星系尺度）
    WanLy,
}

/// 格式化后的距离：文本 + 单位
pub struct Dist {
    pub text: String,
    pub unit: DistUnit,
}

impl Dist {
    /// 是否已经是「光年」量纲（含万光年写法）。调用方据此决定要不要再补换算。
    pub fn is_ly(&self) -> bool {
        matches!(self.unit, DistUnit::Ly | DistUnit::WanLy)
    }
}

fn round_to(v: f64, decimals: i32) -> f64 {
    let f = 10f64.powi(decimals);
    (v * f).round() / f
}

/// 距离分级：km → AU → 万 AU → 光年 → 万光年。
///
/// 每一级的阈值刻意连续且互不重叠，保证每档都能真的走到：
/// `<0.01 AU` 用 km；`0.01–100 AU` 用 AU（1~2 位小数）；`100–1e4 AU` 用带千分位的 AU；
/// `1e4 AU – 1 光年` 用万 AU；`1–1e4 光年` 用光年；`≥1e4 光年` 用万光年
/// （星系动辄百万光年，写成「254 万光年」比「2,540,000 光年」好读）。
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
    if ly >= 1e4 {
        return Dist {
            text: format!("{} 万光年", round_to(ly / 1e4, 1)),
            unit: DistUnit::WanLy,
        };
    }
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
        // 星系尺度：改成「万光年」写法
        assert_eq!(fmt_dist(LY_AU * 26670.0), "2.7 万光年");
        assert_eq!(dist(LY_AU * 26670.0).unit, DistUnit::WanLy);
        assert_eq!(fmt_dist(LY_AU * 2_540_000.0), "254 万光年");
        assert!(dist(LY_AU * 2_540_000.0).is_ly());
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
    fn polaris_and_big_dipper_are_in_star_table() {
        let w = World::new();
        // 北斗七星都在 125 光年以内，属于「邻近恒星」
        for name in ["天枢", "天璇", "天玑", "天权", "玉衡", "开阳", "瑶光"] {
            let s = w
                .stars
                .iter()
                .find(|s| s.name == name)
                .expect("缺少北斗七星");
            assert!(!s.far, "「{name}」距离在近处，不应标为远景天体");
        }
        for name in [
            "北极星",
            "天枢",
            "天璇",
            "天玑",
            "天权",
            "玉衡",
            "开阳",
            "瑶光",
        ] {
            let s = w
                .stars
                .iter()
                .find(|s| s.name == name)
                .unwrap_or_else(|| panic!("恒星表中缺少「{name}」"));
            assert!(!s.en.is_empty(), "「{name}」缺少英文检索别名");
            assert!(!s.py.is_empty(), "「{name}」缺少拼音检索别名");
            assert!(s.pos().length() > 0.0, "「{name}」位置无效");
        }

        let polaris = w.stars.iter().find(|s| s.name == "北极星").unwrap();
        assert!((polaris.d_ly - 446.5).abs() < 1e-6);
        // 446 光年，与昴星团（444 光年）同档：归入「更远的地标」
        assert!(polaris.far, "北极星应标为远景天体");
        // 北天极附近：黄纬也远高于银盘/黄道面，方向不能掉到南天。
        assert!(
            polaris.lat_deg > 60.0,
            "北极星黄纬异常: {}",
            polaris.lat_deg
        );

        let dubhe = w.stars.iter().find(|s| s.name == "天枢").unwrap();
        assert!((dubhe.d_ly - 124.0).abs() < 1e-6);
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
        let pts = e.sample_orbit(64, 0.0);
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
        assert_eq!(w.bodies.len(), 15);
        assert_eq!(w.moons.len(), 8);
        assert_eq!(w.probes.len(), 4);
        // 邻近（<20 pc）有行星恒星 + 著名远距系统，由 tools/gen-exo-data.mjs 生成
        assert_eq!(w.stars.len(), 205);
        assert_eq!(w.exoplanets.len(), 338);
        assert_eq!(zones().len(), 3);
        assert_eq!(shells().len(), 2);

        let earth = w.body("earth");
        assert!(earth.elem.is_some());
        assert!((earth.rot_h - 23.934).abs() < 1e-6);
        assert!((earth.tilt_deg - 23.44).abs() < 1e-6);

        let saturn = w.body("saturn");
        assert!(saturn.ring.is_some());

        let moon = w.moons.iter().find(|m| m.name == "月球").unwrap();
        assert_eq!(moon.parent, "earth");
        assert!(moon.tidal_lock);
        // 月球应靠近地球
        let d = (moon.pos() - earth.pos()).length();
        assert!(d > 0.001 && d < 0.01, "moon-parent dist={d}");

        // 系外行星抽查：母星可解析、位置在母星附近、宜居带行星有一批
        for x in w.exoplanets.iter().step_by(37) {
            let parent = w
                .stars
                .iter()
                .find(|s| s.name == x.parent)
                .unwrap_or_else(|| panic!("{} 的母星应可解析", x.name));
            let d = (x.pos() - parent.pos()).length();
            assert!(
                d > 0.0 && d < x.a * 2.0,
                "{} 距母星应在轨道尺度: {d} AU",
                x.name
            );
        }
        let hz = w.exoplanets.iter().filter(|x| x.hz).count();
        assert!(hz >= 10, "宜居带行星应有一批: {hz}");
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

    /// 本星系群：收录条目的坐标、由视直径反推的半径都要对得上公开值。
    #[test]
    fn galaxies_are_real_world_objects() {
        let w = World::new();
        assert_eq!(w.galaxies.len(), 8, "本星系群应收录 8 个河外成员");

        // 距离自洽：|pos| == d_ly * LY_AU
        for g in &w.galaxies {
            let r = g.pos().length() / LY_AU;
            assert!(
                (r - g.d_ly).abs() < g.d_ly * 1e-9,
                "{} 位置半径 {r} 与距离 {} 不一致",
                g.name,
                g.d_ly
            );
        }

        let m31 = w.galaxies.iter().find(|g| g.name == "仙女座星系").unwrap();
        assert!((m31.d_ly - 2_540_000.0).abs() < 1.0);
        // 视直径 3.17° @ 254 万光年 → 半径约 7.0 万光年（直径 14 万光年，文献 ~15 万）
        let radius_ly = m31.radius_au() / LY_AU;
        assert!(
            (radius_ly - 70_000.0).abs() < 5_000.0,
            "M31 半径应≈7 万光年，实得 {radius_ly}"
        );

        let lmc = w.galaxies.iter().find(|g| g.name == "大麦哲伦云").unwrap();
        assert!((lmc.d_ly - 160_000.0).abs() < 1.0);
        // 大麦哲伦云在天球南侧（赤纬 −70°），必须确实落在黄道面下方
        assert!(lmc.z < 0.0, "LMC 在黄道面南侧，z={}", lmc.z);

        // 最近的伴星系最近、仙女座那一片在百万光年量级
        let mut sorted: Vec<f64> = w.galaxies.iter().map(|g| g.d_ly).collect();
        sorted.sort_by(f64::total_cmp);
        assert!(sorted[0] < 1e5);
        assert!(sorted[sorted.len() - 1] > 2.5e6);
    }

    /// 向量旋转与方向公式是同一个旋转（盘面姿态全靠它把赤道系换到黄道系）。
    #[test]
    fn vector_rotation_matches_direction_formula() {
        for (ra_h, dec) in [(0.0, 0.0), (5.39, -69.76), (17.76, -29.0), (2.53, 89.26)] {
            let (k, _, _) = sky_basis(ra_h, dec);
            let v = eq_vec_to_ecl(k);
            let p = dir_to_ecl_pos(ra_h, dec, 1.0);
            let d = (Vec3::new(p.0, p.1, p.2) - v).length();
            assert!(d < 1e-12, "RA {ra_h}h Dec {dec}°: 差 {d}");
        }
    }

    /// 盘面姿态：从太阳看过去，贴片的投影必须就是观测到的那个椭圆
    /// （长轴位置角、短/长轴比）。
    #[test]
    fn galaxy_disks_project_to_the_observed_ellipses() {
        let w = World::new();
        let eps = OBLIQ;
        // 黄道 → 赤道（`eq_vec_to_ecl` 的逆）
        let to_eq = |v: Vec3| {
            let (s, c) = eps.sin_cos();
            Vec3::new(v.x, v.y * c - v.z * s, v.y * s + v.z * c)
        };
        for g in &w.galaxies {
            assert!(
                (g.axis_a.length() - 1.0).abs() < 1e-9 && (g.axis_b.length() - 1.0).abs() < 1e-9,
                "{} 的盘面轴应为单位向量",
                g.name
            );
            assert!(
                g.axis_a.dot(g.axis_b).abs() < 1e-9,
                "{} 盘面两轴应正交",
                g.name
            );
            assert!(g.axis_ratio > 0.0 && g.axis_ratio <= 1.0, "{}", g.name);
        }

        // 长轴位置角与视轴比：M31 是 PA 38° / 1.0:3.17，M33 是 PA 23° / 0.7:1.18
        let m31 = w.galaxies.iter().find(|g| g.name == "仙女座星系").unwrap();
        let m33 = w.galaxies.iter().find(|g| g.name == "三角座星系").unwrap();
        for (g, want_pa, want_ratio) in [(m31, 38.0_f64, 1.0 / 3.17), (m33, 23.0, 0.7 / 1.18)] {
            let k = to_eq(g.pos()).normalized(); // 视线
            let north = (Vec3::Z - k * k.z).normalized();
            let east = north.cross(k);
            let pa = |v: Vec3| {
                let e = to_eq(v);
                let p = e - k * e.dot(k);
                p.dot(east)
                    .atan2(p.dot(north))
                    .to_degrees()
                    .rem_euclid(180.0)
            };
            assert!(
                (pa(g.axis_a) - want_pa).abs() < 0.01,
                "{} 长轴位置角",
                g.name
            );
            assert!(
                ((pa(g.axis_b) - want_pa - 90.0).rem_euclid(180.0)).abs() < 0.01,
                "{} 短轴应垂直于长轴",
                g.name
            );
            let proj = |v: Vec3| {
                let e = to_eq(v);
                (e - k * e.dot(k)).length()
            };
            let ratio = proj(g.axis_b) * g.axis_ratio / proj(g.axis_a);
            assert!(
                (ratio - want_ratio).abs() < 1e-6,
                "{} 视轴比 {ratio} 应为 {want_ratio}",
                g.name
            );
        }
    }

    /// 银河系：盘心在银心、太阳躺在盘面里、法线是银道北极；离开盘面才显形。
    #[test]
    fn milky_way_disk_contains_the_sun() {
        let w = World::new();
        let mw = &w.milky_way;
        assert_eq!(mw.name, "银河系");
        assert_eq!(mw.shape, GalaxyShape::Spiral);
        // 与恒星表里的「银河系中心」是同一个点
        let gc = w.stars.iter().find(|s| s.name == "银河系中心").unwrap();
        assert!((mw.pos() - gc.pos()).length() / gc.pos().length() < 1e-9);
        assert!((mw.radius_ly() - 43_700.0).abs() < 1.0);
        // 口径与其他星系一致（都是 D25 等光直径）：银河系比仙女座小、比三角座大
        let radius = |name: &str| {
            w.galaxies
                .iter()
                .find(|g| g.name == name)
                .unwrap()
                .radius_ly()
        };
        assert!(mw.radius_ly() < radius("仙女座星系"));
        assert!(mw.radius_ly() > radius("三角座星系"));
        // 太阳在盘内（0.61R）：在太阳系里看，银河系只是背景星带，不画贴片
        assert_eq!(mw.exit_fade(Vec3::ZERO), 0.0);
        // 银心几乎正好落在盘面上：它到盘面的距离远小于盘半径（不到 1%）
        let n = mw.normal();
        let off = mw.pos().dot(n).abs() / mw.radius_au();
        assert!(off < 0.01, "银心偏离盘面 {off} 个盘半径");
        // 银道北极在黄纬 +29.8°
        let lat = n.z.asin().to_degrees();
        assert!((lat - 29.8).abs() < 0.3, "银道北极黄纬 {lat}");

        assert_eq!(mw.exit_fade(Vec3::ZERO), 0.0, "在太阳系里银河系只是背景");
        let half = mw.exit_fade(mw.pos() + mw.axis_b * (mw.radius_au() * 0.90));
        assert!(
            (half - 0.5).abs() < 1e-6,
            "0.90 倍盘半径处应淡入一半: {half}"
        );
        assert_eq!(
            mw.exit_fade(mw.pos() + mw.axis_a * (mw.radius_au() * 2.0)),
            1.0,
            "出了盘就是完整的一张旋涡盘"
        );
    }

    /// roadmap A0.4 验收：同一 days 下位置确定——桌面/浏览器逐项对拍一致。
    #[test]
    fn world_positions_deterministic_for_same_days() {
        let days = 1234.5;
        let a = World::with_days(days);
        let b = World::with_days(days);
        assert_eq!(a.days, b.days);
        for (x, y) in a.bodies.iter().zip(b.bodies.iter()) {
            assert_eq!((x.x, x.y, x.z), (y.x, y.y, y.z), "body {}", x.name);
        }
        for (x, y) in a.moons.iter().zip(b.moons.iter()) {
            assert_eq!((x.x, x.y, x.z), (y.x, y.y, y.z), "moon {}", x.name);
        }
        for (x, y) in a.probes.iter().zip(b.probes.iter()) {
            assert_eq!((x.x, x.y, x.z), (y.x, y.y, y.z), "probe {}", x.name);
        }
        for (x, y) in a.exoplanets.iter().zip(b.exoplanets.iter()) {
            assert_eq!((x.x, x.y, x.z), (y.x, y.y, y.z), "exo {}", x.name);
        }
    }

    /// roadmap A0.4 验收：切换 days 后 bodies / moons / exoplanets 的 pos 同步刷新，
    /// 且逐项等于 `position_at(days)`（moons 叠母星新位置、exoplanets 叠静止 parent_pos）。
    #[test]
    fn set_days_refreshes_positions() {
        let mut w = World::with_days(0.0);
        let earth_at_0 = w.body("earth").pos();
        let days = 1000.0;
        w.set_days(days);
        assert_eq!(w.days, days);

        // 位置确实动了
        assert!(
            w.body("earth").pos().distance(earth_at_0) > 0.01,
            "地球应随时间移动"
        );

        for b in w.bodies.iter().filter(|b| b.elem.is_some()) {
            let want = b.elem.unwrap().position_at(days);
            assert!(
                b.pos().distance(want) < 1e-9,
                "body {} 位置与 position_at 不符",
                b.name
            );
        }
        for m in w.moons.iter().filter(|m| m.elem.is_some()) {
            let parent = w.body(m.parent).pos();
            let want = parent + m.elem.unwrap().position_at(days);
            assert!(
                m.pos().distance(want) < 1e-9,
                "moon {} 应在母星新位置 + 轨道偏移",
                m.name
            );
        }
        for x in w.exoplanets.iter().filter(|x| x.elem.is_some()) {
            let want = x.parent_pos + x.elem.unwrap().position_at(days);
            assert!(
                x.pos().distance(want) < 1e-9,
                "exo {} 应在 parent_pos + 轨道偏移",
                x.name
            );
        }
        for p in w.probes.iter().filter(|p| p.elem.is_some()) {
            let want = p.elem.unwrap().position_at(days);
            assert!(
                p.pos().distance(want) < 1e-9,
                "probe {} 位置与 position_at 不符",
                p.name
            );
            assert!(
                (p.dist - want.length()).abs() < 1e-9,
                "probe {} dist 应随位置刷新",
                p.name
            );
        }

        // 缓存键语义：days 不变则不动
        let before = w.body("earth").pos();
        w.set_days(days);
        assert_eq!(w.body("earth").pos(), before);
    }
}
