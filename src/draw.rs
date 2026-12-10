//! 3D 场景构建与屏幕叠加层。
//!
//! 职责边界：
//! - [`build_scene`]：把 World + Camera + 显示开关组装成 [`SceneData`]（球体实例 + 线段），
//!   顶点为相机相对坐标（NFR-10 精度链路）；
//! - [`draw_scene`]：3D 回贴后再用 egui painter 画标签、亚像素标记、比例尺、提示。
//! - 标签投影走 [`Camera::project`]（f64 全精度，不经 GPU）。

use std::f64::consts::TAU;

use eframe::egui::{Align2, Color32, FontId, Painter, Pos2, Rect, Stroke, Vec2, pos2, vec2};

use crate::camera::{Camera, FOV_Y};
use crate::linalg::Vec3;
use crate::render3d::{self, SceneData};
use crate::world::{C_AU_PER_S, LY_AU, World, fmt_dist, fmt_light, nice_step};

const FG: Color32 = Color32::from_rgb(232, 237, 247);
const SUB: Color32 = Color32::from_rgb(147, 160, 184);

/// 视野等效 scale（px/AU）的定义域——与 2D 版一致，供 [`crate::sky::sky_spread`] 映射。
pub const S_MIN: f64 = 1e-7;
pub const S_MAX: f64 = 3e6;

/// 与母体屏幕分离小于该像素数时视为重合，标签与标记都不画。
pub(crate) const MERGE_PX: f32 = 2.0;

/// 黄道膜四边形半宽（AU）。shader 里径向淡出在 2000 AU 处归零，这里留边距防露硬边。
const MEMBRANE_HALF_AU: f64 = 2400.0;
/// 相机距离小于该值时不再画黄道膜（近景特写里它只是一层糊屏的条纹）。
const MEMBRANE_MIN_DIST_AU: f64 = 0.05;

/// 轨道线只有一层：由「轨道」开关统一控制显隐，行星、矮行星、卫星共用同一套线段。
const ORBIT_ALPHA: f32 = 0.28;
/// 卫星轨道比行星轨道更淡（尺度小、挤在母星附近，太亮会糊成一团）。
const MOON_ORBIT_ALPHA: f32 = 0.16;

/// 轨道线的绘制 LOD（屏幕半径，px）：太小缩成点、太大挤满屏都不画。
/// **拾取必须与绘制同源**，否则就会出现"画得出来、悬停不亮"。
const ORBIT_DRAW_MIN_PX: f64 = 1.5;
const ORBIT_DRAW_MAX_PX: f64 = 40_000.0;

/// 悬停拾取的采样步长（px）与段数上限。
/// 比绘制（3px/720 段）更密：巨圆相邻采样点若隔着几百像素，夹住光标的那段
/// 就会落在视口外，距离算出来是 inf。
const ORBIT_PICK_STEP_PX: f64 = 10.0;
const ORBIT_PICK_MAX_SEGS: usize = 2048;

/// 当前视野半径（AU），与预设 `radius` 同一口径（半高的 85%）。
fn view_radius_au(camera: &Camera) -> f64 {
    camera.dist * 0.85 * (FOV_Y * 0.5).tan()
}

/// `dist_au` 为到母体的距离（AU），`scale` 为像素/AU。
/// 屏幕距离 < [`MERGE_PX`] 即视为重合；太阳本身（0）永不剔除。
#[allow(dead_code)] // 供 tests 与后续 LOD 使用
pub fn merged_with_parent(dist_au: f64, scale: f64) -> bool {
    dist_au > 0.0 && dist_au * scale < f64::from(MERGE_PX)
}

/* ============================ 图元辅助 ============================ */

fn rgb(c: [u8; 3], a: u8) -> Color32 {
    Color32::from_rgba_unmultiplied(c[0], c[1], c[2], a)
}

fn on_screen(p: Pos2, rect: Rect, margin: f32) -> bool {
    p.x >= rect.min.x - margin
        && p.x <= rect.max.x + margin
        && p.y >= rect.min.y - margin
        && p.y <= rect.max.y + margin
}

/// 最小视觉半径（AU）：保证球体在屏幕上至少 `min_px` 像素（观赏模式用）。
fn min_visual_radius_au(dist_cam: f64, height_px: f32, min_px: f64) -> f64 {
    let half = (FOV_Y * 0.5).tan() * dist_cam.max(1e-30);
    min_px / (height_px as f64 * 0.5).max(1.0) * half
}

/// 真实大小模式下亚像素标记的半径（px）。
///
/// 尺寸按真实半径**单调**映射，保证「太阳 > 木星 > 地球 > 月球」的大小次序不被反转。
/// 取对数映射而不是平方根：真实半径跨 4 个数量级，平方根会把地球压到 0.7px
/// （看着就是一个像素点），对数映射给内行星 2px 起步的"能看出是个球"的观感。
pub(crate) fn true_mark_px(r_true_au: f64) -> f32 {
    const SUN_R_AU: f64 = 695_700.0 / crate::world::AU_KM;
    /// 映射下端：15 km 的小石块（比任何行星或大卫星都小）
    const MIN_R_AU: f64 = 15.0 / crate::world::AU_KM;
    let r = r_true_au.clamp(MIN_R_AU, SUN_R_AU);
    let t = ((r / MIN_R_AU).ln() / (SUN_R_AU / MIN_R_AU).ln()) as f32;
    1.05 + 2.15 * t.clamp(0.0, 1.0) // 1.05 ~ 3.2 px
}

/// 屏幕等效 scale（px/AU），给星空亮度呼吸用。
fn equivalent_scale(camera: &Camera, rect: Rect) -> f64 {
    let au_px = camera.au_per_px(&rect);
    if au_px > 0.0 && au_px.is_finite() {
        (1.0 / au_px).clamp(S_MIN, S_MAX)
    } else {
        S_MIN
    }
}

/* ============================ 可点击目标 ============================ */

/// 一帧的可点击目标（天体标记或它的标签框）：右键跳转靠它。
///
/// 立即模式下输入早于绘制，所以应用层会保存上一帧这一组框，下一帧用它们做命中。
pub struct HitTarget {
    /// 屏幕命中区（标签框，或标记外接方）
    pub rect: Rect,
    /// 天体在屏幕上的位置（高亮环用）
    pub marker: Pos2,
    /// 对应的世界坐标
    pub world: Vec3,
    pub name: String,
    pub rgb: [u8; 3],
    pub pri: i32,
}

impl HitTarget {
    fn at(marker: Pos2, radius_px: f32, world: Vec3, name: &str, rgb: [u8; 3], pri: i32) -> Self {
        let r = radius_px.max(6.0);
        Self {
            rect: Rect::from_center_size(marker, vec2(r * 2.0, r * 2.0)),
            marker,
            world,
            name: name.to_string(),
            rgb,
            pri,
        }
    }

