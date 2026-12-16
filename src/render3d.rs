//! 真 3D 渲染管线（wgpu，经 egui `CallbackTrait` 注入）。
//!
//! 架构（D4 = 自建 wgpu 管线）：
//! - `prepare`：把本帧场景画进离屏 color+depth（我们自己的 render pass，可控深度）；
//! - `paint`：把离屏颜色贴图以全屏四边形贴回 egui 主 render pass
//!   （egui 主 pass 不带深度附件，无法直接混画 3D）。
//!
//! 精度（NFR-10）：CPU 侧 f64 世界坐标 → 上传前减去相机位置再转 f32，
//! 近远平面随相机距离动态推导。

use eframe::egui;
use egui_wgpu::wgpu::{self, util::DeviceExt};
use egui_wgpu::{Callback, CallbackResources, CallbackTrait, ScreenDescriptor};

use crate::linalg::{Mat4, Vec3};

/* ============================ 场景数据（每帧 CPU 构建） ============================ */

/// 球体实例：pos_radius = 相机相对位置(AU) + 半径；color_emissive = rgb + 自发光权重；
/// style_pad = 表面样式（0 纯色 / 1 地球型 / 2 岩石型 / 3 气态带纹），其余位留白。
#[repr(C)]
#[derive(Clone, Copy, bytemuck::Pod, bytemuck::Zeroable)]
pub struct SphereInstance {
    pub pos_radius: [f32; 4],
    pub color_emissive: [f32; 4],
    pub style_pad: [f32; 4],
}

/// 线段顶点（土星环/光速圈，LineList）
#[repr(C)]
#[derive(Clone, Copy, bytemuck::Pod, bytemuck::Zeroable)]
pub struct LineVertex {
    pub pos: [f32; 3],
    pub _pad: f32,
    pub color: [f32; 4],
}

/// 黄道膜顶点（相机相对坐标，外观全部由 shader 按位置推算）
#[repr(C)]
#[derive(Clone, Copy, bytemuck::Pod, bytemuck::Zeroable)]
pub struct MembraneVertex {
    pub pos: [f32; 3],
}

/// 一张星系贴片的绘制输入：一张躺在盘面里的正方形，外观由 shader 按 `(u, v)` 现算。
#[derive(Clone, Copy)]
pub struct GalaxyQuad {
    /// 星系中心（世界坐标 AU）
    pub center: Vec3,
    /// 盘面长轴半径（AU）
    pub radius_au: f64,
    /// 盘面内的长 / 短轴单位向量（短轴已含轴比缩放）
    pub axis_a: Vec3,
    pub axis_b: Vec3,
    pub rgb: [u8; 3],
    /// 外观编号（见 [`crate::world::GalaxyShape::id`]）
    pub shape: f32,
    /// 程序化图案种子
    pub seed: f32,
    /// 棒的半长（盘半径为单位）
    pub bar: f32,
    /// 细节档 0~1：屏幕上太小时抹平碎块，免得亚像素噪声闪烁
    pub detail: f32,
    /// 整体不透明度（银河系淡入用）
    pub alpha: f32,
}

/// 星系贴片顶点：`uv` 是**盘面坐标**（长/短轴方向各 ±1），与视线无关。
/// 旋臂、核球、尘带全在这个坐标里算，所以盘面怎么倾斜、相机怎么绕都不变形。
#[repr(C)]
#[derive(Clone, Copy, bytemuck::Pod, bytemuck::Zeroable)]
pub struct GalaxyVertex {
    pub pos: [f32; 3],
    pub uv: [f32; 2],
    /// rgb + 整体不透明度
    pub color: [f32; 4],
    /// x = 外观编号, y = 种子, z = 棒长, w = 细节档
    pub params: [f32; 4],
}

#[repr(C)]
#[derive(Clone, Copy, bytemuck::Pod, bytemuck::Zeroable)]
pub struct RingVertex {
    /// xyz = 相机相对位置(AU)
    pub pos: [f32; 4],
    /// xyz = 环面法线（相机相对系里方向不变），w = 不透明度
    pub normal_alpha: [f32; 4],
    /// rgb + 预留
    pub color: [f32; 4],
}

/// 小行星带的一粒：相机相对位置(xyz) + 亮度(w)。绘制成固定像素大小的圆点。
/// 位置与亮度打包成同一个 `vec4`，属性布局就是 `Float32x3 + Float32`，不多占带宽。
#[repr(C)]
#[derive(Clone, Copy, bytemuck::Pod, bytemuck::Zeroable)]
pub struct BeltVertex {
    pub pos_bright: [f32; 4],
}

#[repr(C)]
#[derive(Clone, Copy, bytemuck::Pod, bytemuck::Zeroable)]
struct Uniforms {
    view_proj: [[f32; 4]; 4],
    /// xyz = 指向太阳的方向（世界系），w = 环境补光强度
    light_ambient: [f32; 4],
    /// xyz = 相机世界位置（f32，仅参考），w = 保留
    camera: [f32; 4],
    /// x = 画面宽(px)，y = 画面高(px)，z = 小行星点直径(px)，w = 保留
    /// （只有点精灵 shader 声明这一项，其他 shader 读到的是同一 buffer 的前缀）
    screen: [f32; 4],
}

/// 小行星带一粒在**屏幕**上的直径（px）。真实角径远小于 1 px，所以固定画成小点。
/// uniform 里要乘 `SceneData::px_scale` 折算到离屏 target 的像素单位。
pub const BELT_POINT_PX: f32 = 1.8;

/// 一帧的全部绘制输入。
pub struct SceneData {
    pub view_proj: Mat4,
    /// 相机世界位置（f64，供投影/减法）
    pub eye: Vec3,
    /// 指向太阳的单位向量（世界系）
    pub light_dir: Vec3,
    /// 环境补光（FR-7.1：8%~15%）
    pub ambient: f32,
    pub spheres: Vec<SphereInstance>,
    pub lines: Vec<LineVertex>,
    /// 黄道膜顶点（恰好 6 个 = 两个三角形；空 = 本帧不画膜）
    pub membrane_verts: Vec<MembraneVertex>,
    /// 光速盘顶点（恰好 6 个；空 = 本帧不画）。与黄道膜分开：不受 show_membrane 与近景剔除影响。
    pub light_disk_verts: Vec<MembraneVertex>,
    /// 光速盘半径（AU），经 uniform.camera.w 送进 shader；<=0 = 不画。
    pub light_r: f64,
    /// 星系贴片顶点（透明混合、不写深度，最后画）。调用方须按**由远及近**排好序：
    /// 透明面之间没有深度可依，只能靠绘制顺序叠对。
    pub galaxies: Vec<GalaxyVertex>,
    /// 环带顶点（透明混合、不写深度、不剔面）。也按由远及近排。
    pub rings: Vec<RingVertex>,
    /// 小行星带背景点（相机相对位置 + 亮度）
    pub belt: Vec<BeltVertex>,
    pub width_px: u32,
    pub height_px: u32,
    /// 离屏 target 相对屏幕的物理像素倍率（= 画质档的 `render_scale`）。
    /// 着色器按离屏像素算点径，而 blit 会把 target 放大 `1/px_scale` 倍到屏幕；
    /// 因此点径要乘 `px_scale`，三档在屏幕上才是同一个像素尺寸。
    pub px_scale: f32,
    /// 背景清屏色
    pub clear: [f32; 4],
}

impl SceneData {
    pub fn new(view_proj: Mat4, eye: Vec3, width_px: u32, height_px: u32) -> Self {
        Self {
            view_proj,
            eye,
            light_dir: Vec3::new(1.0, 0.0, 0.0),
            ambient: 0.12,
            spheres: Vec::new(),
            lines: Vec::new(),
            membrane_verts: Vec::new(),
            light_disk_verts: Vec::new(),
            light_r: 0.0,
            galaxies: Vec::new(),
            rings: Vec::new(),
            belt: Vec::new(),
            width_px: width_px.max(1),
            height_px: height_px.max(1),
            px_scale: 1.0,
            clear: [0.02, 0.025, 0.045, 1.0],
        }
    }

    /// 世界坐标（f64 AU）→ 相机相对 f32。
    pub fn rel(&self, world: Vec3) -> [f32; 3] {
        (world - self.eye).to_f32()
    }

    pub fn push_sphere(&mut self, world: Vec3, radius_au: f64, rgb: [u8; 3], emissive: f32) {
        let rel = self.rel(world);
        self.push_sphere_rel(rel, radius_au, rgb, emissive);
    }

    /// 带表面样式的球体（`style` 见 [`SphereInstance::style_pad`]）。
    pub fn push_sphere_styled(
        &mut self,
        world: Vec3,
        radius_au: f64,
        rgb: [u8; 3],
        emissive: f32,
        style: f32,
    ) {
        let rel = self.rel(world);
        self.push_sphere_rel_styled(rel, radius_au, rgb, emissive, style);
    }

    /// 已是相机相对坐标（天球装饰星用）。
    pub fn push_sphere_rel(&mut self, rel: [f32; 3], radius_au: f64, rgb: [u8; 3], emissive: f32) {
        self.push_sphere_rel_styled(rel, radius_au, rgb, emissive, 0.0);
    }

    /// 已是相机相对坐标 + 表面样式。
    pub fn push_sphere_rel_styled(
        &mut self,
        rel: [f32; 3],
        radius_au: f64,
        rgb: [u8; 3],
        emissive: f32,
        style: f32,
    ) {
        self.spheres.push(SphereInstance {
            pos_radius: [rel[0], rel[1], rel[2], radius_au.max(0.0) as f32],
            color_emissive: [
                rgb[0] as f32 / 255.0,
                rgb[1] as f32 / 255.0,
                rgb[2] as f32 / 255.0,
                emissive.clamp(0.0, 1.0),
            ],
            style_pad: [style.max(0.0), 0.0, 0.0, 0.0],
        });
    }

    pub fn push_line(&mut self, a: Vec3, b: Vec3, rgb: [u8; 3], alpha: f32) {
        let c = [
            rgb[0] as f32 / 255.0,
            rgb[1] as f32 / 255.0,
            rgb[2] as f32 / 255.0,
            alpha.clamp(0.0, 1.0),
        ];
        let pa = self.rel(a);
        let pb = self.rel(b);
        self.lines.push(LineVertex {
            pos: pa,
            _pad: 0.0,
            color: c,
        });
        self.lines.push(LineVertex {
            pos: pb,
            _pad: 0.0,
            color: c,
        });
    }

    /// 折线（轨道椭圆采样点）
    pub fn push_polyline(&mut self, pts: &[Vec3], rgb: [u8; 3], alpha: f32) {
        for w in pts.windows(2) {
            self.push_line(w[0], w[1], rgb, alpha);
        }
    }

    /// 黄道膜：覆盖 ±`half_au` 的黄道面四边形（两个三角形，恰好 6 个顶点）。
    /// 透明度、掠射提亮、径向淡出全在 shader 里按片元位置推算。
    pub fn push_membrane(&mut self, half_au: f64) {
        let h = half_au;
        let corners = [
            Vec3::new(-h, -h, 0.0),
            Vec3::new(h, -h, 0.0),
            Vec3::new(h, h, 0.0),
            Vec3::new(-h, h, 0.0),
        ];
        let rel = corners.map(|c| self.rel(c));
        for i in [0usize, 1, 2, 0, 2, 3] {
            self.membrane_verts.push(MembraneVertex { pos: rel[i] });
        }
    }

