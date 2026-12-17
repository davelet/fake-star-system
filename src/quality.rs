//! 画质档位：硬件探测 + 每帧抽稀参数 + 帧时自适应。
//!
//! 设计边界很重要：**不裁数据，只裁绘制**。`World` 与 `Catalog` 始终是完整目录，
//! 搜索、右侧列表、跳转取景和 `tests.rs` 里的计数断言都不受档位影响；
//! 档位只作用在 `draw::build_scene` 每帧重新组装的那部分（装饰星、小行星带背景、
//! 轨道采样段数、离屏渲染分辨率）。启动加载本身只有几十毫秒，瓶颈在每帧。
//!
//! `SolarApp::new` 用 wgpu adapter 信息与 CPU 并行度做静态定档，首帧再补上实际
//! 物理像素数；之后 [`Governor`] 用滑动窗口帧时在「自动」模式下微调档位，
//! 以兜住静态探测看不出来的情况（软件回退、集显带 4K、后台占用）。
//!
//! `Governor` 是纯逻辑、不碰全局状态；只有应用层每帧把当前档位同步给 [`set_tier`]，
//! 渲染层通过 [`tier`] / [`settings`] 读。无头测试因此永远保持 High（改动前的全量行为）。

use std::collections::VecDeque;
use std::sync::atomic::{AtomicU8, Ordering};

/// 用户可选的模式：自动，或手工锁死某一档。
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Mode {
    Auto,
    Low,
    Medium,
    High,
}

impl Mode {
    pub const ALL: [Mode; 4] = [Mode::Auto, Mode::Low, Mode::Medium, Mode::High];

    pub fn label(self) -> &'static str {
        match self {
            Mode::Auto => "自动",
            Mode::Low => "流畅",
            Mode::Medium => "均衡",
            Mode::High => "精细",
        }
    }

    /// 手动模式对应的固定档位；自动模式没有固定档。
    pub fn fixed_tier(self) -> Option<Tier> {
        match self {
            Mode::Auto => None,
            Mode::Low => Some(Tier::Low),
            Mode::Medium => Some(Tier::Medium),
            Mode::High => Some(Tier::High),
        }
    }
}

/// 实际生效的档位（编码顺序用于升降档比较）。
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Debug)]
pub enum Tier {
    Low = 0,
    Medium = 1,
    High = 2,
}

impl Tier {
    fn code(self) -> u8 {
        self as u8
    }

    fn from_code(v: u8) -> Tier {
        match v {
            0 => Tier::Low,
            1 => Tier::Medium,
            _ => Tier::High,
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Tier::Low => "流畅",
            Tier::Medium => "均衡",
            Tier::High => "精细",
        }
    }
}

/// 一档的全部抽稀旋钮，都是渲染层参数。
#[derive(Clone, Copy, PartialEq, Debug)]
pub struct Params {
    /// 天球装饰星的抽稀步长（4610 颗基准）
    pub sky_stride: usize,
    /// 小行星带背景点抽稀倍率（乘在按视尺度算出的步长上）
    pub belt_stride: usize,
    /// 轨道折线的目标段长（px）：越大段数越少
    pub orbit_step_px: f64,
    /// 单条轨道的最大段数
    pub orbit_max_segs: usize,
    /// 离屏 3D 目标分辨率倍率（1.0 = 物理像素全分辨率）
    pub render_scale: f32,
}

pub const LOW: Params = Params {
    sky_stride: 4,
    belt_stride: 4,
    orbit_step_px: 6.0,
    orbit_max_segs: 96,
    render_scale: 0.65,
};

pub const MEDIUM: Params = Params {
    sky_stride: 2,
    belt_stride: 2,
    orbit_step_px: 4.0,
    orbit_max_segs: 180,
    render_scale: 0.85,
};

pub const HIGH: Params = Params {
    sky_stride: 1,
    belt_stride: 1,
    orbit_step_px: 3.0,
    orbit_max_segs: 360,
    render_scale: 1.0,
};

pub fn params(t: Tier) -> Params {
    match t {
        Tier::Low => LOW,
        Tier::Medium => MEDIUM,
        Tier::High => HIGH,
    }
}

/* ---- 进程级当前档位（渲染层读；默认 High = 改动前行为） ---- */

static TIER: AtomicU8 = AtomicU8::new(Tier::High as u8);

pub fn tier() -> Tier {
    Tier::from_code(TIER.load(Ordering::Relaxed))
}

/// 每帧由应用层把 `Governor` 的当前档同步过来。
pub fn set_tier(t: Tier) {
    TIER.store(t.code(), Ordering::Relaxed);
}

/// 当前档位的抽稀参数。
pub fn settings() -> Params {
    params(tier())
}

/* ---- 硬件探测 ---- */