    fn label(rect: Rect, marker: Pos2, world: Vec3, name: &str, rgb: [u8; 3], pri: i32) -> Self {
        Self {
            rect,
            marker,
            world,
            name: name.to_string(),
            rgb,
            pri,
        }
    }
}

/// 命中：取包含光标的框里面积最小的那个（标签压过天体大球），面积相同取高优先级。
pub fn hit_at(hits: &[HitTarget], p: Pos2) -> Option<&HitTarget> {
    hits.iter().filter(|h| h.rect.contains(p)).min_by(|a, b| {
        a.rect
            .area()
            .total_cmp(&b.rect.area())
            .then(a.pri.cmp(&b.pri))
    })
}

/* ============================ 标签避让 ============================ */

struct LabelPlacer {
    placed: Vec<Rect>,
}

impl LabelPlacer {
    fn new() -> Self {
        Self { placed: Vec::new() }
    }

    /// 放一个多行标签；返回实际占用的矩形（没放出来则为 None）。
    fn place(
        &mut self,
        painter: &Painter,
        pos: Pos2,
        lines: &[(&str, f32, Color32)],
        gap: f32,
        pri: i32,
        clip: Rect,
    ) -> Option<Rect> {
        let mut w = 0.0f32;
        let mut h = 0.0f32;
        let mut galleys = Vec::with_capacity(lines.len());
        for (t, size, color) in lines {
            let galley =
                painter.layout_no_wrap((*t).to_string(), FontId::proportional(*size), *color);
            w = w.max(galley.size().x);
            h += galley.size().y + 2.0;
            galleys.push(galley);
        }

        let cands = [
            Rect::from_min_size(pos2(pos.x + gap, pos.y - h * 0.5), vec2(w, h)),
            Rect::from_min_size(pos2(pos.x - gap - w, pos.y - h * 0.5), vec2(w, h)),
            Rect::from_min_size(pos2(pos.x - w * 0.5, pos.y - gap - h), vec2(w, h)),
            Rect::from_min_size(pos2(pos.x - w * 0.5, pos.y + gap), vec2(w, h)),
        ];

        let mut chosen: Option<Rect> = None;
        for c in &cands {
            if c.min.x < clip.min.x + 4.0
                || c.max.x > clip.max.x - 4.0
                || c.min.y < clip.min.y + 4.0
                || c.max.y > clip.max.y - 4.0
            {
                continue;
            }
            if !self.placed.iter().any(|p| {
                !(p.max.x + 4.0 < c.min.x
                    || c.max.x + 4.0 < p.min.x
                    || p.max.y + 2.0 < c.min.y
                    || c.max.y + 2.0 < p.min.y)
            }) {
                chosen = Some(*c);
                break;
            }
        }
        if chosen.is_none() && pri <= 2 {
            chosen = Some(cands[0]);
        }
        let rect = chosen?;
        self.placed.push(rect);

        let mut y = rect.min.y;
        for galley in galleys {
            let gh = galley.size().y;
            painter.galley(pos2(rect.min.x, y), galley, FG);
            y += gh + 2.0;
        }
        Some(rect)
    }
}

/* ============================ 显示开关 ============================ */

pub struct Scene {
    pub show_sky: bool,
    /// 轨道线（默认开启）：唯一一层轨道，行星/矮行星/卫星共用，由「轨道」开关统一控制，
    /// 悬停可高亮并报出名字。
    pub show_orbits: bool,
    pub show_labels: bool,
    pub show_moons: bool,
    /// 黄道膜（默认开启）：几乎透明的黄道平面，穿越时有薄纱感
    pub show_membrane: bool,
    /// 观赏模式开关（D1 默认关 = 真实大小）。false 时给亚像素天体加最小视觉尺寸。
    pub true_size: bool,
    pub light_on: bool,
    pub light_t: f64,
}

impl Default for Scene {
    fn default() -> Self {
        Self {
            show_sky: true,
            show_orbits: true,
            show_labels: true,
            show_moons: true,
            show_membrane: true,
            true_size: true,
            light_on: false,
            light_t: 0.0,
        }
    }
}

/* ============================ 表面样式 ============================ */

/// 球体表面样式（送进 shader 的程序化图案编号）：0 纯色、1 地球型、2 岩石型、3 气态带纹。
///
/// 只是着色风格，不改任何位置/半径/读数；按 id 写死在这里，避免为"看起来像不像"
/// 去改 `world.json` 的物理字段。
pub(crate) fn body_style(id: &str) -> f32 {
    match id {
        "earth" => 1.0,
        "mercury" | "venus" | "mars" | "pluto" | "ceres" | "eris" => 2.0,
        "jupiter" | "saturn" | "uranus" | "neptune" => 3.0,
        _ => 0.0,
    }
}

/// 卫星：一律岩石型（冰卫星的底色已经偏白，斑驳+极冠足够像）。
pub(crate) fn moon_style(_name: &str) -> f32 {
    2.0
}

/* ============================ 3D 场景构建 ============================ */