    /// 光速盘：覆盖 ±`r_au` 的黄道面四边形，片元按到太阳的世界距离裁成圆盘。
    /// 半径同时记进 `light_r` 供 shader 用；非有限/非正值直接忽略。
    pub fn push_light_disk(&mut self, r_au: f64) {
        if !r_au.is_finite() || r_au <= 0.0 {
            return;
        }
        let corners = [
            Vec3::new(-r_au, -r_au, 0.0),
            Vec3::new(r_au, -r_au, 0.0),
            Vec3::new(r_au, r_au, 0.0),
            Vec3::new(-r_au, r_au, 0.0),
        ];
        let rel = corners.map(|c| self.rel(c));
        for i in [0usize, 1, 2, 0, 2, 3] {
            self.light_disk_verts.push(MembraneVertex { pos: rel[i] });
        }
        self.light_r = r_au;
    }

    /// 星系贴片：盘面里的 `±a ±b` 正方形，拆成两个三角形（6 个顶点）。
    pub fn push_galaxy(&mut self, g: &GalaxyQuad) {
        let r = g.radius_au;
        if !(r.is_finite() && r > 0.0 && g.alpha > 0.0) {
            return;
        }
        let color = [
            f32::from(g.rgb[0]) / 255.0,
            f32::from(g.rgb[1]) / 255.0,
            f32::from(g.rgb[2]) / 255.0,
            g.alpha.clamp(0.0, 1.0),
        ];
        let params = [g.shape, g.seed, g.bar, g.detail.clamp(0.0, 1.0)];
        for (u, v) in [
            (-1.0f64, -1.0),
            (1.0, -1.0),
            (1.0, 1.0),
            (-1.0, -1.0),
            (1.0, 1.0),
            (-1.0, 1.0),
        ] {
            let corner = g.center + g.axis_a * (u * r) + g.axis_b * (v * r);
            let rel = self.rel(corner);
            self.galaxies.push(GalaxyVertex {
                pos: rel,
                uv: [u as f32, v as f32],
                color,
                params,
            });
        }
    }

    /// 环系：`bands` 里每条是 (内缘 km, 外缘 km, 不透明度)，`au_per_km` 把公里折成 AU
    /// （已含观赏模式的放大系数）。环面法线取 `axis_a × axis_b`。
    /// 参数是一整套环面描述（中心 + 两条轴 + 带表 + 折算 + 配色 + 分段），拆结构体反而绕。
    #[allow(clippy::too_many_arguments)]
    pub fn push_ring(
        &mut self,
        center: Vec3,
        axis_a: Vec3,
        axis_b: Vec3,
        bands: &[(f64, f64, f32)],
        au_per_km: f64,
        rgb: [u8; 3],
        segments: usize,
    ) {
        if !(au_per_km.is_finite() && au_per_km > 0.0) || segments < 3 {
            return;
        }
        let n = axis_a.cross(axis_b).normalized();
        let color = [
            f32::from(rgb[0]) / 255.0,
            f32::from(rgb[1]) / 255.0,
            f32::from(rgb[2]) / 255.0,
            1.0,
        ];
        let normal = [n.x as f32, n.y as f32, n.z as f32];
        let step = std::f64::consts::TAU / segments as f64;
        for &(r0_km, r1_km, opacity) in bands {
            let r0 = r0_km * au_per_km;
            let r1 = r1_km * au_per_km;
            if !(r1 > r0 && r0 > 0.0) || opacity <= 0.0 {
                continue;
            }
            for i in 0..segments {
                let a0 = i as f64 * step;
                let a1 = (i + 1) as f64 * step;
                let (s0, c0) = a0.sin_cos();
                let (s1, c1) = a1.sin_cos();
                let p = |r: f64, s: f64, c: f64| {
                    let w = center + axis_a * (r * c) + axis_b * (r * s);
                    let rel = self.rel(w);
                    RingVertex {
                        pos: [rel[0], rel[1], rel[2], 0.0],
                        normal_alpha: [normal[0], normal[1], normal[2], opacity.clamp(0.0, 1.0)],
                        color,
                    }
                };
                let v00 = p(r0, s0, c0);
                let v10 = p(r1, s0, c0);
                let v11 = p(r1, s1, c1);
                let v01 = p(r0, s1, c1);
                self.rings
                    .extend_from_slice(&[v00, v10, v11, v00, v11, v01]);
            }
        }
    }

    /// 小行星带的一粒。`brightness` 0~1，用来压住密集处的整体亮度。
    pub fn push_belt_point(&mut self, world: Vec3, brightness: f32) {
        let rel = self.rel(world);
        self.belt.push(BeltVertex {
            pos_bright: [rel[0], rel[1], rel[2], brightness.clamp(0.0, 1.0)],
        });
    }
}

/* ============================ 着色器 ============================ */

/// 行星环：一圈圈真实半径的环带，按颗粒层散射的规律着色。
///
/// - 光照：环是离散颗粒，正对太阳的一面与背对太阳的一面都会散射可见光，
///   所以用 `|dot(n, toSun)|` 而不是球体那种 `max(dot, 0)`（否则半圈凭空消失）。
/// - 前向散射：太阳躲在环背后时，薄环会突然变亮（土星环真实观测特征），
///   用 `pow(dot(view, -toSun), 8)` 提亮。
/// - 遮挡：环不写深度，但做深度测试，于是行星本体会遮住环的远侧。
const RING_WGSL: &str = r#"
struct Uniforms {
    view_proj: mat4x4<f32>,
    light_ambient: vec4<f32>,
    // xyz = 太阳的相机相对位置，w = 保留
    camera: vec4<f32>,
};
@group(0) @binding(0) var<uniform> u: Uniforms;

struct VsIn {
    @location(0) pos: vec3<f32>,
    @location(1) normal: vec3<f32>,
    @location(2) opacity: f32,
    @location(3) color: vec3<f32>,
};

struct VsOut {
    @builtin(position) clip: vec4<f32>,
    @location(0) normal: vec3<f32>,
    @location(1) to_sun: vec3<f32>,
    @location(2) view: vec3<f32>,
    @location(3) color: vec3<f32>,
    @location(4) opacity: f32,
};

@vertex
fn vs_main(in: VsIn) -> VsOut {
    var out: VsOut;
    out.clip = u.view_proj * vec4<f32>(in.pos, 1.0);
    out.normal = normalize(in.normal);
    out.color = in.color;
    out.opacity = in.opacity;
    out.to_sun = normalize(u.camera.xyz - in.pos);
    let l = length(in.pos);
    if l > 1e-20 {
        out.view = -in.pos / l;
    } else {
        out.view = out.normal;
    }
    return out;
}

@fragment
fn fs_main(in: VsOut) -> @location(0) vec4<f32> {
    let cos_i = abs(dot(in.normal, in.to_sun));
    let fwd = pow(max(dot(in.view, -in.to_sun), 0.0), 8.0);
    let lit = 0.28 + 0.72 * cos_i;
    let a = clamp(in.opacity * (lit + 0.55 * fwd), 0.0, 1.0);
    let c = min(in.color * (0.55 + 0.45 * cos_i) * (1.0 + 0.35 * fwd), vec3<f32>(1.0, 1.0, 1.0));
    return vec4<f32>(c, a);
}
"#;

/// 小行星带背景点：每粒实例化成一个固定像素直径的柔和圆点。
/// 真实小行星在屏幕上远小于 1 px，所以这里不按角径缩放，改按固定尺寸 + 亮度权重画，
/// 靠密度本身形成「带」的观感。
const BELT_WGSL: &str = r#"
struct Uniforms {
    view_proj: mat4x4<f32>,
    light_ambient: vec4<f32>,
    camera: vec4<f32>,
    // x = 画面宽(px), y = 高(px), z = 点直径(px), w = 保留
    screen: vec4<f32>,
};
@group(0) @binding(0) var<uniform> u: Uniforms;

struct VsIn {
    @location(0) pos: vec3<f32>,
    @location(1) bright: f32,
};

struct VsOut {
    @builtin(position) clip: vec4<f32>,
    @location(0) local: vec2<f32>,
    @location(1) bright: f32,
};

const QUAD_CORNER: array<vec2<f32>, 6> = array<vec2<f32>, 6>(
    vec2<f32>(-1.0, -1.0), vec2<f32>(1.0, -1.0), vec2<f32>(1.0, 1.0),
    vec2<f32>(-1.0, -1.0), vec2<f32>(1.0, 1.0), vec2<f32>(-1.0, 1.0),
);

@vertex
fn vs_main(@builtin(vertex_index) vi: u32, in: VsIn) -> VsOut {
    var out: VsOut;
    var clip = u.view_proj * vec4<f32>(in.pos, 1.0);
    if clip.w <= 0.0 {
        // 相机背后：丢到裁剪体外
        out.clip = vec4<f32>(0.0, 0.0, -2.0, 1.0);
        out.local = vec2<f32>(0.0, 0.0);
        out.bright = 0.0;
        return out;
    }
    // 六个角显式展开（不依赖对 const 数组的动态下标）
    var c = vec2<f32>(-1.0, -1.0);
    switch vi {
        case 1u: { c = vec2<f32>(1.0, -1.0); }
        case 2u: { c = vec2<f32>(1.0, 1.0); }
        case 3u: { c = vec2<f32>(-1.0, -1.0); }
        case 4u: { c = vec2<f32>(1.0, 1.0); }
        case 5u: { c = vec2<f32>(-1.0, 1.0); }
        default: { c = vec2<f32>(-1.0, -1.0); }
    }
    let half_px = u.screen.z * 0.5;
    let offset = vec2<f32>(half_px / u.screen.x, half_px / u.screen.y) * clip.w * 2.0;
    clip = vec4<f32>(clip.xy + c * offset, clip.z, clip.w);
    out.clip = clip;
    out.local = c;
    out.bright = in.bright;
    return out;
}

@fragment
fn fs_main(in: VsOut) -> @location(0) vec4<f32> {
    let r = length(in.local);
    if r > 1.0 {
        discard;
    }
    let edge = 1.0 - smoothstep(0.35, 1.0, r);
    let a = edge * 0.50 * in.bright;
    return vec4<f32>(0.86, 0.82, 0.73, a);
}
"#;

const SPHERE_WGSL: &str = r#"
struct Uniforms {
    view_proj: mat4x4<f32>,
    light_ambient: vec4<f32>,
    // xyz = 太阳的相机相对位置（= -eye），w = 保留
    camera: vec4<f32>,
};
@group(0) @binding(0) var<uniform> u: Uniforms;

struct VsIn {
    @location(0) pos: vec3<f32>,
    @location(1) normal: vec3<f32>,
    @location(2) i_pos: vec3<f32>,
    @location(3) i_radius: f32,
    @location(4) i_color: vec3<f32>,
    @location(5) i_emissive: f32,
    @location(6) i_style: f32,
};

