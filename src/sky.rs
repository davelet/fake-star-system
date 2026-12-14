//! 天球背景星空（装饰层）。
//!
//! 模型：把宇宙想象成一个大球壳，太阳系在球心，星点随机撒在壳内表面。
//! 俯视图下星空当背景铺满画布。为避免背景死板，星图随视图缩放**轻微**胀缩
//! （对数插值，全量程约 0.85×~1.18×，见 [`sky_spread`]）——从内行星系跳到
//! 太阳系外这样的大跨度换挡时，背景跟着"呼吸"一下，但幅度刻意压小，
//! 观感上星空依然很远。星点生成域留了 ±0.35 余量，胀缩时屏幕内不露空边。
//!
//! 每颗星保存单位球方向向量 [`SkyStar::dir`]，将来做 3D 旋转时可直接重投影，
//! 不用重新生成星表。

use std::sync::LazyLock;

use eframe::egui::{Color32, Painter, Pos2, Rect};

/// 背景星空单例（固定种子，每次启动星象一致）。
pub static SKY: LazyLock<Sky> = LazyLock::new(Sky::new);

/// 一颗装饰星。`u/v` 为画布归一化位置（-0.35~1.35，含胀缩余量），与视图无关。
#[allow(dead_code)]
pub struct SkyStar {
    /// 单位球方向向量（为将来 3D 旋转预留）
    #[allow(dead_code)]
    pub dir: [f32; 3],
    pub u: f32,
    pub v: f32,
    /// 屏幕半径（px）
    pub r: f32,
    pub alpha: u8,
    pub rgb: [u8; 3],
    /// 向假想「银河带」聚集的权重（0~1）。相机离开银河系后带内星点按它变暗。
    pub band: f32,
}

/// 银河带的柔光斑（半径按画布短边归一化）
#[allow(dead_code)]
struct Blob {
    u: f32,
    v: f32,
    r: f32,
    alpha: u8,
    rgb: [u8; 3],
}

/// 生成域余量：u/v 实际落在 `[-MARGIN, 1+MARGIN]`，
/// 保证星图胀缩（见 [`sky_spread`]）时屏幕内不露空边。
pub const MARGIN: f32 = 0.35;

#[allow(dead_code)]
pub struct Sky {
    pub stars: Vec<SkyStar>,
    blobs: Vec<Blob>,
}

/// xorshift32 —— 够用的确定性伪随机，不引 `rand` 依赖。
struct Rng(u32);

impl Rng {
    fn new(seed: u32) -> Self {
        Self(seed.max(1))
    }

    fn f32(&mut self) -> f32 {
        let mut x = self.0;
        x ^= x << 13;
        x ^= x >> 17;
        x ^= x << 5;
        self.0 = x;
        (x & 0x00ff_ffff) as f32 / 0x00ff_ffff as f32
    }

    fn range(&mut self, a: f32, b: f32) -> f32 {
        a + (b - a) * self.f32()
    }
}

/// 银河带中线：屏幕上一条平缓的波浪线，星点向它聚集。
fn band_v(u: f32) -> f32 {
    0.42 + 0.22 * (u * std::f32::consts::PI * 1.35 + 0.7).sin()
}

impl Sky {
    pub fn new() -> Self {
        let mut rng = Rng::new(0x5eed_5eed);
        let mut stars = Vec::with_capacity(4610);
        let mut blobs = Vec::with_capacity(24);

        // 均匀铺底：生成域带 MARGIN 余量（线性 1.7× → 面积 2.89×），
        // 数量同步放大，保证 spread=1 时屏幕内的星密度与设计一致。
        for _ in 0..3760 {
            let u = rng.range(-MARGIN, 1.0 + MARGIN);
            let v = rng.range(-MARGIN, 1.0 + MARGIN);
            let w = band_weight(u, v);
            stars.push(make_star(&mut rng, u, v, w));
        }
        // 向银河带聚集：沿带线撒点，u 向 1.7× 延伸，数量同比放大
        for _ in 0..850 {
            let u = rng.range(-MARGIN, 1.0 + MARGIN);
            // 三角分布近似高斯，向带中线聚集
            let v = band_v(u) + (rng.f32() + rng.f32() - 1.0) * 0.18;
            let w = band_weight(u, v);
            stars.push(make_star(&mut rng, u, v, w));
        }

        // 银河带柔光斑：沿带线撒低透明度大圆，叠出朦胧辉光
        for i in 0..24 {
            let u = -MARGIN + (1.0 + 2.0 * MARGIN) * (i as f32 + rng.range(0.1, 0.9)) / 24.0;
            blobs.push(Blob {
                u,
                v: band_v(u) + rng.range(-0.04, 0.04),
                r: rng.range(0.10, 0.22),
                alpha: rng.range(4.0, 9.0) as u8,
                rgb: if rng.f32() < 0.7 {
                    [110, 130, 210]
                } else {
                    [150, 120, 190]
                },
            });
        }

        Self { stars, blobs }
    }