/// 把世界数据组装成一帧的 GPU 场景。`pixels_per_point` 为 egui 的 DPI 缩放。
pub fn build_scene(
    camera: &Camera,
    scene: &Scene,
    world: &World,
    rect: Rect,
    pixels_per_point: f32,
) -> SceneData {
    let ppp = if pixels_per_point.is_finite() && pixels_per_point > 0.0 {
        pixels_per_point
    } else {
        1.0
    };
    let w_px = (rect.width() as f64 * ppp as f64).round().max(1.0) as u32;
    let h_px = (rect.height() as f64 * ppp as f64).round().max(1.0) as u32;
    let aspect = rect.width() as f64 / rect.height().max(1.0) as f64;
    let view_proj = camera.view_proj_local(aspect);
    let mut sd = SceneData::new(view_proj, camera.eye(), w_px, h_px);
    sd.ambient = 0.12;
    // 兜底方向；实际着色由 shader 按天体位置指向太阳计算
    sd.light_dir = Vec3::new(1.0, 0.0, 0.0);

    let height_pts = rect.height().max(1.0);

    // ---- 天球装饰星（亮度呼吸，位置固定在方向球上）----
    if scene.show_sky {
        let spread = crate::sky::sky_spread(equivalent_scale(camera, rect));
        let sky_dist = camera.dist * 1e5;
        for s in &crate::sky::SKY.stars {
            let dir = Vec3::new(
                f64::from(s.dir[0]),
                f64::from(s.dir[1]),
                f64::from(s.dir[2]),
            );
            let rel = dir * sky_dist;
            // 角半径约 0.5~2.4 px，折算成世界半径
            let r_au = sky_dist * f64::from(s.r) * 0.0007;
            let alpha_boost = (f64::from(spread)).clamp(0.5, 1.5) as f32;
            let a = (f32::from(s.alpha) * alpha_boost).clamp(1.0, 255.0) as u8;
            let rgb_c = [
                s.rgb[0],
                s.rgb[1],
                (s.rgb[2] as f32 * alpha_boost).clamp(0.0, 255.0) as u8,
            ];
            sd.push_sphere_rel(rel.to_f32(), r_au, rgb_c, 1.0);
            let _ = a;
        }
    }

    // ---- 太阳 ----
    let sun = world.body("sun");
    let sun_r_true = sun.rkm / crate::world::AU_KM;
    let sun_r = if scene.true_size {
        sun_r_true
    } else {
        // 观赏模式：太阳与行星同样享受最小视觉尺寸，避免远视角下消失
        let dist_cam = camera.eye().length();
        sun_r_true.max(min_visual_radius_au(dist_cam, height_pts, 2.5))
    };
    sd.push_sphere(Vec3::ZERO, sun_r, sun.rgb, 1.0);

    // ---- 行星 / 矮行星 ----
    for b in &world.bodies {
        if b.id == "sun" {
            continue;
        }
        let pos = b.pos();
        let dist_cam = pos.distance(camera.eye());
        let r_true = b.rkm / crate::world::AU_KM;
        let r_vis = if scene.true_size {
            r_true
        } else {
            r_true.max(min_visual_radius_au(dist_cam, height_pts, 2.5))
        };
        sd.push_sphere_styled(pos, r_vis, b.rgb, 0.0, body_style(b.id));
        // 土星环：赤道面上两圈线（R1 简化为黄道面偏移，轴倾角视觉近似）
        if b.rings {
            let ring_r = r_true * 2.25;
            let segs = 64;
            for (mul, alpha) in [(1.0f64, 0.55f32), (0.72f64, 0.4f32)] {
                let mut pts = Vec::with_capacity(segs + 1);
                for i in 0..=segs {
                    let a = i as f64 / segs as f64 * TAU;
                    let local = Vec3::new(ring_r * mul * a.cos(), ring_r * mul * a.sin(), 0.0);
                    pts.push(pos + local);
                }
                sd.push_polyline(&pts, b.rgb, alpha);
            }
        }
    }

    // ---- 轨道线（唯一一层，由「轨道」开关控制）----
    //
    // 每颗天体都沿自己的开普勒椭圆走：行星、矮行星用日心要素，卫星用母心要素。
    // 用真实椭圆而不是平均日距正圆，星球才会正好压在自己的线上。
    if scene.show_orbits {
        for b in &world.bodies {
            if b.id == "sun" {
                continue;
            }
            // 屏幕角尺寸太小就不画，避免缩成一坨
            let r_px = orbit_px_radius(b.dist, camera, rect);
            if !(ORBIT_DRAW_MIN_PX..=ORBIT_DRAW_MAX_PX).contains(&r_px) {
                continue;
            }
            let pts = orbit_points(b, camera, rect);
            sd.push_polyline(&pts, b.rgb, ORBIT_ALPHA);
        }
    }

    // ---- 卫星 ----
    if scene.show_moons {
        for m in &world.moons {
            let parent = world.body(m.parent);
            let pos = m.pos();
            let dist_cam = pos.distance(camera.eye());
            let r_true = m.rkm / crate::world::AU_KM;
            let r_vis = if scene.true_size {
                r_true
            } else {
                r_true.max(min_visual_radius_au(dist_cam, height_pts, 1.8))
            };
            sd.push_sphere_styled(pos, r_vis, m.rgb, 0.0, moon_style(m.name));

            // 卫星轨道（与行星轨道同一层，同样受「轨道」开关控制）
            if scene.show_orbits {
                let r_px = orbit_px_radius(m.a, camera, rect);
                if (ORBIT_DRAW_MIN_PX..=ORBIT_DRAW_MAX_PX).contains(&r_px) {
                    let pts = moon_orbit_points(m, parent.pos(), camera, rect);
                    sd.push_polyline(&pts, m.rgb, MOON_ORBIT_ALPHA);
                }
            }
        }
    }

    // ---- 探测器（小球，标记主要靠标签）----
    for pr in &world.probes {
        let pos = pr.pos();
        let dist_cam = pos.distance(camera.eye());
        let r = min_visual_radius_au(dist_cam, height_pts, 1.2).max(1e-8);
        sd.push_sphere(pos, r, pr.rgb, 0.35);
    }

    // ---- 恒星（真实距离，自发光）----
    for s in &world.stars {
        let pos = s.pos();
        let dist_cam = pos.distance(camera.eye());
        // 恒星没有半径数据：按 1 R☉ 画，贴脸看时才有实体（远处仍由最小可视半径兜底）
        let r = crate::world::STAR_RADIUS_AU.max(min_visual_radius_au(
            dist_cam,
            height_pts,
            if s.far { 2.2 } else { 1.6 },
        ));
        sd.push_sphere(pos, r, s.rgb, 0.85);
    }

    // ---- 黄道膜：几乎透明的黄道平面 ----
    // 近景（特写行星/卫星）不画：相机贴到黄道面几万公里以内时，这张 ±2400 AU 的
    // 巨幅薄纱会以近乎共面的角度糊满全屏，只剩一堆渐变条纹。
    if scene.show_membrane && camera.dist > MEMBRANE_MIN_DIST_AU {
        sd.push_membrane(MEMBRANE_HALF_AU);
    }

    // ---- 光速演示：黄道面扩散圆 ----
    if scene.light_on {
        let r = scene.light_t * C_AU_PER_S;
        if r.is_finite() && r > 0.0 {
            let r_px = orbit_px_radius(r, camera, rect);
            if r_px < 80_000.0 {
                push_circle_z0(&mut sd, r, 128, [255, 220, 140], 0.75);
            }
        }
    }

    sd
}

/// 轨道/圆环在屏幕上的近似半径（px），用于 LOD 剔除。
fn orbit_px_radius(r_au: f64, camera: &Camera, rect: Rect) -> f64 {
    r_au / camera.au_per_px(&rect)
}

/// 天体轨道折线（世界坐标，日心黄道系）。
///
/// 关键点：用**天体自己的六根数**采样，而不是平均日距画正圆。
/// 正圆和真实位置最多差 `ecc·a`（火星 ≈0.14 AU、水星 ≈0.06 AU），
/// 屏幕上就是几十像素的空档——"轨道和星星连不上"就是它。
fn orbit_points(b: &crate::world::Body, camera: &Camera, rect: Rect) -> Vec<Vec3> {
    orbit_points_step(b, camera, rect, 3.0, 720)
}