struct VsOut {
    @builtin(position) clip: vec4<f32>,
    @location(0) normal: vec3<f32>,
    @location(1) color: vec3<f32>,
    @location(2) emissive: f32,
    @location(3) light_dir: vec3<f32>,
    // 物体空间单位球坐标（程序化表面图案的域）
    @location(4) obj: vec3<f32>,
    // 视线方向（相机相对空间里相机在原点）
    @location(5) view_dir: vec3<f32>,
    @location(6) @interpolate(flat) style: f32,
};

@vertex
fn vs_main(in: VsIn) -> VsOut {
    var out: VsOut;
    let world = in.i_pos + in.pos * in.i_radius;
    out.clip = u.view_proj * vec4<f32>(world, 1.0);
    out.normal = normalize(in.normal);
    out.color = in.i_color;
    out.emissive = in.i_emissive;
    out.obj = in.pos;
    out.style = in.i_style;
    let wl = length(world);
    if wl > 1e-20 {
        out.view_dir = -world / wl;
    } else {
        out.view_dir = normalize(in.normal);
    }
    // 每个天体单独算「指向太阳」的方向（太阳在世界原点）
    let sun_rel = u.camera.xyz;
    var ld = sun_rel - in.i_pos;
    let ld_len = length(ld);
    if ld_len > 1e-20 {
        out.light_dir = ld / ld_len;
    } else {
        out.light_dir = vec3<f32>(1.0, 0.0, 0.0);
    }
    return out;
}

/* ---- 程序化表面图案用的极简 3D 值噪声 ----
   不贴纹理：图案直接由物体空间单位球坐标求值，
   所以缩放/旋转/远近都不用管 UV 与资源加载。 */
fn hash31(p: vec3<f32>) -> f32 {
    var q = fract(p * 0.3183099 + vec3<f32>(0.71, 0.113, 0.419));
    q = q * 17.0;
    return fract(q.x * q.y * q.z * (q.x + q.y + q.z));
}

fn vnoise(p: vec3<f32>) -> f32 {
    let i = floor(p);
    let f = fract(p);
    let u = f * f * (3.0 - 2.0 * f);
    let c000 = hash31(i + vec3<f32>(0.0, 0.0, 0.0));
    let c100 = hash31(i + vec3<f32>(1.0, 0.0, 0.0));
    let c010 = hash31(i + vec3<f32>(0.0, 1.0, 0.0));
    let c110 = hash31(i + vec3<f32>(1.0, 1.0, 0.0));
    let c001 = hash31(i + vec3<f32>(0.0, 0.0, 1.0));
    let c101 = hash31(i + vec3<f32>(1.0, 0.0, 1.0));
    let c011 = hash31(i + vec3<f32>(0.0, 1.0, 1.0));
    let c111 = hash31(i + vec3<f32>(1.0, 1.0, 1.0));
    let x00 = mix(c000, c100, u.x);
    let x10 = mix(c010, c110, u.x);
    let x01 = mix(c001, c101, u.x);
    let x11 = mix(c011, c111, u.x);
    let y0 = mix(x00, x10, u.y);
    let y1 = mix(x01, x11, u.y);
    return mix(y0, y1, u.z);
}

fn fbm(p: vec3<f32>) -> f32 {
    var v = 0.0;
    var a = 0.5;
    var q = p;
    for (var i = 0; i < 4; i = i + 1) {
        v = v + a * vnoise(q);
        q = q * 2.03 + vec3<f32>(1.7, 9.2, 4.4);
        a = a * 0.5;
    }
    return v;
}

/// 地球型：海陆 + 冰盖 + 云层。返回 sRGB 颜色。
fn earth_surface(o: vec3<f32>) -> vec3<f32> {
    let cont = fbm(o * 2.4 + vec3<f32>(11.3, 5.1, 9.7));
    let land = smoothstep(0.495, 0.535, cont);
    let ocean = mix(
        vec3<f32>(0.035, 0.10, 0.26),
        vec3<f32>(0.09, 0.24, 0.45),
        smoothstep(0.30, 0.50, cont),
    );
    let green = vec3<f32>(0.11, 0.28, 0.09);
    let dry = vec3<f32>(0.44, 0.37, 0.21);
    let land_c = mix(green, dry, smoothstep(0.54, 0.72, cont));
    var surf = mix(ocean, land_c, land);
    // 冰盖：两极白
    let ice = smoothstep(0.87, 0.97, abs(o.z));
    surf = mix(surf, vec3<f32>(0.93, 0.96, 1.0), ice);
    // 云：偏白的薄层
    let cl = smoothstep(0.50, 0.70, fbm(o * 4.6 + vec3<f32>(31.0, 2.0, 17.0)));
    surf = mix(surf, vec3<f32>(0.97, 0.98, 1.0), cl * 0.62);
    return surf;
}

/// 岩石型：斑驳 + 陨石坑暗斑 + 极冠。
fn rocky_surface(o: vec3<f32>, base: vec3<f32>) -> vec3<f32> {
    let m1 = fbm(o * 4.6 + vec3<f32>(2.0, 9.0, 4.0));
    let m2 = fbm(o * 13.0 + vec3<f32>(7.0, 1.0, 5.0));
    var surf = base * (0.70 + 0.62 * m1) * (0.86 + 0.30 * m2);
    // 坑：小而深的暗斑
    let pit = smoothstep(0.62, 0.80, m2);
    surf = surf * (1.0 - 0.30 * pit);
    let ice = smoothstep(0.90, 0.99, abs(o.z));
    surf = mix(surf, vec3<f32>(0.90, 0.93, 0.98), ice * 0.75);
    return surf;
}

/// 气态型：纬度带纹 + 纬向拉伸的湍流。
fn gas_surface(o: vec3<f32>, base: vec3<f32>) -> vec3<f32> {
    // 湍流沿 z 拉长（气态行星的带纹是纬向的），再拿它去扰动正弦带纹
    let turb = fbm(vec3<f32>(o.x * 2.2, o.y * 2.2, o.z * 8.5) + vec3<f32>(5.0, 3.0, 8.0));
    let band = sin(o.z * 30.0 + 4.5 * turb + 1.6 * sin(o.z * 9.0));
    let t = 0.5 + 0.5 * band;
    // 暗带压深、亮带提亮，靠对比度而不是加亮度来"像"
    var surf = mix(base * 0.70, base * 1.24, t);
    surf = surf * (0.88 + 0.22 * turb);
    return surf;
}

@fragment
fn fs_main(in: VsOut) -> @location(0) vec4<f32> {
    let n = normalize(in.normal);
    let light_dir = normalize(in.light_dir);
    let ndl = max(dot(n, light_dir), 0.0);
    let ambient = u.light_ambient.w;

    let o = normalize(in.obj);
    var surf = in.color;
    var rim_c = vec3<f32>(0.0);
    var rim_a = 0.0;

    if in.style > 0.5 && in.style < 1.5 {
        surf = earth_surface(o);
        rim_c = vec3<f32>(0.30, 0.60, 1.0);
        rim_a = 0.55;
    } else if in.style > 1.5 && in.style < 2.5 {
        surf = rocky_surface(o, in.color);
        rim_c = in.color * 0.7;
        rim_a = 0.18;
    } else if in.style > 2.5 && in.style < 3.5 {
        surf = gas_surface(o, in.color);
        rim_c = in.color;
        rim_a = 0.30;
    }

    // 有表面图案的天体（行星/卫星）抬高环境光：真实比例下夜面几乎全黑，
    // 但这是一张"看球"的地图，暗面留一点轮廓才认得出是地球还是火星。
    let amb = select(ambient, 0.30, in.style > 0.5);
    var c = surf * (amb + (1.0 - amb) * ndl);

    // 边缘辉光（大气/表面的散射感），只在受光侧明显
    let v = normalize(in.view_dir);
    let fres = pow(1.0 - max(dot(n, v), 0.0), 3.0);
    c = c + rim_c * rim_a * fres * (0.20 + 0.80 * ndl);

    // 自发光（太阳/装饰星）：直接提亮到色值之上
    c = mix(c, in.color * 1.35, in.emissive);
    return vec4<f32>(c, 1.0);
}
"#;

const LINE_WGSL: &str = r#"
struct Uniforms {
    view_proj: mat4x4<f32>,
    light_ambient: vec4<f32>,
    camera: vec4<f32>,
};
@group(0) @binding(0) var<uniform> u: Uniforms;

struct VsIn {
    @location(0) pos: vec3<f32>,
    @location(1) color: vec4<f32>,
};

struct VsOut {
    @builtin(position) clip: vec4<f32>,
    @location(0) color: vec4<f32>,
};

@vertex
fn vs_main(in: VsIn) -> VsOut {
    var out: VsOut;
    out.clip = u.view_proj * vec4<f32>(in.pos, 1.0);
    out.color = in.color;
    return out;
}

@fragment
fn fs_main(in: VsOut) -> @location(0) vec4<f32> {
    return in.color;
}
"#;

/// 黄道膜：几乎透明的黄道平面。
/// 观感全在 shader 里按片元世界位置推算——
/// 径向软边（太阳系盘）+ 掠射角提亮（菲涅尔感，穿越薄纱的主要来源）+ 相机贴面时整体轻提亮。
const MEMBRANE_WGSL: &str = r#"
struct Uniforms {
    view_proj: mat4x4<f32>,
    light_ambient: vec4<f32>,
    // xyz = 太阳的相机相对位置（= -eye），w = 保留
    camera: vec4<f32>,
};
@group(0) @binding(0) var<uniform> u: Uniforms;

// 径向淡出：R_IN 内全强度，R_OUT 外归零（须与 draw.rs 的 MEMBRANE_HALF_AU 协调）
const R_IN: f32 = 130.0;
const R_OUT: f32 = 2000.0;
// 强度三档（整体调浅过一轮：原来 0.05/0.26/0.20 被反馈"颜色太深"）
const BASE: f32 = 0.028;
const BAND: f32 = 0.15;
const PROX: f32 = 0.11;

struct VsIn {
    @location(0) pos: vec3<f32>,
};

struct VsOut {
    @builtin(position) clip: vec4<f32>,
    @location(0) rel: vec3<f32>,
};

@vertex
fn vs_main(in: VsIn) -> VsOut {
    var out: VsOut;
    out.clip = u.view_proj * vec4<f32>(in.pos, 1.0);
    out.rel = in.pos;
    return out;
}