/// 从 `CreationContext` 能直接问到的机器指标，抽成纯数据以便单测。
#[derive(Clone, Copy, Default, PartialEq, Eq, Debug)]
pub struct Hardware {
    /// `std::thread::available_parallelism()`，失败时传 0
    pub parallelism: usize,
    /// 全屏画布的物理像素数（宽 × 高 × ppp²）
    pub pixels: u64,
    /// wgpu 报的是 CPU / 软件适配器（无独显驱动、虚拟机、llvmpipe 等）
    pub software_gpu: bool,
    pub discrete_gpu: bool,
}

/// 4K ≈ 8.3M、1440p 宽屏 ≈ 3.7M、1080p ≈ 2.1M 物理像素。
/// 高分屏的片元开销是线性增长，比 CPU 核数更能决定这个 wgpu 管线的帧时。
pub fn detect_tier(h: &Hardware) -> Tier {
    if h.software_gpu {
        return Tier::Low;
    }
    let cpu = match h.parallelism {
        0..=2 => -2,
        3..=4 => 0,
        5..=7 => 1,
        _ => 2,
    };
    let screen = match h.pixels {
        0..=2_000_000 => 1,
        2_000_001..=3_500_000 => 0,
        3_500_001..=8_000_000 => -1,
        _ => -2,
    };
    let gpu = i32::from(h.discrete_gpu);
    match cpu + screen + gpu {
        ..=-2 => Tier::Low,
        -1..=1 => Tier::Medium,
        _ => Tier::High,
    }
}

/* ---- 纹理上限自适应（roadmap A1.2）：与 Tier 解耦的渲染旋钮 ---- */

/// 设备 `limits.max_texture_dimension_2d`（app 启动时从 wgpu adapter 填入）。
/// 8192 是 D3D12 / Vulkan 桌面 GPU 的常见下限，无探测信息时按它兜底。
static MAX_TEX_DIM: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(8192);

/// 启动时由应用层从 wgpu adapter 的 `limits` 填入真实值。
pub fn set_max_texture_dim(v: u32) {
    MAX_TEX_DIM.store(v.max(1), std::sync::atomic::Ordering::Relaxed);
}

pub fn max_texture_dim() -> u32 {
    MAX_TEX_DIM.load(std::sync::atomic::Ordering::Relaxed)
}

/// 第 8 节地板约束：**钳制，不是禁令**。
/// `render_scale_eff = clamp(q.render_scale, 1.0 / dpr_eff, 1.0)`：
/// @1x 时地板=1.0（Low/Medium 失去降分辨率收益，stride / 段数抽稀仍生效）；
/// 高 DPI 时地板 `1/dpr_eff` 变小、倍率照常生效（4K@2x Low 得 0.65、
/// 手机 1080p@3x Low 得 0.65，总倍率 `dpr_eff × render_scale_eff` 分别 1.3 / 1.95）。
pub fn render_scale_eff(render_scale: f32, dpr_eff: f32) -> f32 {
    let dpr = if dpr_eff.is_finite() && dpr_eff > 0.0 {
        dpr_eff
    } else {
        1.0
    };
    render_scale.clamp(1.0 / dpr, 1.0)
}

/// A1.2：DPR 上限。**默认不设上限**（返回 `INFINITY`，即 `dpr_eff = dpr`）；
/// 仅当目标像素（`逻辑 × dpr_eff × render_scale_eff`）撑不住 `max_tex` 时，
/// 才按 2 → 1.5 → 1 逐步收紧。参数归属独立：不由 `params(t)` 产出、
/// 不受 `Governor` 升降档影响（数值上仍与档位的 `render_scale` 联动）。
pub fn dpr_cap(logical_w: f32, logical_h: f32, dpr: f32, render_scale: f32, max_tex: u32) -> f32 {
    let dpr = if dpr.is_finite() && dpr > 0.0 {
        dpr
    } else {
        1.0
    };
    let logical_w = if logical_w.is_finite() && logical_w > 0.0 {
        logical_w as f64
    } else {
        return f32::INFINITY;
    };
    let logical_h = if logical_h.is_finite() && logical_h > 0.0 {
        logical_h as f64
    } else {
        return f32::INFINITY;
    };
    let max_tex = f64::from(max_tex.max(1));

    // 某个 cap 是否安全：按串联采样算真实目标像素，两维都要 ≤ 纹理上限。
    let fits = |cap: f32| -> bool {
        let dpr_eff = f64::from(dpr.min(cap));
        let rs_eff = f64::from(render_scale_eff(render_scale, dpr_eff as f32));
        logical_w * dpr_eff * rs_eff <= max_tex && logical_h * dpr_eff * rs_eff <= max_tex
    };

    if fits(f32::INFINITY) {
        return f32::INFINITY;
    }
    // 撞上限才收紧；候选里 cap > dpr 的项由 min() 自然无效，从 min(dpr, 2.0) 起步更直白
    for cap in [dpr.min(2.0), 1.5, 1.0] {
        if fits(cap) {
            return cap;
        }
    }
    1.0
}