/// 同 [`orbit_points`]，可指定采样步长上限（px）与段数上限。
///
/// 悬停拾取要更密：巨圆的相邻采样点若隔着几百像素，夹住光标的那一段会落在
/// 视口外被丢掉，表现就是"画得出来、悬停不亮"。
fn orbit_points_step(
    b: &crate::world::Body,
    camera: &Camera,
    rect: Rect,
    step_px: f64,
    max_segs: usize,
) -> Vec<Vec3> {
    let r_px = orbit_px_radius(b.dist, camera, rect);
    // 采样步长锁在 ~3px，兼顾大圆（弧长）和远景（压缩）
    let segs = ((TAU * r_px / step_px) as usize).clamp(128, max_segs.max(128));
    match b.elem {
        Some(e) => e.sample_orbit(segs, crate::world::now_days()),
        None => (0..=segs)
            .map(|i| {
                let a = i as f64 / segs as f64 * TAU;
                Vec3::new(b.dist * a.cos(), b.dist * a.sin(), 0.0)
            })
            .collect(),
    }
}

/// 卫星轨道折线：母心要素采样后平移到母星当前位置。
fn moon_orbit_points(
    m: &crate::world::Moon,
    parent: Vec3,
    camera: &Camera,
    rect: Rect,
) -> Vec<Vec3> {
    moon_orbit_points_step(m, parent, camera, rect, 3.0, 360)
}

fn moon_orbit_points_step(
    m: &crate::world::Moon,
    parent: Vec3,
    camera: &Camera,
    rect: Rect,
    step_px: f64,
    max_segs: usize,
) -> Vec<Vec3> {
    let r_px = orbit_px_radius(m.a, camera, rect);
    let segs = ((TAU * r_px / step_px) as usize).clamp(64, max_segs.max(64));
    match m.elem {
        Some(e) => e
            .sample_orbit(segs, crate::world::now_days())
            .into_iter()
            .map(|p| p + parent)
            .collect(),
        None => (0..=segs)
            .map(|i| {
                let a = i as f64 / segs as f64 * TAU;
                parent + Vec3::new(m.a * a.cos(), m.a * a.sin(), 0.0)
            })
            .collect(),
    }
}

/* ============================ 轨道线拾取 ============================ */

/// 光标到某条折线（屏幕投影后）的最近距离（px）。
///
/// 采样点直接投影再算「点到线段」距离：透视压缩得最狠的远处也会
/// 正确贴合，被相机近平面裁掉的部分自然断开。
fn polyline_screen_distance(camera: &Camera, rect: Rect, pts: &[Vec3], pos: Pos2) -> f32 {
    let mut best = f32::INFINITY;
    let mut prev: Option<Pos2> = None;
    for w in pts {
        // 这里必须用不裁"出屏太远"的投影：巨圆夹住光标的那一段端点常在视口外
        let p = camera.project_raw(*w, &rect);
        if let (Some(a), Some(b)) = (prev, p) {
            best = best.min(segment_distance(pos, a, b));
        }
        prev = p;
    }
    best
}

fn segment_distance(p: Pos2, a: Pos2, b: Pos2) -> f32 {
    let ab = b - a;
    let len2 = ab.length_sq();
    if len2 <= 1e-6 {
        return (p - a).length();
    }
    let t = ((p - a).dot(ab) / len2).clamp(0.0, 1.0);
    (p - (a + ab * t)).length()
}

/// 悬停命中的轨道：名字、配色、世界坐标采样点（高亮时直接重画，不再算一遍）。
pub(crate) struct OrbitHit {
    pub name: String,
    pub rgb: [u8; 3],
    pub pts: Vec<Vec3>,
}

/// 轨道环的包围球是否可能落进视野（用来跳过完全看不见的大环，省掉采样）。
///
/// 判据放在**视线锥**里，而不是屏幕圆：巨圆在透视下畸变极重，
/// 屏幕上的"圆心到光标距离"和"半径"都不再是圆的几何量——
/// 海王星轨道有一侧只在 1.3 AU 外、另一侧在 60 AU 外，
/// 屏幕投影半径与 `au_per_px` 算出来的 20000px 能差一个数量级。
fn ring_may_be_visible(camera: &Camera, rect: Rect, center: Vec3, radius: f64) -> bool {
    let eye = camera.eye();
    let to_c = center - eye;
    let dist = to_c.length();
    if !dist.is_finite() || radius <= 0.0 {
        return true;
    }
    if dist <= radius {
        return true; // 相机就在包围球里，必然相交
    }
    let fwd = (camera.target - eye).normalized();
    let ang = (to_c.dot(fwd) / dist).clamp(-1.0, 1.0).acos();
    let aspect = rect.width() as f64 / rect.height().max(1.0) as f64;
    let ty = (crate::camera::FOV_Y * 0.5).tan();
    let half_diag = (ty * ty + (ty * aspect) * (ty * aspect)).sqrt().atan();
    let half_sphere = (radius / dist).clamp(0.0, 1.0).asin();
    ang <= half_diag + half_sphere
}

/// 光标悬停在哪条轨道线上（容差 `tol_px`）。
///
/// 只有当「轨道」开关打开、这条线确实画出来时才可能命中——行星、矮行星、卫星一视同仁。
/// 两个极端都要能拾取：屏幕上只有一两个像素的**亚像素小圆**，和半径几千像素、
/// 圆心在屏幕外的**超巨圆**（以前被 `6..=3*画布` 的半径筛子整段丢掉）。
pub(crate) fn orbit_at(
    camera: &Camera,
    world: &World,
    scene: &Scene,
    rect: Rect,
    pos: Pos2,
    tol_px: f32,
) -> Option<OrbitHit> {
    if !scene.show_orbits {
        return None;
    }
    let mut best: Option<(f32, OrbitHit)> = None;

    // 先做几何可行性判断，再采样：环的包围球整块在视野外就不必算。
    let visible = |center: Vec3, radius: f64, r_px: f64| -> bool {
        if r_px < ORBIT_DRAW_MIN_PX {
            return false; // 太小的圆本来就不画
        }
        ring_may_be_visible(camera, rect, center, radius)
    };

    let mut consider = |name: &str, rgb_c: [u8; 3], pts: Vec<Vec3>| {
        let d = polyline_screen_distance(camera, rect, &pts, pos);
        if d <= tol_px && best.as_ref().is_none_or(|(bd, _)| d < *bd) {
            best = Some((
                d,
                OrbitHit {
                    name: name.to_string(),
                    rgb: rgb_c,
                    pts,
                },
            ));
        }
    };
    for b in &world.bodies {
        if b.id == "sun" {
            continue;
        }
        let r_px = orbit_px_radius(b.dist, camera, rect);
        // 日心要素：圆心取太阳（焦点），不是天体当前位置
        let radius = b.elem.map_or(b.dist * 1.2, |e| e.a * (1.0 + e.ecc));
        if !visible(Vec3::ZERO, radius, r_px) {
            continue;
        }
        consider(
            b.name,
            b.rgb,
            orbit_points_step(b, camera, rect, ORBIT_PICK_STEP_PX, ORBIT_PICK_MAX_SEGS),
        );
    }
    if scene.show_moons {
        for m in &world.moons {
            let r_px = orbit_px_radius(m.a, camera, rect);
            let parent = world.body(m.parent).pos();
            let radius = m.elem.map_or(m.a * 1.2, |e| e.a * (1.0 + e.ecc));
            if !visible(parent, radius, r_px) {
                continue;
            }
            consider(
                m.name,
                m.rgb,
                moon_orbit_points_step(
                    m,
                    parent,
                    camera,
                    rect,
                    ORBIT_PICK_STEP_PX,
                    ORBIT_PICK_MAX_SEGS,
                ),
            );
        }
    }
    best.map(|(_, h)| h)
}