@fragment
fn fs_main(in: VsOut) -> @location(0) vec4<f32> {
    // 世界位置（膜在黄道面 z=0）：world = rel + eye = rel - sun_rel
    let sun_rel = u.camera.xyz;
    let world = in.rel - sun_rel;
    let r = length(world.xy);

    // 径向淡出：太阳系盘的软边缘，远于 R_OUT 完全透明
    let radial = 1.0 - smoothstep(R_IN, R_OUT, r);
    if radial <= 0.002 {
        discard;
    }

    // 掠射角提亮：视线越贴面，膜越"起雾"——旋转/穿越时亮带扫过屏幕
    let v = -in.rel;
    let vl = max(length(v), 1e-20);
    let grazing = 1.0 - abs(v.z / vl);
    let fresnel = grazing * grazing * grazing;

    // 相机贴近黄道面时整体轻提亮（穿越瞬间的"擦过薄纱"）
    let eye_z = abs(sun_rel.z);
    let cam_dist = max(length(sun_rel), 1e-20);
    let t = eye_z / (0.22 * cam_dist);
    let prox = exp(-t * t);

    // 近日轻微致密，给内太阳系一点方向感（权重刻意压低，别把盘心染深）
    let core = 0.35 * exp(-r / 260.0);

    let alpha = radial * (BASE + BAND * fresnel + PROX * prox * (0.35 + 0.65 * fresnel) + core * BASE);
    return vec4<f32>(vec3<f32>(0.76, 0.85, 1.0), clamp(alpha, 0.0, 0.45));
}
"#;

/// 光速演示：以太阳为心、半径 = 光已走距离的金黄色半透明圆盘。
/// 半径经 `u.camera.w`（保留位）传入；外缘波前提亮，体现"光刚扫到这里"。
/// 顶点是覆盖 ±半径的四边形，片元按世界距离裁出内切圆盘——半径再大也只多 6 个顶点。
const LIGHT_DISK_WGSL: &str = r#"
struct Uniforms {
    view_proj: mat4x4<f32>,
    light_ambient: vec4<f32>,
    // xyz = 太阳的相机相对位置（= -eye），w = 光速盘半径(AU)
    camera: vec4<f32>,
};
@group(0) @binding(0) var<uniform> u: Uniforms;

struct VsIn {
    @location(0) pos: vec3<f32>,
};
struct VsOut {
    @builtin(position) clip: vec4<f32>,
    @location(0) rel: vec3<f32>,
};

@vertex
fn vs_main(in: VsIn) -> VsOut {
    var out: VsOut;
    out.clip = u.view_proj * vec4<f32>(in.pos, 1.0);
    out.rel = in.pos;
    return out;
}

@fragment
fn fs_main(in: VsOut) -> @location(0) vec4<f32> {
    let light_r = u.camera.w;
    if (light_r <= 0.0) {
        discard;
    }
    // 世界位置（盘在黄道面 z=0）：world = rel - sun_rel
    let sun_rel = u.camera.xyz;
    let world = in.rel - sun_rel;
    let t = length(world.xy) / light_r;
    if (t > 1.0) {
        discard; // 圆外透明，四边形自动裁成内切圆盘
    }
    // 波前亮带：外缘 12% 提亮，盘内均匀淡金
    let front = smoothstep(0.88, 1.0, t);
    let gold = mix(vec3<f32>(1.0, 0.72, 0.22), vec3<f32>(1.0, 0.92, 0.58), front);
    let alpha = 0.10 + 0.42 * front;
    return vec4<f32>(gold, clamp(alpha, 0.0, 0.6));
}
"#;

/// 星系盘：一张躺在盘面里的贴片，外观全部由 shader 按**盘面坐标** `uv` 现算。
///
/// 不贴纹理：旋臂（对数螺线）、核球、尘带、HII 区、棒都是程序化图案，
/// 所以任意倾角、任意远近都保持正确透视——插值出来的 `uv` 是透视正确的，
/// 盘面倾斜时图案自然被压扁，而表面亮度不变（和真实星系一致）。
/// `params`：x = 外观编号（0 旋涡 / 1 麦哲伦型 / 2 椭圆 / 3 矮星系），
/// y = 种子，z = 棒长，w = 细节档（屏幕上太小时抹平碎块）。
const GALAXY_WGSL: &str = r#"
struct Uniforms {
    view_proj: mat4x4<f32>,
    light_ambient: vec4<f32>,
    camera: vec4<f32>,
};
@group(0) @binding(0) var<uniform> u: Uniforms;

struct VsIn {
    @location(0) pos: vec3<f32>,
    @location(1) uv: vec2<f32>,
    @location(2) color: vec4<f32>,
    @location(3) params: vec4<f32>,
};

struct VsOut {
    @builtin(position) clip: vec4<f32>,
    @location(0) uv: vec2<f32>,
    @location(1) color: vec4<f32>,
    @location(2) params: vec4<f32>,
};

@vertex
fn vs_main(in: VsIn) -> VsOut {
    var out: VsOut;
    out.clip = u.view_proj * vec4<f32>(in.pos, 1.0);
    out.uv = in.uv;
    out.color = in.color;
    out.params = in.params;
    return out;
}

/* ---- 2D 值噪声（盘面坐标域，不随视角变） ---- */
fn hash21(p: vec2<f32>) -> f32 {
    // 不用 `fract(sin(...) * 大数)`：GPU 上 sin 的精度不够，会沿坐标轴出细缝
    var p3 = fract(vec3<f32>(p.xyx) * 0.1031);
    p3 = p3 + vec3<f32>(dot(p3, p3.yzx + 33.33));
    return fract((p3.x + p3.y) * p3.z);
}

fn vnoise2(p: vec2<f32>) -> f32 {
    let i = floor(p);
    let f = fract(p);
    let ux = f.x * f.x * (3.0 - 2.0 * f.x);
    let uy = f.y * f.y * (3.0 - 2.0 * f.y);
    let a = hash21(i);
    let b = hash21(i + vec2<f32>(1.0, 0.0));
    let c = hash21(i + vec2<f32>(0.0, 1.0));
    let d = hash21(i + vec2<f32>(1.0, 1.0));
    return mix(mix(a, b, ux), mix(c, d, ux), uy);
}

fn fbm2(p0: vec2<f32>) -> f32 {
    var v = 0.0;
    var a = 0.5;
    var p = p0;
    for (var k = 0; k < 4; k = k + 1) {
        v = v + a * vnoise2(p);
        p = p * 2.07 + vec2<f32>(3.1, 1.7);
        a = a * 0.5;
    }
    return v;
}

/// 星系自己的色调只占一半：主体仍是「核暖、臂冷」的通用渐变。
fn tinted(c: vec3<f32>, tint: vec3<f32>) -> vec3<f32> {
    return mix(c, c * tint * 1.3, 0.5);
}

/// 一张盘在盘面坐标 `uv` 处的颜色与不透明度。
fn galaxy(uv: vec2<f32>, tint: vec3<f32>, params: vec4<f32>) -> vec4<f32> {
    let shape = params.x;
    let seed = params.y;
    let bar = params.z;
    let detail = params.w;
    let r = length(uv);
    if (r >= 1.0) {
        return vec4<f32>(0.0);
    }
    let warm = vec3<f32>(1.0, 0.90, 0.74);
    let cool = vec3<f32>(0.70, 0.79, 1.0);
    let off = vec2<f32>(seed * 17.31, seed * 9.13);

    if (shape < 0.5) {
        // ---- 旋涡星系 ----
        // 指数盘 + 软边
        let disk = exp(-r * 2.3) * (1.0 - smoothstep(0.86, 1.0, r));
        // 两条对数旋臂，再叠一组更弱的臂间细臂
        let wind = 4.6;
        let ph = 2.0 * atan2(uv.y, uv.x) - wind * log(r + 0.12) + seed * 6.2831853;
        var arm = 0.5 + 0.5 * cos(ph);
        arm = arm * arm * arm;
        var arm4 = 0.5 + 0.5 * cos(2.0 * ph);
        arm4 = arm4 * arm4 * arm4 * arm4 * arm4 * arm4 * 0.5;
        // 旋臂上的碎块（星团 / HII 区）：只在屏幕够大时出现
        let clump = fbm2(uv * 8.5 + off);
        let clumpy = arm * (0.25 + 1.9 * clump) + arm4 * (0.3 + 1.2 * clump);
        let arms = mix(arm + arm4, clumpy, detail);
        // 尘带：贴在旋臂内侧的暗线
        var dust = 0.5 + 0.5 * cos(ph + 0.85);
        dust = dust * dust * dust * dust * dust * dust;
        dust = dust * smoothstep(0.12, 0.28, r) * (1.0 - smoothstep(0.70, 0.92, r))
            * detail * (0.4 + 0.9 * fbm2(uv * 11.0 - off));
        // 核球 + 核 + 棒
        let bulge = exp(-(r * r) / 0.010);
        let nucleus = exp(-(r * r) / 0.0008);
        var bar_i = 0.0;
        if (bar > 0.01) {
            let bu = uv.x / (bar * 0.60);
            let bv = uv.y / (bar * 0.20);
            bar_i = exp(-bu * bu - bv * bv);
        }
        // 偏粉的恒星形成区，缀在旋臂上
        let hii = smoothstep(0.68, 0.76, fbm2(uv * 19.0 + off * 1.7))
            * arms * detail * smoothstep(0.14, 0.25, r);
        let radial = smoothstep(0.04, 0.55, r);
        let col = tinted(mix(warm, cool, radial), tint);
        let i = disk * (0.55 + 1.15 * arms) * (1.0 - 0.62 * dust)
            + 1.05 * bulge + 1.6 * nucleus + 0.8 * bar_i;
        let c = col * i + hii * vec3<f32>(0.95, 0.55, 0.75) * 0.45 * disk;
        let a = clamp(i * 1.5 + hii * 0.4, 0.0, 1.0);
        return vec4<f32>(clamp(c, vec3<f32>(0.0), vec3<f32>(1.0)), a);
    } else if (shape < 1.5) {
        // ---- 麦哲伦型不规则星系：偏心的棒 + 零散亮斑，没有清晰旋臂 ----
        let disk = exp(-r * 2.6) * (1.0 - smoothstep(0.60, 1.0, r));
        let q = uv - vec2<f32>(0.10, -0.05);
        let bu = q.x / 0.30;
        let bv = q.y / 0.085;
        let bar_i = exp(-bu * bu - bv * bv);
        let n1 = fbm2(uv * 4.2 + off);
        let blotch = smoothstep(0.34, 0.80, n1 + 0.35 * bar_i);
        let knots = smoothstep(0.70, 0.77, fbm2(uv * 15.0 + off * 2.3));
        let radial = smoothstep(0.0, 0.6, r);
        let col = tinted(mix(vec3<f32>(1.0, 0.92, 0.80), cool, radial * 0.85), tint);
        let i = 0.42 * disk + 1.05 * disk * blotch * mix(0.75, 1.0, detail)
            + 0.40 * bar_i + 0.90 * knots * disk * detail;
        let hii = knots * smoothstep(0.45, 0.60, n1) * detail;
        let c = col * i * 1.10 + hii * vec3<f32>(0.95, 0.55, 0.70) * 0.45;
        return vec4<f32>(clamp(c, vec3<f32>(0.0), vec3<f32>(1.0)), clamp(i * 1.5, 0.0, 1.0));
    } else if (shape < 2.5) {
        // ---- 椭圆星系：平滑的光晕 + 亮核 ----
        let i = exp(-r * 3.2) * (1.0 - smoothstep(0.55, 1.0, r)) + 0.9 * exp(-(r * r) / 0.0025);
        let col = tinted(mix(vec3<f32>(1.0, 0.93, 0.80), vec3<f32>(0.86, 0.88, 1.0), smoothstep(0.0, 0.7, r)), tint);
        return vec4<f32>(clamp(col * i * 1.25, vec3<f32>(0.0), vec3<f32>(1.0)), clamp(i, 0.0, 1.0));
    }
    // ---- 矮椭球星系：又暗又弥散 ----
    let i = 0.60 * exp(-r * 2.8) * (1.0 - smoothstep(0.55, 1.0, r))
        * (0.85 + 0.5 * fbm2(uv * 6.0 + off) * detail);
    let col = tinted(mix(vec3<f32>(1.0, 0.94, 0.84), vec3<f32>(0.88, 0.90, 1.0), smoothstep(0.0, 0.7, r)), tint);
    return vec4<f32>(clamp(col * i * 1.3, vec3<f32>(0.0), vec3<f32>(1.0)), clamp(i * 1.2, 0.0, 1.0));
}