    /// 画到画布上。`spread` 为星图胀缩系数（见 [`sky_spread`]），
    /// 星点与辉光绕画布中心同步缩放；生成域余量保证任何合法 spread 下
    /// 屏幕内不露空边。
    #[allow(dead_code)]
    pub fn draw(&self, painter: &Painter, rect: Rect, spread: f32) {
        let (w, h) = (rect.width(), rect.height());
        if !(w.is_finite() && h.is_finite() && w > 0.0 && h > 0.0) {
            return;
        }
        let spread = if spread.is_finite() {
            spread.clamp(0.5, 2.0)
        } else {
            1.0
        };
        let min_dim = w.min(h);
        let center = rect.center();

        // 先辉光后星点
        for b in &self.blobs {
            let c = scaled_pos(center, w, h, b.u, b.v, spread);
            let r = b.r * min_dim * spread;
            let outer = Color32::from_rgba_unmultiplied(b.rgb[0], b.rgb[1], b.rgb[2], b.alpha / 2);
            let inner = Color32::from_rgba_unmultiplied(b.rgb[0], b.rgb[1], b.rgb[2], b.alpha);
            painter.circle_filled(c, r, outer);
            painter.circle_filled(c, r * 0.55, inner);
        }
        for s in &self.stars {
            let c = scaled_pos(center, w, h, s.u, s.v, spread);
            let color = Color32::from_rgba_unmultiplied(s.rgb[0], s.rgb[1], s.rgb[2], s.alpha);
            painter.circle_filled(c, s.r * spread, color);
        }
    }
}

/// 星图胀缩系数：视图 scale（px/AU，对数域）→ 星图尺寸倍率。
///
/// 全量程 [`crate::draw::S_MIN`]~[`crate::draw::S_MAX`]（约 13 个数量级）
/// 对应约 0.80×~1.25×，中间对数插值。尺度跨度再大，星图也只是轻微"呼吸"，
/// 保住"星空很远"的观感；缩得越近星图越大，方向与地图缩放一致
/// （背景同向小幅跟随，读作"背景在后面"）。
pub fn sky_spread(scale: f64) -> f32 {
    const SPREAD_MIN: f32 = 0.80;
    const SPREAD_MAX: f32 = 1.25;
    let (lo, hi) = (crate::draw::S_MIN, crate::draw::S_MAX);
    let s = if scale.is_finite() && scale > 0.0 {
        scale.clamp(lo, hi)
    } else {
        lo
    };
    let t = ((s.log10() - lo.log10()) / (hi.log10() - lo.log10())) as f32;
    SPREAD_MIN + (SPREAD_MAX - SPREAD_MIN) * t.clamp(0.0, 1.0)
}

impl Default for Sky {
    fn default() -> Self {
        Self::new()
    }
}

/// 星点屏幕位置：绕画布中心按 `spread` 胀缩。
#[allow(dead_code)]
fn scaled_pos(center: Pos2, w: f32, h: f32, u: f32, v: f32, spread: f32) -> Pos2 {
    Pos2::new(
        center.x + (u - 0.5) * w * spread,
        center.y + (v - 0.5) * h * spread,
    )
}

/// 星点向银河带聚集的权重（0~1）
fn band_weight(u: f32, v: f32) -> f32 {
    let d = (v - band_v(u)).abs();
    (-((d / 0.13_f32).powi(2))).exp()
}

fn make_star(rng: &mut Rng, u: f32, v: f32, w: f32) -> SkyStar {
    // 大小：多数 0.5~1.8px，少数亮星更大
    let mut r = 0.5 + 1.3 * rng.f32().powi(2);
    if rng.f32() < 0.06 {
        r += 1.2;
    }
    // 亮度：带内更亮
    let mut alpha = rng.range(35.0, 170.0) * (0.75 + 0.5 * w);
    if rng.f32() < 0.04 {
        alpha = rng.range(180.0, 215.0);
    }

    // 色温：偏蓝白 → 暖白 → 橙
    let roll = rng.f32();
    let base: [u8; 3] = if roll < 0.55 {
        [198, 213, 255]
    } else if roll < 0.80 {
        [255, 242, 224]
    } else if roll < 0.92 {
        [255, 208, 170]
    } else {
        [160, 185, 255]
    };
    let rgb = [
        (base[0] as i32 + (rng.range(-10.0, 10.0) as i32)).clamp(0, 255) as u8,
        (base[1] as i32 + (rng.range(-10.0, 10.0) as i32)).clamp(0, 255) as u8,
        (base[2] as i32 + (rng.range(-10.0, 10.0) as i32)).clamp(0, 255) as u8,
    ];

    // 单位球方向（equirect：u→经度，v→纬度），为将来 3D 旋转预留。
    // u/v 可能超出 [0,1]（胀缩余量），纬度裁到合法范围，经度对周期不敏感。
    let lon = u * std::f32::consts::TAU;
    let lat = (0.5 - v.clamp(0.0, 1.0)) * std::f32::consts::PI;
    let dir = [lat.cos() * lon.cos(), lat.cos() * lon.sin(), lat.sin()];

    SkyStar {
        dir,
        u,
        v,
        r,
        alpha: alpha.clamp(1.0, 255.0) as u8,
        rgb,
        band: w,
    }
}