/// 高亮被悬停的那条轨道（比 1px 底图更亮更粗，给出"我抓到了谁"的确认感）。
fn highlight_orbit(painter: &Painter, camera: &Camera, rect: Rect, hit: &OrbitHit) {
    let stroke = Stroke::new(1.6, rgb(hit.rgb, 215));
    let mut run: Vec<Pos2> = Vec::new();
    let flush = |run: &mut Vec<Pos2>| {
        if run.len() >= 2 {
            painter.add(Shape::line(core::mem::take(run), stroke));
        } else {
            run.clear();
        }
    };
    for w in &hit.pts {
        match camera.project(*w, &rect) {
            Some(p) => run.push(p),
            None => flush(&mut run),
        }
    }
    flush(&mut run);
}

/// 悬停提示：光标旁的小牌子，写「火星轨道」。
fn orbit_tooltip(painter: &Painter, rect: Rect, pos: Pos2, name: &str, rgb_c: [u8; 3]) {
    let text = format!("{name}轨道");
    let galley = painter.layout_no_wrap(
        text,
        FontId::proportional(12.0),
        Color32::from_rgb(232, 237, 247),
    );
    let size = galley.size();
    let mut origin = pos2(pos.x + 14.0, pos.y - size.y - 10.0);
    if origin.x + size.x + 18.0 > rect.max.x {
        origin.x = pos.x - size.x - 16.0;
    }
    if origin.y < rect.min.y + 4.0 {
        origin.y = pos.y + 14.0;
    }
    let bg = Rect::from_min_size(
        pos2(origin.x - 7.0, origin.y - 4.0),
        vec2(size.x + 24.0, size.y + 8.0),
    );
    painter.rect_filled(
        bg,
        eframe::egui::CornerRadius::same(6),
        Color32::from_rgba_unmultiplied(14, 18, 28, 236),
    );
    painter.circle_filled(pos2(bg.min.x + 9.0, bg.center().y), 3.0, rgb(rgb_c, 255));
    painter.galley(pos2(bg.min.x + 16.0, origin.y), galley, FG);
}

enum CirclePlane {
    Xy,
}
fn push_circle_z0(sd: &mut SceneData, r: f64, segs: usize, rgb: [u8; 3], alpha: f32) {
    push_circle_plane(sd, r, segs, rgb, alpha, CirclePlane::Xy);
}

fn push_circle_plane(
    sd: &mut SceneData,
    r: f64,
    segs: usize,
    rgb: [u8; 3],
    alpha: f32,
    plane: CirclePlane,
) {
    if !r.is_finite() || r <= 0.0 {
        return;
    }
    let mut pts = Vec::with_capacity(segs + 1);
    for i in 0..=segs {
        let a = i as f64 / segs as f64 * TAU;
        let (x, y) = (r * a.cos(), r * a.sin());
        let p = match plane {
            CirclePlane::Xy => Vec3::new(x, y, 0.0),
        };
        pts.push(p);
    }
    sd.push_polyline(&pts, rgb, alpha);
}

/* ============================ 立体坐标系（gizmo） ============================ */

/// 小部件外框边长、正/负向轴长（px）
const GIZMO_SIZE: f32 = 124.0;
const GIZMO_POS: f32 = 40.0;
const GIZMO_NEG: f32 = 22.0;
/// 命中容差（px）
const GIZMO_TOL: f32 = 8.0;

/// 一根世界轴在小部件里的屏幕朝向。
pub struct GizmoAxis {
    /// 世界单位轴（黄道 +X / +Y / 北天极 +Z）
    pub unit: Vec3,
    pub label: &'static str,
    pub rgb: [u8; 3],
    /// 正方向的屏幕单位向量（y 向下）
    pub dir: Vec2,
    /// 正方向在视线上的投影：越大越远，用来决定遮挡顺序
    pub depth: f64,
}

/// 立体坐标系小部件：三根世界轴 + 本帧的 1 倍格距。
pub struct Gizmo {
    pub rect: Rect,
    pub center: Pos2,
    /// 轴端（100%）对应的世界距离（AU）
    pub scale_au: f64,
    pub axes: [GizmoAxis; 3],
}

/// 小部件的屏幕位置：右下角。
pub fn gizmo_rect(rect: Rect) -> Rect {
    Rect::from_min_max(
        pos2(
            rect.max.x - GIZMO_SIZE - 14.0,
            rect.max.y - GIZMO_SIZE - 14.0,
        ),
        pos2(rect.max.x - 14.0, rect.max.y - 14.0),
    )
}

/// 由相机姿态推出三根世界轴的屏幕朝向（纯解析，不依赖世界点在画面内）。
pub fn gizmo(camera: &Camera, rect: Rect) -> Gizmo {
    let eye = camera.eye();
    let fwd = (camera.target - eye).normalized();
    let right = fwd.cross(Vec3::Z).normalized();
    let up = right.cross(fwd);
    let axes = [
        (Vec3::new(1.0, 0.0, 0.0), "X", [255, 118, 108]),
        (Vec3::new(0.0, 1.0, 0.0), "Y", [138, 226, 158]),
        (Vec3::new(0.0, 0.0, 1.0), "Z", [128, 176, 255]),
    ]
    .map(|(unit, label, rgb)| {
        let sx = unit.dot(right);
        let sy = -unit.dot(up);
        let v = Vec2::new(sx as f32, sy as f32);
        // 轴几乎正对镜头时屏幕长度趋零，给个退化方向免得归一化炸成 NaN
        let dir = if v.length() > 1e-4 {
            v.normalized()
        } else {
            vec2(0.0, -1.0)
        };
        GizmoAxis {
            unit,
            label,
            rgb,
            dir,
            depth: unit.dot(fwd),
        }
    });
    Gizmo {
        rect: gizmo_rect(rect),
        center: gizmo_rect(rect).center(),
        scale_au: nice_step(view_radius_au(camera)),
        axes,
    }
}