@fragment
fn fs_main(in: VsOut) -> @location(0) vec4<f32> {
    var c = galaxy(in.uv, in.color.rgb, in.params);
    c.a = c.a * in.color.a;
    if (c.a < 0.004) {
        discard;
    }
    return c;
}
"#;

const BLIT_WGSL: &str = r#"
@group(0) @binding(0) var tex: texture_2d<f32>;
@group(0) @binding(1) var samp: sampler;

struct VsOut {
    @builtin(position) clip: vec4<f32>,
    @location(0) uv: vec2<f32>,
};

@vertex
fn vs_main(@builtin(vertex_index) vi: u32) -> VsOut {
    // 全屏四边形（三角带 4 点），NDC 正好覆盖回调视口
    var pos = array<vec2<f32>, 4>(
        vec2<f32>(-1.0, -1.0),
        vec2<f32>( 1.0, -1.0),
        vec2<f32>(-1.0,  1.0),
        vec2<f32>( 1.0,  1.0),
    );
    var out: VsOut;
    let p = pos[vi];
    out.clip = vec4<f32>(p, 0.0, 1.0);
    out.uv = vec2<f32>((p.x + 1.0) * 0.5, (1.0 - p.y) * 0.5);
    return out;
}

@fragment
fn fs_main(in: VsOut) -> @location(0) vec4<f32> {
    return textureSample(tex, samp, in.uv);
}
"#;

/* ============================ GPU 资源 ============================ */

#[repr(C)]
#[derive(Clone, Copy, bytemuck::Pod, bytemuck::Zeroable)]
struct SphereVertex {
    pos: [f32; 3],
    normal: [f32; 3],
}

fn build_sphere_mesh(segments: u32) -> (Vec<SphereVertex>, Vec<u32>) {
    let seg = segments.max(6);
    let mut verts = Vec::new();
    let mut idx = Vec::new();
    for iy in 0..=seg {
        let v = iy as f32 / seg as f32;
        let phi = v * std::f32::consts::PI;
        for ix in 0..=seg {
            let u = ix as f32 / seg as f32;
            let theta = u * std::f32::consts::TAU;
            let n = [phi.sin() * theta.cos(), phi.sin() * theta.sin(), phi.cos()];
            verts.push(SphereVertex { pos: n, normal: n });
        }
    }
    let stride = seg + 1;
    for iy in 0..seg {
        for ix in 0..seg {
            let a = iy * stride + ix;
            let b = a + stride;
            idx.extend_from_slice(&[a, b, a + 1, a + 1, b, b + 1]);
        }
    }
    (verts, idx)
}

/// 常驻 GPU 状态（管线、网格、离屏目标）。挂在 CallbackResources 上。
pub struct GpuState {
    #[allow(dead_code)]
    target_format: wgpu::TextureFormat,
    sphere_pipeline: wgpu::RenderPipeline,
    line_pipeline: wgpu::RenderPipeline,
    membrane_pipeline: wgpu::RenderPipeline,
    light_disk_pipeline: wgpu::RenderPipeline,
    galaxy_pipeline: wgpu::RenderPipeline,
    ring_pipeline: wgpu::RenderPipeline,
    belt_pipeline: wgpu::RenderPipeline,
    blit_pipeline: wgpu::RenderPipeline,
    uniform_buf: wgpu::Buffer,
    uniform_bind: wgpu::BindGroup,
    blit_bind_layout: wgpu::BindGroupLayout,
    sphere_vb: wgpu::Buffer,
    sphere_ib: wgpu::Buffer,
    sphere_index_count: u32,
    instance_buf: wgpu::Buffer,
    instance_capacity: u32,
    line_buf: wgpu::Buffer,
    line_capacity: u32,
    membrane_buf: wgpu::Buffer,
    light_disk_buf: wgpu::Buffer,
    galaxy_buf: wgpu::Buffer,
    galaxy_capacity: u32,
    ring_buf: wgpu::Buffer,
    ring_capacity: u32,
    belt_buf: wgpu::Buffer,
    belt_capacity: u32,
    color_tex: wgpu::Texture,
    color_view: wgpu::TextureView,
    depth_tex: wgpu::Texture,
    depth_view: wgpu::TextureView,
    blit_bind: wgpu::BindGroup,
    sampler: wgpu::Sampler,
    tex_w: u32,
    tex_h: u32,
}

