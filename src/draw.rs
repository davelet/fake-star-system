//! 3D 场景构建与屏幕叠加层。
//!
//! 职责边界：
//! - [`build_scene`]：把 World + Camera + 显示开关组装成 [`SceneData`]（球体实例 + 线段），
//!   顶点为相机相对坐标（NFR-10 精度链路）；
//! - [`draw_scene`]：3D 回贴后再用 egui painter 画标签、亚像素标记、比例尺、提示。
//! - 标签投影走 [`Camera::project`]（f64 全精度，不经 GPU）。

use std::f64::consts::TAU;

use eframe::egui::{Align2, Color32, FontId, Painter, Pos2, Rect, Stroke, pos2, vec2};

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
/// 记尺寸按真实半径单调映射（以太阳为满标），保证「太阳 > 木星 > 地球 > 谷神星」
/// 的大小次序不被反转——否则固定的 2.4px 标记会让地球看起来比太阳还大。
pub(crate) fn true_mark_px(r_true_au: f64) -> f32 {
    const SUN_R_AU: f64 = 695_700.0 / crate::world::AU_KM;
    let t = (r_true_au / SUN_R_AU).clamp(0.0, 1.0).sqrt() as f32;
    0.5 + 1.9 * t // 0.5 ~ 2.4 px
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

/* ============================ 标签避让 ============================ */

struct LabelPlacer {
    placed: Vec<Rect>,
}

impl LabelPlacer {
    fn new() -> Self {
        Self { placed: Vec::new() }
    }

    fn place(
        &mut self,
        painter: &Painter,
        pos: Pos2,
        lines: &[(&str, f32, Color32)],
        gap: f32,
        pri: i32,
        clip: Rect,
    ) {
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
        let Some(rect) = chosen else { return };
        self.placed.push(rect);

        let mut y = rect.min.y;
        for galley in galleys {
            let gh = galley.size().y;
            painter.galley(pos2(rect.min.x, y), galley, FG);
            y += gh + 2.0;
        }
    }
}

/* ============================ 显示开关 ============================ */

pub struct Scene {
    pub show_sky: bool,
    /// 轨道椭圆线（默认关闭：真实位置由开普勒星历给出，轨道线按需求只留开关）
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
            show_orbits: false,
            show_labels: true,
            show_moons: true,
            show_membrane: true,
            true_size: true,
            light_on: false,
            light_t: 0.0,
        }
    }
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
        sd.push_sphere(pos, r_vis, b.rgb, 0.0);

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

    // ---- 轨道椭圆 ----
    if scene.show_orbits {
        let days = crate::world::now_days();
        let orbit_alpha = 0.18f32;
        for b in &world.bodies {
            if b.id == "sun" {
                continue;
            }
            // 屏幕角尺寸太小就不画，避免缩成一坨
            let r_px = orbit_px_radius(b.dist, camera, rect);
            if !(1.5..=40_000.0).contains(&r_px) {
                continue;
            }
            if let Some(elem) = b.elem {
                let pts = elem.sample_orbit(128, days);
                sd.push_polyline(&pts, b.rgb, orbit_alpha);
            } else {
                // 无六根数退回正圆（数据缺省语义）
                let segs = 96;
                let mut pts = Vec::with_capacity(segs + 1);
                for i in 0..=segs {
                    let a = i as f64 / segs as f64 * TAU;
                    pts.push(Vec3::new(b.dist * a.cos(), b.dist * a.sin(), 0.0));
                }
                sd.push_polyline(&pts, b.rgb, orbit_alpha);
            }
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
            sd.push_sphere(pos, r_vis, m.rgb, 0.0);

            // 卫星轨道
            if scene.show_orbits {
                let r_px = orbit_px_radius(m.a, camera, rect);
                if (1.5..=40_000.0).contains(&r_px)
                    && let Some(elem) = m.elem
                {
                    let days = crate::world::now_days();
                    let pts: Vec<Vec3> = elem
                        .sample_orbit(64, days)
                        .into_iter()
                        .map(|p| p + parent.pos())
                        .collect();
                    sd.push_polyline(&pts, m.rgb, 0.13);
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
        let r = min_visual_radius_au(dist_cam, height_pts, if s.far { 2.2 } else { 1.6 });
        sd.push_sphere(pos, r, s.rgb, 0.85);
    }

    // ---- 黄道膜：几乎透明的黄道平面 ----
    if scene.show_membrane {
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

/* ============================ 屏幕叠加层 ============================ */

/// 主入口：3D 回贴 + 标签/标记/提示。
pub fn draw_scene(painter: &Painter, camera: &Camera, scene: &Scene, world: &World, rect: Rect) {
    let ppp = painter.ctx().pixels_per_point();
    let sd = build_scene(camera, scene, world, rect, ppp);
    render3d::paint_scene(painter, rect, sd);
    draw_overlays(painter, camera, scene, world, rect);
}

fn draw_overlays(painter: &Painter, camera: &Camera, scene: &Scene, world: &World, rect: Rect) {
    let mut placer = LabelPlacer::new();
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
        placer.place(
            painter,
            p,
            &[(b.name, 12.0, FG), (sub2, 11.0, SUB)],
            r_px.max(6.0) as f32 + 7.0,
            b.pri,
            rect,
        );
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

            if !scene.show_labels {
                continue;
            }
            let sub = format!(
                "⌀ {} km",
                crate::world::group_thousands((m.rkm * 2.0).round() as u64)
            );
            let sub2: &str = &sub;
            placer.place(
                painter,
                p,
                &[(m.name, 12.0, FG), (sub2, 11.0, SUB)],
                r_px.max(4.0) as f32 + 6.0,
                30,
                rect,
            );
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
        if !scene.show_labels {
            continue;
        }
        let mut sub = fmt_dist(pr.dist);
        if !pr.note.is_empty() {
            sub.push_str(" · ");
            sub.push_str(pr.note);
        }
        let sub2: &str = &sub;
        placer.place(
            painter,
            p,
            &[(pr.name, 12.0, FG), (sub2, 11.0, SUB)],
            9.0,
            pr.pri,
            rect,
        );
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
        if !scene.show_labels {
            continue;
        }
        let sub = format!("{} 光年（黄纬 {:+.0}°）", s.d_ly, s.lat_deg);
        let sub2: &str = &sub;
        placer.place(
            painter,
            p,
            &[(s.name, 12.0, FG), (sub2, 11.0, SUB)],
            sz + 8.0,
            s.pri,
            rect,
        );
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