/// 光标落在哪根轴上：返回轴下标与沿正方向的比例（可为负）。
pub fn gizmo_axis_at(g: &Gizmo, p: Pos2, tol: f32) -> Option<(usize, f32)> {
    let mut best: Option<(f32, usize, f32)> = None;
    for (i, ax) in g.axes.iter().enumerate() {
        let a = g.center - ax.dir * GIZMO_NEG;
        let b = g.center + ax.dir * GIZMO_POS;
        let d = segment_distance(p, a, b);
        if d <= tol && best.is_none_or(|(bd, _, _)| d < bd) {
            let t = ((p - g.center).dot(ax.dir) / GIZMO_POS).clamp(-GIZMO_NEG / GIZMO_POS, 1.0);
            best = Some((d, i, t));
        }
    }
    best.map(|(_, i, t)| (i, t))
}

/// 光标在小部件上对应的世界坐标；不在部件内返回 None。
///
/// 圆心 = 太阳（0, 0, 0），轴上任意点按「比例 × 本帧格距」落到该世界坐标。
pub fn gizmo_pick(g: &Gizmo, p: Pos2) -> Option<Vec3> {
    if !g.rect.contains(p) {
        return None;
    }
    if p.distance(g.center) <= 7.0 {
        return Some(Vec3::ZERO);
    }
    let (i, t) = gizmo_axis_at(g, p, GIZMO_TOL)?;
    Some(g.axes[i].unit * (f64::from(t) * g.scale_au))
}

/// 画小部件：背板、三轴（远的先画）、刻度、轴名、原点，以及悬停高亮与数值。
pub fn draw_gizmo(painter: &Painter, g: &Gizmo, hover: Option<Pos2>) {
    painter.rect_filled(
        g.rect,
        eframe::egui::CornerRadius::same(10),
        Color32::from_rgba_unmultiplied(14, 18, 28, 205),
    );
    painter.rect_stroke(
        g.rect,
        eframe::egui::CornerRadius::same(10),
        Stroke::new(1.0, Color32::from_rgba_unmultiplied(255, 255, 255, 26)),
        eframe::egui::StrokeKind::Inside,
    );

    let hovered = hover
        .filter(|p| g.rect.contains(*p))
        .and_then(|p| gizmo_axis_at(g, p, GIZMO_TOL));

    // 远的轴先画，近的压在上面
    let mut order: [usize; 3] = [0, 1, 2];
    order.sort_by(|&a, &b| g.axes[b].depth.total_cmp(&g.axes[a].depth));

    for i in order {
        let ax = &g.axes[i];
        let hot = hovered.is_some_and(|(hi, _)| hi == i);
        let alpha = if hot { 235 } else { 175 };
        let neg = g.center - ax.dir * GIZMO_NEG;
        let pos = g.center + ax.dir * GIZMO_POS;
        // 负半轴：细、淡，只做方向暗示
        painter.line_segment(
            [neg, g.center],
            Stroke::new(1.0, rgb(ax.rgb, if hot { 140 } else { 70 })),
        );
        painter.line_segment(
            [g.center, pos],
            Stroke::new(if hot { 2.0 } else { 1.2 }, rgb(ax.rgb, alpha)),
        );
        // 刻度：50% 与 100%
        let perp = vec2(-ax.dir.y, ax.dir.x);
        for t in [0.5f32, 1.0] {
            let c = g.center + ax.dir * (GIZMO_POS * t);
            painter.line_segment(
                [c - perp * 3.0, c + perp * 3.0],
                Stroke::new(1.0, rgb(ax.rgb, 150)),
            );
        }
        painter.text(
            g.center + ax.dir * (GIZMO_POS + 9.0),
            Align2::CENTER_CENTER,
            ax.label,
            FontId::proportional(11.0),
            rgb(ax.rgb, 235),
        );
    }

    // 原点（太阳）
    painter.circle_filled(
        g.center,
        3.0,
        Color32::from_rgba_unmultiplied(232, 237, 247, 220),
    );

    // 底部注明一格是多少
    painter.text(
        pos2(g.rect.center().x, g.rect.max.y - 9.0),
        Align2::CENTER_BOTTOM,
        format!("满格 {}", fmt_dist(g.scale_au)),
        FontId::proportional(9.5),
        Color32::from_rgba_unmultiplied(147, 160, 184, 200),
    );

    // 悬停：报出该点的世界坐标
    if let Some(p) = hover.filter(|p| g.rect.contains(*p)) {
        let text = if p.distance(g.center) <= 7.0 {
            "原点 0 AU".to_string()
        } else if let Some((i, t)) = gizmo_axis_at(g, p, GIZMO_TOL) {
            let ax = &g.axes[i];
            let v = f64::from(t) * g.scale_au;
            let sign = if v < 0.0 { "−" } else { "+" };
            format!("{} {}{}", ax.label, sign, fmt_dist(v.abs()))
        } else {
            String::new()
        };
        if !text.is_empty() {
            hint_pill(painter, g.rect, p, &text);
        }
    }
}

/// 光标旁的小提示牌（坐标系读数、右键跳转提示共用）。
fn hint_pill(painter: &Painter, area: Rect, pos: Pos2, text: &str) {
    let galley = painter.layout_no_wrap(
        text.to_string(),
        FontId::proportional(11.0),
        Color32::from_rgb(232, 237, 247),
    );
    let size = galley.size();
    let mut origin = pos2(pos.x + 14.0, pos.y - size.y - 10.0);
    if origin.x + size.x + 16.0 > area.max.x {
        origin.x = pos.x - size.x - 16.0;
    }
    if origin.y < area.min.y + 4.0 {
        origin.y = pos.y + 14.0;
    }
    let bg = Rect::from_min_size(
        pos2(origin.x - 7.0, origin.y - 4.0),
        vec2(size.x + 14.0, size.y + 8.0),
    );
    painter.rect_filled(
        bg,
        eframe::egui::CornerRadius::same(6),
        Color32::from_rgba_unmultiplied(20, 26, 38, 240),
    );
    painter.galley(origin, galley, FG);
}

/* ============================ 屏幕叠加层 ============================ */

/// 主入口：3D 回贴 + 标签/标记/提示。`hover` 为画布内的光标（悬停轨道用）。
pub fn draw_scene(
    painter: &Painter,
    camera: &Camera,
    scene: &Scene,
    world: &World,
    rect: Rect,
    hover: Option<Pos2>,
) -> Vec<HitTarget> {
    let ppp = painter.ctx().pixels_per_point();
    let sd = build_scene(camera, scene, world, rect, ppp);
    render3d::paint_scene(painter, rect, sd);
    draw_overlays(painter, camera, scene, world, rect, hover)
}