impl GpuState {
    pub fn new(device: &wgpu::Device, target_format: wgpu::TextureFormat) -> Self {
        let sphere_shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("sphere"),
            source: wgpu::ShaderSource::Wgsl(SPHERE_WGSL.into()),
        });
        let line_shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("line"),
            source: wgpu::ShaderSource::Wgsl(LINE_WGSL.into()),
        });
        let membrane_shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("membrane"),
            source: wgpu::ShaderSource::Wgsl(MEMBRANE_WGSL.into()),
        });
        let light_disk_shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("light_disk"),
            source: wgpu::ShaderSource::Wgsl(LIGHT_DISK_WGSL.into()),
        });
        let galaxy_shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("galaxy"),
            source: wgpu::ShaderSource::Wgsl(GALAXY_WGSL.into()),
        });
        let blit_shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("blit"),
            source: wgpu::ShaderSource::Wgsl(BLIT_WGSL.into()),
        });
        let ring_shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("ring"),
            source: wgpu::ShaderSource::Wgsl(RING_WGSL.into()),
        });
        let belt_shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("belt"),
            source: wgpu::ShaderSource::Wgsl(BELT_WGSL.into()),
        });

        let uniform_layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("uniforms"),
            entries: &[wgpu::BindGroupLayoutEntry {
                binding: 0,
                visibility: wgpu::ShaderStages::VERTEX_FRAGMENT,
                ty: wgpu::BindingType::Buffer {
                    ty: wgpu::BufferBindingType::Uniform,
                    has_dynamic_offset: false,
                    min_binding_size: None,
                },
                count: None,
            }],
        });

        let blit_bind_layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("blit"),
            entries: &[
                wgpu::BindGroupLayoutEntry {
                    binding: 0,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Texture {
                        sample_type: wgpu::TextureSampleType::Float { filterable: true },
                        view_dimension: wgpu::TextureViewDimension::D2,
                        multisampled: false,
                    },
                    count: None,
                },
                wgpu::BindGroupLayoutEntry {
                    binding: 1,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Sampler(wgpu::SamplerBindingType::Filtering),
                    count: None,
                },
            ],
        });

        let sphere_pipeline_layout =
            device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
                label: Some("sphere"),
                bind_group_layouts: &[Some(&uniform_layout)],
                immediate_size: 0,
            });
        let line_pipeline_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("line"),
            bind_group_layouts: &[Some(&uniform_layout)],
            immediate_size: 0,
        });
        let blit_pipeline_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("blit"),
            bind_group_layouts: &[Some(&blit_bind_layout)],
            immediate_size: 0,
        });

        let depth_state = wgpu::DepthStencilState {
            format: wgpu::TextureFormat::Depth32Float,
            depth_write_enabled: Some(true),
            depth_compare: Some(wgpu::CompareFunction::LessEqual),
            stencil: wgpu::StencilState::default(),
            bias: wgpu::DepthBiasState::default(),
        };

        // 单位球网格（位置+法线交叠布局）
        let (sverts, sind) = build_sphere_mesh(20);
        let sphere_vb = device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
            label: Some("sphere_vb"),
            contents: bytemuck::cast_slice(&sverts),
            usage: wgpu::BufferUsages::VERTEX,
        });
        let sphere_ib = device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
            label: Some("sphere_ib"),
            contents: bytemuck::cast_slice(&sind),
            usage: wgpu::BufferUsages::INDEX,
        });

        let sphere_pipeline = device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
            label: Some("sphere_pipeline"),
            layout: Some(&sphere_pipeline_layout),
            vertex: wgpu::VertexState {
                module: &sphere_shader,
                entry_point: Some("vs_main"),
                compilation_options: Default::default(),
                buffers: &[
                    Some(wgpu::VertexBufferLayout {
                        array_stride: std::mem::size_of::<SphereVertex>() as u64,
                        step_mode: wgpu::VertexStepMode::Vertex,
                        attributes: &wgpu::vertex_attr_array![0 => Float32x3, 1 => Float32x3],
                    }),
                    Some(wgpu::VertexBufferLayout {
                        array_stride: std::mem::size_of::<SphereInstance>() as u64,
                        step_mode: wgpu::VertexStepMode::Instance,
                        attributes: &wgpu::vertex_attr_array![
                            2 => Float32x3,
                            3 => Float32,
                            4 => Float32x3,
                            5 => Float32,
                            6 => Float32
                        ],
                    }),
                ],
            },
            fragment: Some(wgpu::FragmentState {
                module: &sphere_shader,
                entry_point: Some("fs_main"),
                compilation_options: Default::default(),
                targets: &[Some(wgpu::ColorTargetState {
                    format: wgpu::TextureFormat::Rgba8Unorm,
                    blend: None,
                    write_mask: wgpu::ColorWrites::ALL,
                })],
            }),
            primitive: wgpu::PrimitiveState {
                topology: wgpu::PrimitiveTopology::TriangleList,
                cull_mode: Some(wgpu::Face::Back),
                ..Default::default()
            },
            depth_stencil: Some(depth_state.clone()),
            multisample: Default::default(),
            multiview_mask: None,
            cache: None,
        });

        let line_pipeline = device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
            label: Some("line_pipeline"),
            layout: Some(&line_pipeline_layout),
            vertex: wgpu::VertexState {
                module: &line_shader,
                entry_point: Some("vs_main"),
                compilation_options: Default::default(),
                buffers: &[Some(wgpu::VertexBufferLayout {
                    array_stride: std::mem::size_of::<LineVertex>() as u64,
                    step_mode: wgpu::VertexStepMode::Vertex,
                    attributes: &wgpu::vertex_attr_array![0 => Float32x3, 1 => Float32x4],
                })],
            },
            fragment: Some(wgpu::FragmentState {
                module: &line_shader,
                entry_point: Some("fs_main"),
                compilation_options: Default::default(),
                targets: &[Some(wgpu::ColorTargetState {
                    format: wgpu::TextureFormat::Rgba8Unorm,
                    blend: Some(wgpu::BlendState::ALPHA_BLENDING),
                    write_mask: wgpu::ColorWrites::ALL,
                })],
            }),
            primitive: wgpu::PrimitiveState {
                topology: wgpu::PrimitiveTopology::LineList,
                ..Default::default()
            },
            depth_stencil: Some(wgpu::DepthStencilState {
                depth_write_enabled: Some(false),
                ..depth_state.clone()
            }),
            multisample: Default::default(),
            multiview_mask: None,
            cache: None,
        });

        // 黄道膜：双面三角形、深度测试但不写深度（被近处天体正确遮挡）
        let membrane_pipeline = device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
            label: Some("membrane_pipeline"),
            layout: Some(&line_pipeline_layout),
            vertex: wgpu::VertexState {
                module: &membrane_shader,
                entry_point: Some("vs_main"),
                compilation_options: Default::default(),
                buffers: &[Some(wgpu::VertexBufferLayout {
                    array_stride: std::mem::size_of::<MembraneVertex>() as u64,
                    step_mode: wgpu::VertexStepMode::Vertex,
                    attributes: &wgpu::vertex_attr_array![0 => Float32x3],
                })],
            },
            fragment: Some(wgpu::FragmentState {
                module: &membrane_shader,
                entry_point: Some("fs_main"),
                compilation_options: Default::default(),
                targets: &[Some(wgpu::ColorTargetState {
                    format: wgpu::TextureFormat::Rgba8Unorm,
                    blend: Some(wgpu::BlendState::ALPHA_BLENDING),
                    write_mask: wgpu::ColorWrites::ALL,
                })],
            }),
            primitive: wgpu::PrimitiveState {
                topology: wgpu::PrimitiveTopology::TriangleList,
                cull_mode: None, // 双面：相机可从黄道面上下两侧穿越
                ..Default::default()
            },
            depth_stencil: Some(wgpu::DepthStencilState {
                depth_write_enabled: Some(false),
                ..depth_state.clone()
            }),
            multisample: Default::default(),
            multiview_mask: None,
            cache: None,
        });

        // 光速盘：与黄道膜同布局/同几何格式，独立管线（不受膜的开关与近景剔除影响）。
        let light_disk_pipeline = device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
            label: Some("light_disk_pipeline"),
            layout: Some(&line_pipeline_layout),
            vertex: wgpu::VertexState {
                module: &light_disk_shader,
                entry_point: Some("vs_main"),
                compilation_options: Default::default(),
                buffers: &[Some(wgpu::VertexBufferLayout {
                    array_stride: std::mem::size_of::<MembraneVertex>() as u64,
                    step_mode: wgpu::VertexStepMode::Vertex,
                    attributes: &wgpu::vertex_attr_array![0 => Float32x3],
                })],
            },
            fragment: Some(wgpu::FragmentState {
                module: &light_disk_shader,
                entry_point: Some("fs_main"),
                compilation_options: Default::default(),
                targets: &[Some(wgpu::ColorTargetState {
                    format: wgpu::TextureFormat::Rgba8Unorm,
                    blend: Some(wgpu::BlendState::ALPHA_BLENDING),
                    write_mask: wgpu::ColorWrites::ALL,
                })],
            }),
            primitive: wgpu::PrimitiveState {
                topology: wgpu::PrimitiveTopology::TriangleList,
                cull_mode: None,
                ..Default::default()
            },
            depth_stencil: Some(wgpu::DepthStencilState {
                depth_write_enabled: Some(false),
                ..depth_state.clone()
            }),
            multisample: Default::default(),
            multiview_mask: None,
            cache: None,
        });

        // 星系贴片：双面、透明混合；做深度测试（被近处天体遮挡）但不写深度。
        let galaxy_pipeline = device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
            label: Some("galaxy_pipeline"),
            layout: Some(&line_pipeline_layout),
            vertex: wgpu::VertexState {
                module: &galaxy_shader,
                entry_point: Some("vs_main"),
                compilation_options: Default::default(),
                buffers: &[Some(wgpu::VertexBufferLayout {
                    array_stride: std::mem::size_of::<GalaxyVertex>() as u64,
                    step_mode: wgpu::VertexStepMode::Vertex,
                    attributes: &wgpu::vertex_attr_array![
                        0 => Float32x3,
                        1 => Float32x2,
                        2 => Float32x4,
                        3 => Float32x4
                    ],
                })],
            },
            fragment: Some(wgpu::FragmentState {
                module: &galaxy_shader,
                entry_point: Some("fs_main"),
                compilation_options: Default::default(),
                targets: &[Some(wgpu::ColorTargetState {
                    format: wgpu::TextureFormat::Rgba8Unorm,
                    blend: Some(wgpu::BlendState::ALPHA_BLENDING),
                    write_mask: wgpu::ColorWrites::ALL,
                })],
            }),
            primitive: wgpu::PrimitiveState {
                topology: wgpu::PrimitiveTopology::TriangleList,
                cull_mode: None, // 双面：盘的正面反面都要能看
                ..Default::default()
            },
            depth_stencil: Some(wgpu::DepthStencilState {
                depth_write_enabled: Some(false),
                ..depth_state.clone()
            }),
            multisample: Default::default(),
            multiview_mask: None,
            cache: None,
        });

        // 行星环：双面扇环，透明混合，深度测试但不写深度（行星本体遮挡远侧）
        let ring_pipeline = device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
            label: Some("ring_pipeline"),
            layout: Some(&line_pipeline_layout),
            vertex: wgpu::VertexState {
                module: &ring_shader,
                entry_point: Some("vs_main"),
                compilation_options: Default::default(),
                buffers: &[Some(wgpu::VertexBufferLayout {
                    array_stride: std::mem::size_of::<RingVertex>() as u64,
                    step_mode: wgpu::VertexStepMode::Vertex,
                    // 显式偏移：结构里每个字段都是 vec4 对齐的，不能用紧凑打包的默认偏移
                    attributes: &[
                        wgpu::VertexAttribute {
                            format: wgpu::VertexFormat::Float32x3,
                            offset: 0,
                            shader_location: 0,
                        },
                        wgpu::VertexAttribute {
                            format: wgpu::VertexFormat::Float32x3,
                            offset: 16,
                            shader_location: 1,
                        },
                        wgpu::VertexAttribute {
                            format: wgpu::VertexFormat::Float32,
                            offset: 28,
                            shader_location: 2,
                        },
                        wgpu::VertexAttribute {
                            format: wgpu::VertexFormat::Float32x3,
                            offset: 32,
                            shader_location: 3,
                        },
                    ],
                })],
            },
            fragment: Some(wgpu::FragmentState {
                module: &ring_shader,
                entry_point: Some("fs_main"),
                compilation_options: Default::default(),
                targets: &[Some(wgpu::ColorTargetState {
                    format: wgpu::TextureFormat::Rgba8Unorm,
                    blend: Some(wgpu::BlendState::ALPHA_BLENDING),
                    write_mask: wgpu::ColorWrites::ALL,
                })],
            }),
            primitive: wgpu::PrimitiveState {
                topology: wgpu::PrimitiveTopology::TriangleList,
                cull_mode: None,
                ..Default::default()
            },
            depth_stencil: Some(wgpu::DepthStencilState {
                depth_write_enabled: Some(false),
                ..depth_state.clone()
            }),
            multisample: Default::default(),
            multiview_mask: None,
            cache: None,
        });

        // 小行星带背景点：实例化的固定像素圆点，透明混合、不写深度
        let belt_pipeline = device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
            label: Some("belt_pipeline"),
            layout: Some(&line_pipeline_layout),
            vertex: wgpu::VertexState {
                module: &belt_shader,
                entry_point: Some("vs_main"),
                compilation_options: Default::default(),
                buffers: &[Some(wgpu::VertexBufferLayout {
                    array_stride: std::mem::size_of::<BeltVertex>() as u64,
                    step_mode: wgpu::VertexStepMode::Instance,
                    attributes: &wgpu::vertex_attr_array![0 => Float32x3, 1 => Float32],
                })],
            },
            fragment: Some(wgpu::FragmentState {
                module: &belt_shader,
                entry_point: Some("fs_main"),
                compilation_options: Default::default(),
                targets: &[Some(wgpu::ColorTargetState {
                    format: wgpu::TextureFormat::Rgba8Unorm,
                    blend: Some(wgpu::BlendState::ALPHA_BLENDING),
                    write_mask: wgpu::ColorWrites::ALL,
                })],
            }),
            primitive: wgpu::PrimitiveState {
                topology: wgpu::PrimitiveTopology::TriangleList,
                cull_mode: None,
                ..Default::default()
            },
            depth_stencil: Some(wgpu::DepthStencilState {
                depth_write_enabled: Some(false),
                ..depth_state.clone()
            }),
            multisample: Default::default(),
            multiview_mask: None,
            cache: None,
        });

        let blit_pipeline = device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
            label: Some("blit_pipeline"),
            layout: Some(&blit_pipeline_layout),
            vertex: wgpu::VertexState {
                module: &blit_shader,
                entry_point: Some("vs_main"),
                compilation_options: Default::default(),
                buffers: &[],
            },
            fragment: Some(wgpu::FragmentState {
                module: &blit_shader,
                entry_point: Some("fs_main"),
                compilation_options: Default::default(),
                targets: &[Some(wgpu::ColorTargetState {
                    format: target_format,
                    blend: None,
                    write_mask: wgpu::ColorWrites::ALL,
                })],
            }),
            primitive: wgpu::PrimitiveState {
                topology: wgpu::PrimitiveTopology::TriangleStrip,
                ..Default::default()
            },
            depth_stencil: None,
            multisample: Default::default(),
            multiview_mask: None,
            cache: None,
        });

        let uniform_buf = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("uniform"),
            size: std::mem::size_of::<Uniforms>() as u64,
            usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        let uniform_bind = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("uniform_bind"),
            layout: &uniform_layout,
            entries: &[wgpu::BindGroupEntry {
                binding: 0,
                resource: uniform_buf.as_entire_binding(),
            }],
        });

        let instance_capacity = 256;
        let instance_buf = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("instances"),
            size: instance_capacity as u64 * std::mem::size_of::<SphereInstance>() as u64,
            usage: wgpu::BufferUsages::VERTEX | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        let line_capacity = 4096;
        let line_buf = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("lines"),
            size: line_capacity as u64 * std::mem::size_of::<LineVertex>() as u64,
            usage: wgpu::BufferUsages::VERTEX | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        // 黄道膜固定 6 个顶点（两个三角形）
        let membrane_buf = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("membrane"),
            size: 6 * std::mem::size_of::<MembraneVertex>() as u64,
            usage: wgpu::BufferUsages::VERTEX | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        // 光速盘同样固定 6 个顶点（半径经 uniform 传，几何只是覆盖 ±半径的四边形）
        let light_disk_buf = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("light_disk"),
            size: 6 * std::mem::size_of::<MembraneVertex>() as u64,
            usage: wgpu::BufferUsages::VERTEX | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        let galaxy_capacity = 256;
        let galaxy_buf = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("galaxies"),
            size: galaxy_capacity as u64 * std::mem::size_of::<GalaxyVertex>() as u64,
            usage: wgpu::BufferUsages::VERTEX | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        // 环带：土星的 8 条 + 天王星的 6 条环形，按 128 段/条算也就 1 万个顶点
        let ring_capacity = 16384;
        let ring_buf = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("rings"),
            size: ring_capacity as u64 * std::mem::size_of::<RingVertex>() as u64,
            usage: wgpu::BufferUsages::VERTEX | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        let belt_capacity = 4096;
        let belt_buf = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("belt"),
            size: belt_capacity as u64 * std::mem::size_of::<BeltVertex>() as u64,
            usage: wgpu::BufferUsages::VERTEX | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });

        let (color_tex, color_view, depth_tex, depth_view) = Self::make_targets(device, 2, 2);
        let sampler = device.create_sampler(&wgpu::SamplerDescriptor {
            label: Some("blit_sampler"),
            mag_filter: wgpu::FilterMode::Linear,
            min_filter: wgpu::FilterMode::Linear,
            ..Default::default()
        });
        let blit_bind = Self::make_blit_bind(device, &blit_bind_layout, &color_view, &sampler);

        Self {
            target_format,
            sphere_pipeline,
            line_pipeline,
            membrane_pipeline,
            light_disk_pipeline,
            galaxy_pipeline,
            ring_pipeline,
            belt_pipeline,
            blit_pipeline,
            uniform_buf,
            uniform_bind,
            blit_bind_layout,
            sphere_vb,
            sphere_ib,
            sphere_index_count: sind.len() as u32,
            instance_buf,
            instance_capacity,
            line_buf,
            line_capacity,
            membrane_buf,
            light_disk_buf,
            galaxy_buf,
            galaxy_capacity,
            ring_buf,
            ring_capacity,
            belt_buf,
            belt_capacity,
            color_tex,
            color_view,
            depth_tex,
            depth_view,
            blit_bind,
            sampler,
            tex_w: 2,
            tex_h: 2,
        }
    }

    fn make_targets(
        device: &wgpu::Device,
        w: u32,
        h: u32,
    ) -> (
        wgpu::Texture,
        wgpu::TextureView,
        wgpu::Texture,
        wgpu::TextureView,
    ) {
        let color = device.create_texture(&wgpu::TextureDescriptor {
            label: Some("scene_color"),
            size: wgpu::Extent3d {
                width: w.max(1),
                height: h.max(1),
                depth_or_array_layers: 1,
            },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: wgpu::TextureFormat::Rgba8Unorm,
            // COPY_SRC：测试里把画面回读成 PNG，目视检查着色器效果
            usage: wgpu::TextureUsages::RENDER_ATTACHMENT
                | wgpu::TextureUsages::TEXTURE_BINDING
                | wgpu::TextureUsages::COPY_SRC,
            view_formats: &[],
        });
        let color_view = color.create_view(&Default::default());
        let depth = device.create_texture(&wgpu::TextureDescriptor {
            label: Some("scene_depth"),
            size: wgpu::Extent3d {
                width: w.max(1),
                height: h.max(1),
                depth_or_array_layers: 1,
            },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: wgpu::TextureFormat::Depth32Float,
            usage: wgpu::TextureUsages::RENDER_ATTACHMENT,
            view_formats: &[],
        });
        let depth_view = depth.create_view(&Default::default());
        (color, color_view, depth, depth_view)
    }

    fn make_blit_bind(
        device: &wgpu::Device,
        layout: &wgpu::BindGroupLayout,
        view: &wgpu::TextureView,
        sampler: &wgpu::Sampler,
    ) -> wgpu::BindGroup {
        device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("blit_bind"),
            layout,
            entries: &[
                wgpu::BindGroupEntry {
                    binding: 0,
                    resource: wgpu::BindingResource::TextureView(view),
                },
                wgpu::BindGroupEntry {
                    binding: 1,
                    resource: wgpu::BindingResource::Sampler(sampler),
                },
            ],
        })
    }

    fn ensure_targets(&mut self, device: &wgpu::Device, w: u32, h: u32) {
        let w = w.max(1);
        let h = h.max(1);
        if self.tex_w == w && self.tex_h == h {
            return;
        }
        let (color_tex, color_view, depth_tex, depth_view) = Self::make_targets(device, w, h);
        self.color_tex = color_tex;
        self.color_view = color_view;
        self.depth_tex = depth_tex;
        self.depth_view = depth_view;
        self.blit_bind = Self::make_blit_bind(
            device,
            &self.blit_bind_layout,
            &self.color_view,
            &self.sampler,
        );
        self.tex_w = w;
        self.tex_h = h;
    }

    fn ensure_instance_capacity(&mut self, device: &wgpu::Device, queue: &wgpu::Queue, n: u32) {
        if n > self.instance_capacity {
            let cap = n.next_power_of_two().max(256);
            self.instance_buf = device.create_buffer(&wgpu::BufferDescriptor {
                label: Some("instances"),
                size: cap as u64 * std::mem::size_of::<SphereInstance>() as u64,
                usage: wgpu::BufferUsages::VERTEX | wgpu::BufferUsages::COPY_DST,
                mapped_at_creation: false,
            });
            self.instance_capacity = cap;
            let _ = queue;
        }
    }

    fn ensure_line_capacity(&mut self, device: &wgpu::Device, queue: &wgpu::Queue, n: u32) {
        if n > self.line_capacity {
            let cap = n.next_power_of_two().max(4096);
            self.line_buf = device.create_buffer(&wgpu::BufferDescriptor {
                label: Some("lines"),
                size: cap as u64 * std::mem::size_of::<LineVertex>() as u64,
                usage: wgpu::BufferUsages::VERTEX | wgpu::BufferUsages::COPY_DST,
                mapped_at_creation: false,
            });
            self.line_capacity = cap;
            let _ = queue;
        }
    }

    fn ensure_galaxy_capacity(&mut self, device: &wgpu::Device, n: u32) {
        if n > self.galaxy_capacity {
            let cap = n.next_power_of_two().max(256);
            self.galaxy_buf = device.create_buffer(&wgpu::BufferDescriptor {
                label: Some("galaxies"),
                size: cap as u64 * std::mem::size_of::<GalaxyVertex>() as u64,
                usage: wgpu::BufferUsages::VERTEX | wgpu::BufferUsages::COPY_DST,
                mapped_at_creation: false,
            });
            self.galaxy_capacity = cap;
        }
    }

    fn ensure_ring_capacity(&mut self, device: &wgpu::Device, n: u32) {
        if n > self.ring_capacity {
            let cap = n.next_power_of_two().max(16384);
            self.ring_buf = device.create_buffer(&wgpu::BufferDescriptor {
                label: Some("rings"),
                size: cap as u64 * std::mem::size_of::<RingVertex>() as u64,
                usage: wgpu::BufferUsages::VERTEX | wgpu::BufferUsages::COPY_DST,
                mapped_at_creation: false,
            });
            self.ring_capacity = cap;
        }
    }

    fn ensure_belt_capacity(&mut self, device: &wgpu::Device, n: u32) {
        if n > self.belt_capacity {
            let cap = n.next_power_of_two().max(4096);
            self.belt_buf = device.create_buffer(&wgpu::BufferDescriptor {
                label: Some("belt"),
                size: cap as u64 * std::mem::size_of::<BeltVertex>() as u64,
                usage: wgpu::BufferUsages::VERTEX | wgpu::BufferUsages::COPY_DST,
                mapped_at_creation: false,
            });
            self.belt_capacity = cap;
        }
    }

    fn draw_scene(
        &self,
        pass: &mut wgpu::RenderPass<'_>,
        scene: &SceneData,
        sphere_count: u32,
        line_count: u32,
    ) {
        // 顺序：不透明球体（写深度）→ 黄道膜/光速盘（混合、被近处天体遮挡）→ 线（混合、同样受深度测试）
        // → 星系贴片（混合、不写深度，最后画）
        if sphere_count > 0 {
            pass.set_pipeline(&self.sphere_pipeline);
            pass.set_bind_group(0, &self.uniform_bind, &[]);
            pass.set_vertex_buffer(0, self.sphere_vb.slice(..));
            pass.set_vertex_buffer(1, self.instance_buf.slice(..));
            pass.set_index_buffer(self.sphere_ib.slice(..), wgpu::IndexFormat::Uint32);
            pass.draw_indexed(0..self.sphere_index_count, 0, 0..sphere_count);
        }
        if !scene.membrane_verts.is_empty() {
            pass.set_pipeline(&self.membrane_pipeline);
            pass.set_bind_group(0, &self.uniform_bind, &[]);
            pass.set_vertex_buffer(0, self.membrane_buf.slice(..));
            pass.draw(0..scene.membrane_verts.len() as u32, 0..1);
        }
        if !scene.light_disk_verts.is_empty() {
            pass.set_pipeline(&self.light_disk_pipeline);
            pass.set_bind_group(0, &self.uniform_bind, &[]);
            pass.set_vertex_buffer(0, self.light_disk_buf.slice(..));
            pass.draw(0..scene.light_disk_verts.len() as u32, 0..1);
        }
        if !scene.rings.is_empty() {
            pass.set_pipeline(&self.ring_pipeline);
            pass.set_bind_group(0, &self.uniform_bind, &[]);
            pass.set_vertex_buffer(0, self.ring_buf.slice(..));
            pass.draw(0..scene.rings.len() as u32, 0..1);
        }
        if line_count > 0 {
            pass.set_pipeline(&self.line_pipeline);
            pass.set_bind_group(0, &self.uniform_bind, &[]);
            pass.set_vertex_buffer(0, self.line_buf.slice(..));
            pass.draw(0..line_count, 0..1);
        }
        if !scene.belt.is_empty() {
            pass.set_pipeline(&self.belt_pipeline);
            pass.set_bind_group(0, &self.uniform_bind, &[]);
            pass.set_vertex_buffer(0, self.belt_buf.slice(..));
            pass.draw(0..6, 0..scene.belt.len() as u32);
        }
        if !scene.galaxies.is_empty() {
            pass.set_pipeline(&self.galaxy_pipeline);
            pass.set_bind_group(0, &self.uniform_bind, &[]);
            pass.set_vertex_buffer(0, self.galaxy_buf.slice(..));
            pass.draw(0..scene.galaxies.len() as u32, 0..1);
        }
    }

    /// 渲染一帧到离屏目标并录制 copy_texture_to_buffer，提交后返回
    /// （回读缓冲, 行距 pitch, 有效行宽 row, 高 h）。
    fn encode_readback_pass(
        &mut self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        scene: &SceneData,
    ) -> (wgpu::Buffer, usize, usize, u32) {
        let w = scene.width_px;
        let h = scene.height_px;
        self.ensure_targets(device, w, h);
        let (sphere_count, line_count, galaxy_count) = (
            scene.spheres.len() as u32,
            scene.lines.len() as u32,
            scene.galaxies.len() as u32,
        );
        self.ensure_instance_capacity(device, queue, sphere_count.max(1));
        self.ensure_line_capacity(device, queue, line_count.max(1));
        self.ensure_galaxy_capacity(device, galaxy_count.max(1));
        self.ensure_ring_capacity(device, scene.rings.len() as u32);
        self.ensure_belt_capacity(device, scene.belt.len() as u32);
        let mut encoder = device.create_command_encoder(&wgpu::CommandEncoderDescriptor {
            label: Some("readback"),
        });
        self.upload_and_encode(device, queue, &mut encoder, scene, sphere_count, line_count);
        // 回读缓冲的行距必须是 256 的倍数（wgpu 对 copy 的对齐要求），读出来时再去掉填充
        let row = (w as usize) * 4;
        let pitch = row.div_ceil(256) * 256;
        let readback = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("readback"),
            size: (pitch * h as usize) as u64,
            usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ,
            mapped_at_creation: false,
        });
        encoder.copy_texture_to_buffer(
            wgpu::TexelCopyTextureInfo {
                texture: &self.color_tex,
                mip_level: 0,
                origin: wgpu::Origin3d::ZERO,
                aspect: wgpu::TextureAspect::All,
            },
            wgpu::TexelCopyBufferInfo {
                buffer: &readback,
                layout: wgpu::TexelCopyBufferLayout {
                    offset: 0,
                    bytes_per_row: Some(pitch as u32),
                    rows_per_image: Some(h),
                },
            },
            wgpu::Extent3d {
                width: w,
                height: h,
                depth_or_array_layers: 1,
            },
        );
        queue.submit(Some(encoder.finish()));
        (readback, pitch, row, h)
    }

    /// 测试用（同步版）：把一帧场景渲染到离屏目标并回读成 RGBA8（`width_px × height_px`）。
    ///
    /// 没有可用适配器（无 GPU / 无驱动）、映射失败或 30 秒内未完成时返回 `None`，
    /// 调用方跳过即可。轮询驱动回调（绝不 `wait_indefinitely`），避免 GPU 挂起把
    /// CI 拖到 harness 超时。
    #[cfg(test)]
    pub fn render_readback(
        &mut self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        scene: &SceneData,
    ) -> Option<Vec<u8>> {
        let (readback, pitch, row, _h) = self.encode_readback_pass(device, queue, scene);
        let (tx, rx) = std::sync::mpsc::channel();
        readback
            .slice(..)
            .map_async(wgpu::MapMode::Read, move |res| {
                let _ = tx.send(res.is_ok());
            });
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(30);
        loop {
            device.poll(wgpu::PollType::Poll).ok();
            match rx.try_recv() {
                Ok(true) => break,
                Ok(false) => return None,
                Err(std::sync::mpsc::TryRecvError::Disconnected) => return None,
                Err(std::sync::mpsc::TryRecvError::Empty) => {
                    if std::time::Instant::now() >= deadline {
                        return None;
                    }
                    std::thread::sleep(std::time::Duration::from_millis(1));
                }
            }
        }
        take_mapped_pixels(&readback, pitch, row)
    }

    /// A0.8 spike：离屏纹理**异步**回读（`copy_texture_to_buffer` + `map_async`），
    /// 结果经 `on_done` 回调返回，不阻塞调用线程——这是 A2.2 截图导出的底层路径。
    ///
    /// 回调触发方式按后端分叉，本函数内部**绝不** `poll(wait_indefinitely)`：
    /// - wasm（WebGPU 后端）：`map_async` 挂在 `GPUBuffer.mapAsync` promise 上，
    ///   浏览器事件循环完成映射后触发回调，主线程全程不等待；
    /// - native（wgpu-core 后端）：调用方任意时刻 `device.poll(...)` 驱动回调
    ///   （测试里用非阻塞的 `PollType::Poll` 轮询即可）。
    pub fn render_readback_async(
        &mut self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        scene: &SceneData,
        on_done: impl FnOnce(Option<Vec<u8>>) + wgpu::WasmNotSend + 'static,
    ) {
        let (readback, pitch, row, _h) = self.encode_readback_pass(device, queue, scene);
        let buf = readback.clone();
        readback
            .slice(..)
            .map_async(wgpu::MapMode::Read, move |res| {
                let data = res.ok().and_then(|_| take_mapped_pixels(&buf, pitch, row));
                on_done(data);
            });
    }

    /// 把场景数据写进 GPU 缓冲并录制一次完整的场景渲染（清屏 → 各图层按序绘制）。
    fn upload_and_encode(
        &self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        encoder: &mut wgpu::CommandEncoder,
        scene: &SceneData,
        sphere_count: u32,
        line_count: u32,
    ) {
        let _ = device;
        let uniforms = Uniforms {
            view_proj: scene.view_proj.to_cols_f32(),
            light_ambient: [
                scene.light_dir.x as f32,
                scene.light_dir.y as f32,
                scene.light_dir.z as f32,
                scene.ambient,
            ],
            // 太阳在世界原点 → 相机相对位置 = -eye；w = 光速盘半径（shader 据此裁圆）
            camera: [
                -(scene.eye.x as f32),
                -(scene.eye.y as f32),
                -(scene.eye.z as f32),
                scene.light_r as f32,
            ],
            screen: [
                scene.width_px as f32,
                scene.height_px as f32,
                // 离屏 target 会被 blit 放大 1/px_scale 倍，先按倍率缩小点径，
                // 屏幕上的点才始终是 BELT_POINT_PX，而不是低档下放大成 2.8 px。
                BELT_POINT_PX * scene.px_scale,
                0.0,
            ],
        };
        queue.write_buffer(&self.uniform_buf, 0, bytemuck::bytes_of(&uniforms));
        if sphere_count > 0 {
            queue.write_buffer(&self.instance_buf, 0, bytemuck::cast_slice(&scene.spheres));
        }
        if line_count > 0 {
            queue.write_buffer(&self.line_buf, 0, bytemuck::cast_slice(&scene.lines));
        }
        if !scene.membrane_verts.is_empty() {
            queue.write_buffer(
                &self.membrane_buf,
                0,
                bytemuck::cast_slice(&scene.membrane_verts),
            );
        }
        if !scene.light_disk_verts.is_empty() {
            queue.write_buffer(
                &self.light_disk_buf,
                0,
                bytemuck::cast_slice(&scene.light_disk_verts),
            );
        }
        if !scene.galaxies.is_empty() {
            queue.write_buffer(&self.galaxy_buf, 0, bytemuck::cast_slice(&scene.galaxies));
        }
        if !scene.rings.is_empty() {
            queue.write_buffer(&self.ring_buf, 0, bytemuck::cast_slice(&scene.rings));
        }
        if !scene.belt.is_empty() {
            queue.write_buffer(&self.belt_buf, 0, bytemuck::cast_slice(&scene.belt));
        }

        let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
            label: Some("scene3d"),
            color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                view: &self.color_view,
                resolve_target: None,
                depth_slice: None,
                ops: wgpu::Operations {
                    load: wgpu::LoadOp::Clear(wgpu::Color {
                        r: scene.clear[0] as f64,
                        g: scene.clear[1] as f64,
                        b: scene.clear[2] as f64,
                        a: scene.clear[3] as f64,
                    }),
                    store: wgpu::StoreOp::Store,
                },
            })],
            depth_stencil_attachment: Some(wgpu::RenderPassDepthStencilAttachment {
                view: &self.depth_view,
                depth_ops: Some(wgpu::Operations {
                    load: wgpu::LoadOp::Clear(1.0),
                    store: wgpu::StoreOp::Store,
                }),
                stencil_ops: None,
            }),
            timestamp_writes: None,
            occlusion_query_set: None,
            multiview_mask: None,
        });
        self.draw_scene(&mut pass, scene, sphere_count, line_count);
    }
}