/* ---- 帧时自适应 ---- */

/// 滑动窗口长度；30 帧约 0.5 秒 @60fps。
const WINDOW: usize = 30;
/// 超过这个间隔说明中间没在连续重绘（egui 只在交互/动画时重绘），不算慢帧。
const IDLE_GAP: f32 = 0.2;
/// 25 fps 才算卡：30 Hz 上限的设备（Battery Boost / 30 Hz 外接屏 / 远程桌面 /
/// Windows 省电模式）稳定帧时是 33.3 ms，旧的 33 ms 阈值会把「锁在 30 fps 且很顺」
/// 误判成持续慢帧一路降到最低档。抬到 40 ms 后 33.3 ms 落在升/降之间的死区，
/// 档位稳定停在硬件基准上。
const SLOW_AVG: f32 = 0.040;
/// 60Hz vsync 下稳定帧时约 16.7ms，放宽到 20ms 才能让降档后的机器回升
const FAST_AVG: f32 = 0.020;
/// 连续多少窗口才动档：降档要快，回升要慢，避免在阈值附近来回抖。
const DOWN_STREAK: u32 = 8;
const UP_STREAK: u32 = 90;

/// 档位状态机：自身持有 mode / tier / base，不读写任何全局状态。
/// 应用层每帧调 [`set_tier`] 把结果推给渲染层。
pub struct Governor {
    mode: Mode,
    tier: Tier,
    base: Tier,
    hw: Hardware,
    samples: VecDeque<f32>,
    slow: u32,
    fast: u32,
    pixel_ready: bool,
}

impl Governor {
    /// 无头测试 / 无 CreationContext 时用：锁死精细档，不探测也不自适应。
    pub fn headless() -> Self {
        Self {
            mode: Mode::High,
            tier: Tier::High,
            base: Tier::High,
            hw: Hardware::default(),
            samples: VecDeque::with_capacity(WINDOW),
            slow: 0,
            fast: 0,
            pixel_ready: true,
        }
    }

    pub fn new(hw: Hardware) -> Self {
        let t = detect_tier(&hw);
        Self {
            mode: Mode::Auto,
            tier: t,
            base: t,
            hw,
            samples: VecDeque::with_capacity(WINDOW),
            slow: 0,
            fast: 0,
            pixel_ready: hw.pixels > 0,
        }
    }

    pub fn mode(&self) -> Mode {
        self.mode
    }

    pub fn tier(&self) -> Tier {
        self.tier
    }

    pub fn base(&self) -> Tier {
        self.base
    }

    pub fn hardware(&self) -> Hardware {
        self.hw
    }

    /// 手动改模式：锁死档位或回到硬件基准。
    pub fn set_mode(&mut self, m: Mode) {
        self.mode = m;
        self.tier = m.fixed_tier().unwrap_or(self.base);
        self.reset();
    }

    /// 首帧补上真实画布像素数（创建时 `screen_rect` 可能还是 0）。
    pub fn set_pixels(&mut self, pixels: u64) {
        if self.pixel_ready || pixels == 0 {
            return;
        }
        self.pixel_ready = true;
        self.hw.pixels = pixels;
        self.base = detect_tier(&self.hw);
        if self.mode == Mode::Auto {
            self.tier = self.base;
        }
        self.reset();
    }

    /// 返回本帧是否发生了降档 / 升档（供日志或测试断言）。
    pub fn observe(&mut self, dt: f32) -> Option<Tier> {
        if self.mode != Mode::Auto || !dt.is_finite() || dt <= 0.0 || dt > IDLE_GAP {
            self.reset();
            return None;
        }
        self.samples.push_back(dt);
        if self.samples.len() > WINDOW {
            self.samples.pop_front();
        }
        if self.samples.len() < WINDOW {
            return None;
        }
        let avg = self.samples.iter().sum::<f32>() / WINDOW as f32;
        if avg > SLOW_AVG {
            self.fast = 0;
            self.slow += 1;
            if self.slow >= DOWN_STREAK && self.tier > Tier::Low {
                self.tier = Tier::from_code(self.tier.code() - 1);
                self.reset();
                return Some(self.tier);
            }
        } else if avg < FAST_AVG {
            self.slow = 0;
            self.fast += 1;
            // 回升不超过硬件基准，免得低配机反复试探同一个高档
            if self.fast >= UP_STREAK && self.tier < self.base {
                self.tier = Tier::from_code(self.tier.code() + 1);
                self.reset();
                return Some(self.tier);
            }
        } else {
            self.slow = 0;
            self.fast = 0;
        }
        None
    }

    fn reset(&mut self) {
        self.samples.clear();
        self.slow = 0;
        self.fast = 0;
    }
}