/// 叠加层；返回值是本帧所有可点目标（应用层存一帧，供右键跳转命中）。
fn draw_overlays(
    painter: &Painter,
    camera: &Camera,
    scene: &Scene,
    world: &World,
    rect: Rect,
    hover: Option<Pos2>,
) -> Vec<HitTarget> {
    let mut placer = LabelPlacer::new();
    let mut hits: Vec<HitTarget> = Vec::new();
    let height_pts = rect.height().max(1.0);

    // ---- 天体 ----
    let sun_p = camera.project(Vec3::ZERO, &rect);
    for b in &world.bodies {
        let pos = b.pos();
        let Some(p) = camera.project(pos, &rect) else {
            continue;
        };
        if !on_screen(p, rect, 60.0) {
            continue;
        }
        // 与太阳屏幕重合时省略标记/标签（2px 规则）
        if b.dist > 0.0
            && let Some(sp) = sun_p
            && p.distance(sp) < MERGE_PX
        {
            continue;
        }

        let dist_cam = pos.distance(camera.eye());
        let r_true = b.rkm / crate::world::AU_KM;
        let r_vis = if scene.true_size {
            r_true
        } else {
            r_true.max(min_visual_radius_au(dist_cam, height_pts, 2.5))
        };
        let r_px = render3d::unit_sphere_radius_px(r_vis, dist_cam, f64::from(height_pts));

        // 亚像素：画屏幕标记，否则 3D 球已可见。
        // 真实大小模式下标记尺寸按真实半径单调映射，不得反转大小次序。
        if r_px < 1.0 {
            if scene.true_size {
                let mark = true_mark_px(r_true);
                // 外圈柔光：2~3px 的点加一圈淡光才像"天体"，不然就是个像素
                painter.circle_filled(p, mark * 2.2, rgb(b.rgb, 34));
                painter.circle_filled(p, mark, rgb(b.rgb, 255));
            } else {
                let mark = 2.4f32;
                painter.circle_filled(p, mark, rgb(b.rgb, 255));
                painter.circle_stroke(p, mark + 2.5, Stroke::new(1.0, rgb(b.rgb, 80)));
            }
        } else if !scene.true_size {
            // 观赏模式：描边强调
            painter.circle_stroke(p, r_px as f32 + 1.5, Stroke::new(1.0, rgb(b.rgb, 70)));
        }

        // 可点目标：标记本身（右键跳转）
        hits.push(HitTarget::at(
            p,
            r_px.max(6.0) as f32,
            pos,
            b.name,
            b.rgb,
            b.pri,
        ));

        if !scene.show_labels {
            continue;
        }
        let mut sub = if b.dist == 0.0 {
            format!(
                "直径 {} km",
                crate::world::group_thousands((b.rkm * 2.0).round() as u64)
            )
        } else {
            fmt_dist(b.dist)
        };
        if r_px >= 6.0 {
            sub.push_str(&format!(
                " · ⌀ {} km",
                crate::world::group_thousands((b.rkm * 2.0).round() as u64)
            ));
        }
        let sub2: &str = &sub;
        if let Some(lr) = placer.place(
            painter,
            p,
            &[(b.name, 12.0, FG), (sub2, 11.0, SUB)],
            r_px.max(6.0) as f32 + 7.0,
            b.pri,
            rect,
        ) {
            hits.push(HitTarget::label(lr, p, pos, b.name, b.rgb, b.pri));
        }
    }

    // ---- 卫星 ----
    if scene.show_moons {
        for m in &world.moons {
            let pos = m.pos();
            let Some(p) = camera.project(pos, &rect) else {
                continue;
            };
            if !on_screen(p, rect, 40.0) {
                continue;
            }
            // 与母星屏幕重合
            let parent = world.body(m.parent);
            if let Some(pp) = camera.project(parent.pos(), &rect)
                && p.distance(pp) < MERGE_PX
            {
                continue;
            }

            let dist_cam = pos.distance(camera.eye());
            let r_true = m.rkm / crate::world::AU_KM;
            let r_vis = if scene.true_size {
                r_true
            } else {
                r_true.max(min_visual_radius_au(dist_cam, height_pts, 1.8))
            };
            let r_px = render3d::unit_sphere_radius_px(r_vis, dist_cam, f64::from(height_pts));
            if r_px < 1.0 {
                if scene.true_size {
                    let mark = true_mark_px(r_true);
                    painter.circle_filled(p, mark, rgb(m.rgb, 255));
                } else {
                    painter.circle_filled(p, 1.8, rgb(m.rgb, 255));
                    painter.circle_stroke(p, 4.0, Stroke::new(1.0, rgb(m.rgb, 70)));
                }
            }

            hits.push(HitTarget::at(
                p,
                r_px.max(4.0) as f32,
                pos,
                m.name,
                m.rgb,
                30,
            ));

            if !scene.show_labels {
                continue;
            }
            let sub = format!(
                "⌀ {} km",
                crate::world::group_thousands((m.rkm * 2.0).round() as u64)
            );
            let sub2: &str = &sub;
            if let Some(lr) = placer.place(
                painter,
                p,
                &[(m.name, 12.0, FG), (sub2, 11.0, SUB)],
                r_px.max(4.0) as f32 + 6.0,
                30,
                rect,
            ) {
                hits.push(HitTarget::label(lr, p, pos, m.name, m.rgb, 30));
            }
        }
    }

    // ---- 探测器 ----
    for pr in &world.probes {
        let pos = pr.pos();
        let Some(p) = camera.project(pos, &rect) else {
            continue;
        };
        if !on_screen(p, rect, 30.0) {
            continue;
        }
        if let Some(sp) = sun_p
            && p.distance(sp) < MERGE_PX
        {
            continue;
        }
        // 三角标记（朝上）
        let color = rgb(pr.rgb, 255);
        let tri = vec![
            pos2(p.x, p.y - 5.0),
            pos2(p.x + 4.5, p.y + 4.0),
            pos2(p.x - 4.5, p.y + 4.0),
        ];
        painter.add(Shape::convex_polygon(tri, color, Stroke::NONE));
        hits.push(HitTarget::at(p, 6.0, pos, pr.name, pr.rgb, pr.pri));
        if !scene.show_labels {
            continue;
        }
        let mut sub = fmt_dist(pr.dist);
        if !pr.note.is_empty() {
            sub.push_str(" · ");
            sub.push_str(pr.note);
        }
        let sub2: &str = &sub;
        if let Some(lr) = placer.place(
            painter,
            p,
            &[(pr.name, 12.0, FG), (sub2, 11.0, SUB)],
            9.0,
            pr.pri,
            rect,
        ) {
            hits.push(HitTarget::label(lr, p, pos, pr.name, pr.rgb, pr.pri));
        }
    }

    // ---- 恒星 ----
    for s in &world.stars {
        let pos = s.pos();
        let Some(p) = camera.project(pos, &rect) else {
            continue;
        };
        if !on_screen(p, rect, 30.0) {
            continue;
        }
        let sz = if s.far { 4.0f32 } else { 3.0f32 };
        painter.circle_filled(p, sz, rgb(s.rgb, 255));
        painter.circle_stroke(p, sz + 4.0, Stroke::new(1.0, rgb(s.rgb, 76)));
        hits.push(HitTarget::at(p, sz + 4.0, pos, s.name, s.rgb, s.pri));
        if !scene.show_labels {
            continue;
        }
        let sub = format!("{} 光年（黄纬 {:+.0}°）", s.d_ly, s.lat_deg);
        let sub2: &str = &sub;
        if let Some(lr) = placer.place(
            painter,
            p,
            &[(s.name, 12.0, FG), (sub2, 11.0, SUB)],
            sz + 8.0,
            s.pri,
            rect,
        ) {
            hits.push(HitTarget::label(lr, p, pos, s.name, s.rgb, s.pri));
        }
    }

    // ---- 区域带 / 壳层标签（圈线已由黄道膜取代，只留文字锚点）----
    for z in crate::world::zones() {
        ring_label(camera, painter, rect, (z.r0 + z.r1) * 0.5, z.name);
    }
    for sh in crate::world::shells() {
        ring_label(camera, painter, rect, sh.r, sh.name);
    }

    // ---- 行星区缩成一点时的提示 ----
    let au_px = camera.au_per_px(&rect);
    if 30.07 / au_px < 6.0
        && let Some(p) = camera.project(Vec3::ZERO, &rect)
    {
        painter.text(
            pos2(p.x + 14.0, p.y + 18.0),
            Align2::LEFT_CENTER,
            "← 八大行星全部缩在这一个点里",
            FontId::proportional(11.0),
            SUB,
        );
    }

    // ---- 立体坐标系（右下角，可悬停读坐标、点击定位）与悬停提示 ----
    let giz = gizmo(camera, rect);
    let canvas_hover = hover.filter(|p| !giz.rect.contains(*p));

    if let Some(p) = canvas_hover {
        if let Some(h) = hit_at(&hits, p) {
            // 悬停星体：描一圈 + 提示右键跳转（比轨道线更具体，优先）
            painter.circle_stroke(h.marker, 7.5, Stroke::new(1.3, rgb(h.rgb, 225)));
            hint_pill(painter, rect, p, &format!("右键跳转 · {}", h.name));
        } else if let Some(orb) = orbit_at(camera, world, scene, rect, p, 7.0) {
            // 悬停轨道线：高亮这条线 + 报出名字（行星、矮行星、卫星同一套）
            highlight_orbit(painter, camera, rect, &orb);
            orbit_tooltip(painter, rect, p, &orb.name, orb.rgb);
        }
    }

    // 小部件最后画，压在所有叠加层之上
    draw_gizmo(painter, &giz, hover);
    hits
}