/* ============================ 回调：注入 egui ============================ */

/// 每帧新建，携带本帧场景；常驻资源在 [`GpuState`]。
pub struct FrameCallback {
    pub scene: SceneData,
}

impl CallbackTrait for FrameCallback {
    fn prepare(
        &self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        _screen_descriptor: &ScreenDescriptor,
        egui_encoder: &mut wgpu::CommandEncoder,
        callback_resources: &mut CallbackResources,
    ) -> Vec<wgpu::CommandBuffer> {
        if callback_resources.get::<GpuState>().is_none() {
            // 兜底：CreationContext 未注入时（无头测试）自建
            callback_resources.insert(GpuState::new(device, wgpu::TextureFormat::Rgba8Unorm));
        }
        let state = callback_resources.get_mut::<GpuState>().unwrap();
        let w = self.scene.width_px;
        let h = self.scene.height_px;
        state.ensure_targets(device, w, h);

        let sphere_count = self.scene.spheres.len() as u32;
        let line_count = self.scene.lines.len() as u32;
        state.ensure_instance_capacity(device, queue, sphere_count.max(1));
        state.ensure_line_capacity(device, queue, line_count.max(1));
        state.ensure_galaxy_capacity(device, self.scene.galaxies.len() as u32);
        state.ensure_ring_capacity(device, self.scene.rings.len() as u32);
        state.ensure_belt_capacity(device, self.scene.belt.len() as u32);
        state.upload_and_encode(
            device,
            queue,
            egui_encoder,
            &self.scene,
            sphere_count,
            line_count,
        );
        Vec::new()
    }

