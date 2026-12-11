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

#[repr(C)]
#[derive(Clone, Copy, bytemuck::Pod, bytemuck::Zeroable)]
struct Uniforms {
    view_proj: [[f32; 4]; 4],
    /// xyz = 指向太阳的方向（世界系），w = 环境补光强度
    light_ambient: [f32; 4],
    /// xyz = 相机世界位置（f32，仅参考），w = 保留
    camera: [f32; 4],
}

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
    pub width_px: u32,
    pub height_px: u32,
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
            width_px: width_px.max(1),
            height_px: height_px.max(1),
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
}

/* ============================ 着色器 ============================ */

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
        let blit_shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("blit"),
            source: wgpu::ShaderSource::Wgsl(BLIT_WGSL.into()),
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
            usage: wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::TEXTURE_BINDING,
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

    fn draw_scene(
        &self,
        pass: &mut wgpu::RenderPass<'_>,
        scene: &SceneData,
        sphere_count: u32,
        line_count: u32,
    ) {
        // 顺序：不透明球体（写深度）→ 黄道膜/光速盘（混合、被近处天体遮挡）→ 线（混合、同样受深度测试）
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
        if line_count > 0 {
            pass.set_pipeline(&self.line_pipeline);
            pass.set_bind_group(0, &self.uniform_bind, &[]);
            pass.set_vertex_buffer(0, self.line_buf.slice(..));
            pass.draw(0..line_count, 0..1);
        }
        let _ = scene;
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

        let uniforms = Uniforms {
            view_proj: self.scene.view_proj.to_cols_f32(),
            light_ambient: [
                self.scene.light_dir.x as f32,
                self.scene.light_dir.y as f32,
                self.scene.light_dir.z as f32,
                self.scene.ambient,
            ],
            // 太阳在世界原点 → 相机相对位置 = -eye；w = 光速盘半径（shader 据此裁圆）
            camera: [
                -(self.scene.eye.x as f32),
                -(self.scene.eye.y as f32),
                -(self.scene.eye.z as f32),
                self.scene.light_r as f32,
            ],
        };
        queue.write_buffer(&state.uniform_buf, 0, bytemuck::bytes_of(&uniforms));
        if sphere_count > 0 {
            queue.write_buffer(
                &state.instance_buf,
                0,
                bytemuck::cast_slice(&self.scene.spheres),
            );
        }
        if line_count > 0 {
            queue.write_buffer(&state.line_buf, 0, bytemuck::cast_slice(&self.scene.lines));
        }
        if !self.scene.membrane_verts.is_empty() {
            queue.write_buffer(
                &state.membrane_buf,
                0,
                bytemuck::cast_slice(&self.scene.membrane_verts),
            );
        }
        if !self.scene.light_disk_verts.is_empty() {
            queue.write_buffer(
                &state.light_disk_buf,
                0,
                bytemuck::cast_slice(&self.scene.light_disk_verts),
            );
        }

        {
            let mut pass = egui_encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: Some("scene3d"),
                color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                    view: &state.color_view,
                    resolve_target: None,
                    depth_slice: None,
                    ops: wgpu::Operations {
                        load: wgpu::LoadOp::Clear(wgpu::Color {
                            r: self.scene.clear[0] as f64,
                            g: self.scene.clear[1] as f64,
                            b: self.scene.clear[2] as f64,
                            a: self.scene.clear[3] as f64,
                        }),
                        store: wgpu::StoreOp::Store,
                    },
                })],
                depth_stencil_attachment: Some(wgpu::RenderPassDepthStencilAttachment {
                    view: &state.depth_view,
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
            state.draw_scene(&mut pass, &self.scene, sphere_count, line_count);
        }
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