fn ring_label(camera: &Camera, painter: &Painter, rect: Rect, r_au: f64, text: &str) {
    let r_px = orbit_px_radius(r_au, camera, rect);
    if !(46.0..=20_000.0).contains(&r_px) {
        return;
    }
    // 标签放在黄道面上 +Y 方向的环缘
    let Some(p) = camera.project(Vec3::new(0.0, r_au, 0.0), &rect) else {
        return;
    };
    if p.y < rect.min.y + 10.0 || p.y > rect.max.y - 10.0 {
        return;
    }
    painter.text(
        pos2(p.x, p.y + 3.0),
        Align2::CENTER_TOP,
        text,
        FontId::proportional(11.0),
        Color32::from_rgba_unmultiplied(190, 205, 230, 215),
    );
}

/* ============================ 比例尺 / 读数 ============================ */

/// 比例尺：`y0` 为横线所在的 y。
pub fn draw_scale_bar(painter: &Painter, camera: &Camera, rect: Rect, y0: f32) {
    let au_px = camera.au_per_px(&rect);
    let target = 130.0 * au_px;
    let len = nice_step(target);
    let px = (len / au_px) as f32;
    if !(20.0..=rect.width() * 0.9).contains(&px) {
        return;
    }
    let x0 = rect.min.x + 16.0;
    let st = Stroke::new(1.5, Color32::from_rgba_unmultiplied(232, 237, 247, 215));
    painter.line_segment([pos2(x0, y0 - 5.0), pos2(x0, y0)], st);
    painter.line_segment([pos2(x0, y0), pos2(x0 + px, y0)], st);
    painter.line_segment([pos2(x0 + px, y0), pos2(x0 + px, y0 - 5.0)], st);

    let label = scale_bar_label(len);
    painter.text(
        pos2(x0, y0 - 8.0),
        Align2::LEFT_BOTTOM,
        label,
        FontId::proportional(12.0),
        Color32::from_rgba_unmultiplied(232, 237, 247, 230),
    );
}

/// 比例尺标签。主单位来自 `world::dist`；只有主单位不是光年时，才补换算。
pub(crate) fn scale_bar_label(len: f64) -> String {
    let main = crate::world::dist(len);
    if main.is_ly() {
        return main.text;
    }
    let ly = len / LY_AU;
    if ly >= 0.01 {
        let v = if ly >= 10.0 {
            format!("{ly:.0}")
        } else {
            format!("{ly:.2}")
        };
        format!("{}（{v} 光年）", main.text)
    } else {
        format!("{}（光走 {}）", main.text, fmt_light(len / C_AU_PER_S))
    }
}

/// 读数面板需要的数字
pub struct Readout {
    pub px_au: f64,
    pub half_au: f64,
    pub light_px: f64,
    pub light_edge: f64,
}

pub fn readout(camera: &Camera, rect: Rect) -> Readout {
    let px = camera.au_per_px(&rect);
    Readout {
        px_au: px,
        half_au: (rect.width() as f64 / 2.0) * px,
        light_px: px / C_AU_PER_S,
        light_edge: (rect.width() as f64 / 2.0) * px / C_AU_PER_S,
    }
}

/// 光速演示已到达的天体
pub fn light_reached(world: &World, light_t: f64) -> String {
    let r = light_t * C_AU_PER_S;
    let mut hits: Vec<(f64, &str)> = Vec::new();
    for b in &world.bodies {
        if b.dist > 0.0 && b.dist <= r {
            hits.push((b.dist, b.name));
        }
    }
    for p in &world.probes {
        if p.dist <= r {
            hits.push((p.dist, p.name));
        }
    }
    for s in &world.stars {
        if s.dist_au() <= r {
            hits.push((s.dist_au(), s.name));
        }
    }
    hits.sort_by(|a, b| a.0.partial_cmp(&b.0).unwrap_or(std::cmp::Ordering::Equal));
    if hits.is_empty() {
        return "—".to_string();
    }
    let start = hits.len().saturating_sub(3);
    hits[start..]
        .iter()
        .map(|h| h.1)
        .collect::<Vec<_>>()
        .join("、")
}

// keep egui::Shape import used
#[allow(unused_imports)]
use eframe::egui::Shape;