    fn paint(
        &self,
        _info: egui::PaintCallbackInfo,
        render_pass: &mut wgpu::RenderPass<'static>,
        callback_resources: &CallbackResources,
    ) {
        let Some(state) = callback_resources.get::<GpuState>() else {
            return;
        };
        render_pass.set_pipeline(&state.blit_pipeline);
        render_pass.set_bind_group(0, &state.blit_bind, &[]);
        render_pass.draw(0..4, 0..1);
    }
}

/// 把 3D 场景画进 egui 画布（覆盖 `rect`）。
pub fn paint_scene(painter: &egui::Painter, rect: egui::Rect, scene: SceneData) {
    let cb = Callback::new_paint_callback(rect, FrameCallback { scene });
    painter.add(egui::Shape::Callback(cb));
}

/// 在 App 创建时把 GpuState 注入渲染器（拿到 target_format）。
pub fn install_gpu_state(cc: &eframe::CreationContext<'_>) {
    if let Some(rs) = cc.wgpu_render_state.as_ref() {
        let state = GpuState::new(&rs.device, rs.target_format);
        rs.renderer.write().callback_resources.insert(state);
    }
}

/// 无头/测试用：不依赖 CreationContext 时也能构建场景数据。
pub fn unit_sphere_radius_px(radius_au: f64, dist_au: f64, height_px: f64) -> f64 {
    // 角半径 → 像素（fov 50°）
    let half = (crate::camera::FOV_Y * 0.5).tan() * dist_au.max(1e-30);
    radius_au / half * (height_px * 0.5)
}

/// 映射完成后把回读缓冲收敛成紧密 RGBA8（去掉 256 对齐的行填充）并 unmap。
/// 映射失败返回 `None`（不吞成空图），调用方据此报错或跳过。
fn take_mapped_pixels(readback: &wgpu::Buffer, pitch: usize, row: usize) -> Option<Vec<u8>> {
    let guard = readback.slice(..).get_mapped_range().ok()?;
    let data: Vec<u8> = guard
        .chunks_exact(pitch)
        .flat_map(|r| r[..row].iter().copied())
        .collect();
    drop(guard);
    readback.unmap();
    Some(data)
}
