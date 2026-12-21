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
use crate::typeahead::Jump;
use crate::world::{C_AU_PER_S, Galaxy, LY_AU, World, fmt_dist, fmt_light, nice_step};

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

/// 系外行星轨道：比卫星轨道稍淡——一个系统里常有五六条
const EXO_ORBIT_ALPHA: f32 = 0.13;
/// 绕日探测器轨道（如帕克）：既非行星也非卫星，用独立透明度。
const PROBE_ORBIT_ALPHA: f32 = 0.22;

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

/// 星系盘长轴在屏幕上的半径（px）。
fn galaxy_radius_px(g: &Galaxy, dist_cam: f64, height_pts: f32) -> f64 {
    render3d::unit_sphere_radius_px(g.radius_au(), dist_cam, f64::from(height_pts))
}

/// 星系贴片的细节档（0~1）：屏幕上不到十几像素时把碎块抹平，免得亚像素噪声闪烁。
pub(crate) fn galaxy_detail(r_px: f64) -> f32 {
    let t = ((r_px - 14.0) / 56.0).clamp(0.0, 1.0);
    (t * t * (3.0 - 2.0 * t)) as f32
}

/// 本帧要画的星系：(星系, 整体不透明度)。河外星系永远在；
/// 银河系要等相机离开盘面才显形——在太阳系里她只是身后的背景星带。
pub(crate) fn visible_galaxies(world: &World, eye: Vec3) -> Vec<(&Galaxy, f32)> {
    let mut list: Vec<(&Galaxy, f32)> = world.galaxies.iter().map(|g| (g, 1.0)).collect();
    let fade = world.milky_way.exit_fade(eye);
    if fade > 0.01 {
        list.push((&world.milky_way, fade));
    }
    list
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
    /// 点它该跳到哪、按多大的球取景（天体 = 真实半径，星系 = 盘半径，点目标 = 0）
    pub jump: Jump,
    pub name: String,
    pub rgb: [u8; 3],
    pub pri: i32,
}

impl HitTarget {
    fn at(marker: Pos2, radius_px: f32, jump: Jump, name: &str, rgb: [u8; 3], pri: i32) -> Self {
        let r = radius_px.max(6.0);
        Self {
            rect: Rect::from_center_size(marker, vec2(r * 2.0, r * 2.0)),
            marker,
            jump,
            name: name.to_string(),
            rgb,
            pri,
        }
    }

    fn label(rect: Rect, marker: Pos2, jump: Jump, name: &str, rgb: [u8; 3], pri: i32) -> Self {
        Self {
            rect,
            marker,
            jump,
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

/// 深度淡出的下限：再远也留一点影子，不至于"远了就彻底消失"。
pub(crate) const LABEL_MIN_ALPHA: f32 = 0.15;
/// 淡出区间（× 视距）：注视平面的 3 倍以内满亮，60 倍以外落到下限。
const LABEL_FADE_NEAR: f64 = 3.0;
const LABEL_FADE_FAR: f64 = 60.0;

/// 标签按"离相机多远"淡出：越近越清楚，越远越透明。
///
/// 这个视图跨 12 个数量级，`dist_cam` 的绝对值没有可比性，所以用**相对视距**
/// （`dist_cam / camera.dist`，1 = 注视平面）归一，再在对数域插值：
/// 3 倍视距内满亮，60 倍以外只剩 [`LABEL_MIN_ALPHA`]。
/// 线性插值在这儿等于没有——不是全亮就是全灭。
pub(crate) fn label_fade(camera: &Camera, world: Vec3) -> f32 {
    let d = world.distance(camera.eye());
    if !(d.is_finite() && d > 0.0) {
        return 1.0;
    }
    // 比注视平面还近的（贴着看的天体）不额外加亮，封顶 1.0
    let ratio = (d / camera.dist.max(1e-12)).max(1.0);
    if ratio <= LABEL_FADE_NEAR {
        return 1.0;
    }
    let t = ((ratio / LABEL_FADE_NEAR).ln() / (LABEL_FADE_FAR / LABEL_FADE_NEAR).ln())
        .clamp(0.0, 1.0) as f32;
    1.0 - (1.0 - LABEL_MIN_ALPHA) * t
}

/// 只压 alpha，不动色相（标签文字用它做深度淡出）。
fn faded(c: Color32, k: f32) -> Color32 {
    let a = (f32::from(c.a()) * k.clamp(0.0, 1.0)).round() as u8;
    Color32::from_rgba_unmultiplied(c.r(), c.g(), c.b(), a)
}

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

/* ============================ 探测器近距示意图 ============================ */

/// 屏幕上多大才从三角标记换成外观草图（px，取图幅长边）。
pub(crate) const SKETCH_MIN_PX: f32 = 16.0;
/// 跳跃落点（0.05 AU）处草图大概多大；最近不超过 [`SKETCH_MAX_PX`]。
pub(crate) const SKETCH_MAX_PX: f32 = 300.0;
const SKETCH_REF_AU: f64 = 0.05;
const SKETCH_REF_PX: f32 = 110.0;

/// 草图边长（px）随相机距离变化的映射：`0.05 AU → 110 px`，远看线性缩小，近看封顶。
///
/// 探测器没有真实半径（几米在 AU 尺度下是 1e-11 px），所以这里完全按"离得多近"决定画多大，
/// 和 3D 小球那套 `min_visual_radius_au` 是两条独立的路：小球负责远看的一个点，
/// 草图负责贴脸时"这是哪台机器"。
pub(crate) fn probe_sketch_px(dist_cam: f64) -> f32 {
    if !(dist_cam.is_finite() && dist_cam > 0.0) {
        return 0.0;
    }
    let k = (SKETCH_REF_AU / dist_cam) as f32;
    (SKETCH_REF_PX * k).clamp(0.0, SKETCH_MAX_PX)
}

/// 草图的局部坐标系：`u` 向右、`v` 向上，单位 ≈ 图幅半宽；`deg` 给整机一个固定倾角。
///
/// 姿态是**一律固定的屏幕朝向**，不跟 3D 视线转——这是"图鉴线稿"，不是渲染体。
struct Sketch {
    c: Pos2,
    s: f32,
    cos: f32,
    sin: f32,
}

impl Sketch {
    fn new(c: Pos2, px: f32, deg: f32) -> Self {
        let r = deg.to_radians();
        Self {
            c,
            s: px * 0.5,
            cos: r.cos(),
            sin: r.sin(),
        }
    }

    fn p(&self, u: f32, v: f32) -> Pos2 {
        let v = -v; // 屏幕 y 向下，翻一下才"朝上"
        self.c
            + vec2(
                (u * self.cos - v * self.sin) * self.s,
                (u * self.sin + v * self.cos) * self.s,
            )
    }

    fn poly(&self, pts: &[(f32, f32)]) -> Vec<Pos2> {
        pts.iter().map(|(u, v)| self.p(*u, *v)).collect()
    }

    fn ellipse(&self, cu: f32, cv: f32, ru: f32, rv: f32, n: usize) -> Vec<Pos2> {
        (0..n)
            .map(|i| {
                let t = i as f32 / n as f32 * TAU as f32;
                self.p(cu + ru * t.cos(), cv + rv * t.sin())
            })
            .collect()
    }

    fn rect(&self, u0: f32, v0: f32, u1: f32, v1: f32) -> Vec<Pos2> {
        self.poly(&[(u0, v0), (u1, v0), (u1, v1), (u0, v1)])
    }
}

/// 贴脸时把探测器画成对应机型的外观草图；认不出的机型退回菱形。
fn draw_probe_sketch(painter: &Painter, p: Pos2, px: f32, name: &str, color: [u8; 3]) {
    let line = rgb(color, 205);
    let fill = rgb(color, 26);
    let w = (px / 90.0).clamp(1.0, 2.4);
    let stroke = Stroke::new(w, line);

    if name.contains("旅行者") {
        voyager_sketch(painter, &Sketch::new(p, px, -12.0), color, stroke, fill, w);
    } else if name.contains("新视野") {
        new_horizons_sketch(painter, &Sketch::new(p, px, 8.0), color, stroke, fill, w);
    } else if name.contains("帕克") {
        parker_sketch(painter, &Sketch::new(p, px, 0.0), color, stroke, fill, w);
    } else {
        let ic = Sketch::new(p, px, 0.0);
        painter.add(Shape::convex_polygon(
            ic.poly(&[(0.0, 0.8), (0.8, 0.0), (0.0, -0.8), (-0.8, 0.0)]),
            fill,
            stroke,
        ));
        painter.circle_stroke(p, px * 0.06, stroke);
    }
}

/// 旅行者 1/2 号：3.7 m 高增益天线 + 十边形舱体 + 同位素电源吊臂 + 科学扫描平台。
fn voyager_sketch(
    painter: &Painter,
    ic: &Sketch,
    color: [u8; 3],
    stroke: Stroke,
    fill: Color32,
    w: f32,
) {
    // 天线：抛物面近似成斜置椭圆的盘口（内圈是馈源）
    painter.add(Shape::convex_polygon(
        ic.ellipse(-0.30, 0.26, 0.46, 0.30, 40),
        fill,
        stroke,
    ));
    painter.add(Shape::closed_line(
        ic.ellipse(-0.30, 0.26, 0.44, 0.285, 40),
        stroke,
    ));
    painter.add(Shape::closed_line(
        ic.ellipse(-0.30, 0.26, 0.12, 0.08, 20),
        Stroke::new(w * 0.8, rgb(color, 170)),
    ));
    // 馈源支杆
    painter.add(Shape::line(
        vec![ic.p(-0.30, 0.26), ic.p(0.10, 0.06)],
        Stroke::new(w * 0.7, rgb(color, 150)),
    ));

    // 十边形舱体
    let body: Vec<(f32, f32)> = (0..10)
        .map(|i| {
            let t = std::f32::consts::TAU * i as f32 / 10.0 + 0.15;
            (0.40 + 0.28 * t.cos(), -0.08 + 0.28 * t.sin())
        })
        .collect();
    painter.add(Shape::convex_polygon(ic.poly(&body), fill, stroke));
    // 舱体上的金唱片
    painter.circle_stroke(
        ic.p(0.32, -0.04),
        ic.s * 0.06,
        Stroke::new(w * 0.8, rgb(color, 190)),
    );

    // 同位素电源吊臂：一根长杆 + 三节电源
    let boom = vec![ic.p(0.55, -0.26), ic.p(1.05, -0.62)];
    painter.add(Shape::line(boom, Stroke::new(w * 0.8, rgb(color, 165))));
    for (i, k) in [0.55f32, 0.75, 0.95].iter().enumerate() {
        let u = 0.55 + 0.50 * k;
        let v = -0.26 - 0.36 * k;
        painter.add(Shape::convex_polygon(
            ic.ellipse(u, v, 0.055, 0.055, 12),
            rgb(color, if i == 0 { 120 } else { 90 }),
            Stroke::new(w * 0.6, rgb(color, 150)),
        ));
    }

    // 科学扫描平台：舱体下方伸出的短臂 + 方头
    painter.add(Shape::line(
        vec![ic.p(0.30, -0.32), ic.p(0.18, -0.80)],
        Stroke::new(w * 0.8, rgb(color, 165)),
    ));
    painter.add(Shape::convex_polygon(
        ic.rect(0.04, -0.94, 0.28, -0.76),
        rgb(color, 70),
        Stroke::new(w * 0.6, rgb(color, 170)),
    ));

    // 磁强计长杆：从舱体往左下伸、末端一个小探头（别横穿天线盘）
    painter.add(Shape::line(
        vec![ic.p(0.20, -0.26), ic.p(-0.60, -0.90)],
        Stroke::new(w * 0.6, rgb(color, 130)),
    ));
    painter.add(Shape::convex_polygon(
        ic.rect(-0.70, -0.98, -0.56, -0.86),
        rgb(color, 70),
        Stroke::new(w * 0.6, rgb(color, 150)),
    ));
}

/// 新视野号：大天线 + 三明治式舱体 + 侧面 RTG + 伸出的仪器臂。
fn new_horizons_sketch(
    painter: &Painter,
    ic: &Sketch,
    color: [u8; 3],
    stroke: Stroke,
    fill: Color32,
    w: f32,
) {
    // 2.1 m 天线盘
    painter.add(Shape::convex_polygon(
        ic.ellipse(-0.22, 0.34, 0.42, 0.26, 36),
        fill,
        stroke,
    ));
    painter.add(Shape::closed_line(
        ic.ellipse(-0.22, 0.34, 0.40, 0.245, 36),
        stroke,
    ));
    painter.add(Shape::line(
        vec![ic.p(-0.22, 0.34), ic.p(0.05, 0.02)],
        Stroke::new(w * 0.7, rgb(color, 150)),
    ));

    // 舱体
    painter.add(Shape::convex_polygon(
        ic.rect(0.02, -0.34, 0.62, 0.04),
        fill,
        stroke,
    ));
    // 侧面 RTG（小圆柱）
    painter.add(Shape::convex_polygon(
        ic.rect(0.66, -0.30, 0.92, -0.12),
        rgb(color, 95),
        Stroke::new(w * 0.7, rgb(color, 165)),
    ));
    // 星敏感器
    painter.circle_stroke(
        ic.p(0.20, 0.14),
        ic.s * 0.05,
        Stroke::new(w * 0.7, rgb(color, 180)),
    );
    // 仪器臂
    painter.add(Shape::line(
        vec![ic.p(0.10, -0.34), ic.p(-0.20, -0.86)],
        Stroke::new(w * 0.8, rgb(color, 165)),
    ));
    painter.add(Shape::convex_polygon(
        ic.rect(-0.32, -1.00, -0.10, -0.82),
        rgb(color, 60),
        Stroke::new(w * 0.6, rgb(color, 165)),
    ));
    painter.add(Shape::line(
        vec![ic.p(0.50, -0.10), ic.p(1.02, -0.26)],
        Stroke::new(w * 0.6, rgb(color, 130)),
    ));
}

/// 帕克太阳探测器：标志性的碳复合材料隔热罩（侧看是一条扁盘）+ 身后的舱体与两块小翼。
fn parker_sketch(
    painter: &Painter,
    ic: &Sketch,
    color: [u8; 3],
    stroke: Stroke,
    fill: Color32,
    w: f32,
) {
    // 隔热罩：正视是圆盘，这里取侧前方视角，压成一条六边扁盘
    painter.add(Shape::convex_polygon(
        ic.poly(&[
            (-0.98, 0.24),
            (-0.62, 0.40),
            (0.62, 0.40),
            (0.98, 0.24),
            (0.62, 0.08),
            (-0.62, 0.08),
        ]),
        rgb(color, 60),
        stroke,
    ));
    // 罩沿的高光
    painter.add(Shape::line(
        vec![ic.p(-0.96, 0.245), ic.p(0.96, 0.245)],
        Stroke::new(w * 0.7, rgb(color, 190)),
    ));

    // 舱体（躲在罩后面）
    painter.add(Shape::convex_polygon(
        ic.rect(-0.30, -0.34, 0.30, 0.06),
        fill,
        Stroke::new(w * 0.8, rgb(color, 175)),
    ));
    // 散热器格栅
    for k in 0..3 {
        let v = -0.06 - 0.09 * k as f32;
        painter.add(Shape::line(
            vec![ic.p(-0.24, v), ic.p(0.24, v)],
            Stroke::new(w * 0.6, rgb(color, 120)),
        ));
    }
    // 两块太阳能翼：从舱体底角伸出，不留缝
    for sgn in [-1.0f32, 1.0] {
        painter.add(Shape::line(
            vec![ic.p(sgn * 0.28, -0.34), ic.p(sgn * 0.42, -0.36)],
            Stroke::new(w * 0.7, rgb(color, 165)),
        ));
        painter.add(Shape::convex_polygon(
            ic.poly(&[
                (sgn * 0.40, -0.30),
                (sgn * 0.94, -0.24),
                (sgn * 0.94, -0.38),
                (sgn * 0.40, -0.46),
            ]),
            rgb(color, 45),
            Stroke::new(w * 0.7, rgb(color, 160)),
        ));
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
    /// 系外行星（默认开启）：绕其他恒星的行星，球体与轨道都由这个开关控制
    pub show_exoplanets: bool,
    /// 恒星（默认开启）：包括远处地标；关掉只剩太阳系和星系
    pub show_stars: bool,
    /// 探测器（默认开启）：点目标，标记加标签
    pub show_probes: bool,
    /// 恒星/系外行星的距离上限（光年）：只画更近的，`f64::INFINITY` = 全部
    pub star_max_ly: f64,
    /// 系外行星只保留宜居带（默认关 = 全部）
    pub exo_hz_only: bool,
    /// 标签密度：只放 `pri <= label_pri` 的标签（99 = 全部）
    pub label_pri: i32,
    /// 黄道膜（默认开启）：几乎透明的黄道平面，穿越时有薄纱感
    pub show_membrane: bool,
    /// 观赏模式开关（D1 默认关 = 真实大小）。false 时给亚像素天体加最小视觉尺寸。
    pub true_size: bool,
    pub light_on: bool,
    pub light_t: f64,
    /// 自动跟踪（相机行为）：光圈扩大时自动拉远视角，让整圈始终在屏幕内
    pub light_follow: bool,
    /// 暂停光行推进（光膜保持显示，只是不再扩大）
    pub light_paused: bool,
    /// 纯净地图模式（Tab 切换）：隐藏交互性 2D 叠加——提示气泡、坐标系；
    /// 面板/比例尺/搜索 HUD 由应用层一并收起。天体与区域标签照常显示，
    /// 否则认不出地图上的天体。3D 地图本体照常绘制。
    pub clean_map: bool,
}

impl Default for Scene {
    fn default() -> Self {
        Self {
            show_sky: true,
            show_orbits: true,
            show_labels: true,
            show_moons: true,
            show_exoplanets: true,
            show_stars: true,
            show_probes: true,
            star_max_ly: f64::INFINITY,
            exo_hz_only: false,
            label_pri: 99,
            show_membrane: true,
            true_size: true,
            light_on: false,
            light_t: 0.0,
            light_follow: false,
            light_paused: false,
            clean_map: false,
        }
    }
}

/// 过滤/标签的判定集中在这里：绘制、拾取、天体列表三处共用同一套规则，
/// 免得出现「列表里有、画面上没有」这种对不上的情况。
impl Scene {
    /// 这颗恒星画不画：总开关 + 距离上限。
    pub fn star_visible(&self, s: &crate::world::Star) -> bool {
        self.show_stars && s.d_ly <= self.star_max_ly
    }

    /// 这颗系外行星画不画：系外行星开关 + 宜居带筛选 + 跟着母星的距离上限。
    pub fn exo_visible(&self, p: &crate::world::ExoPlanet) -> bool {
        self.show_exoplanets && (!self.exo_hz_only || p.hz) && p.parent_ly <= self.star_max_ly
    }

    /// 这个优先级的标签放不放：`show_labels` 是总开关，`label_pri` 是密度。
    /// 纯净地图模式仍放标签——标签是辨认天体的核心，不属于要收起的"功能"。
    pub fn label_ok(&self, pri: i32) -> bool {
        self.show_labels && pri <= self.label_pri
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
        // 小行星：岩石型（与矮行星同档，靠大小和标签区分）
        "vesta" | "pallas" | "hygiea" => 2.0,
        _ => 0.0,
    }
}

/// 卫星：一律岩石型（冰卫星的底色已经偏白，斑驳+极冠足够像）。
pub(crate) fn moon_style(_name: &str) -> f32 {
    2.0
}

/// 行星环的颗粒色：以行星本体色为底，掺 45% 白——环是冰与岩屑，比本体更亮更灰。
fn ring_rgb(base: [u8; 3]) -> [u8; 3] {
    let mix = |c: u8| -> u8 {
        let v = f32::from(c) * 0.55 + 255.0 * 0.45;
        v.clamp(0.0, 255.0) as u8
    };
    [mix(base[0]), mix(base[1]), mix(base[2])]
}

/// 把一圈环带塞进场景。
///
/// - 半径：`ring.bands` 是真实公里数，`au_per_km` 把公里折成 AU（观赏模式已按 `r_vis/r_true` 放大）；
/// - 屏幕上外缘不到 2 px 就整圈丢掉（土星在远视角下本来就剩一个点）；
/// - 环面与视线夹角小于约 3° 时，零厚度几何会薄到漏光，退回两条细线（近真实观测的「环消失成一条线」）。
fn push_planet_ring(
    sd: &mut SceneData,
    camera: &Camera,
    rect: Rect,
    center: Vec3,
    ring: &crate::world::Ring,
    scale: f64,
    base_rgb: [u8; 3],
) {
    let scale = if scale.is_finite() && scale > 0.0 {
        scale
    } else {
        1.0
    };
    let au_per_km = scale / crate::world::AU_KM;
    let au_px = camera.au_per_px(&rect).max(1e-30);
    let r_out_px = ring.r_out_km * au_per_km / au_px;
    if r_out_px < 2.0 {
        return;
    }
    let rgb = ring_rgb(base_rgb);
    let to_cam = (camera.eye() - center).normalized();
    if to_cam.dot(ring.normal()).abs() < 0.05 {
        let segs = 96usize;
        for (r_km, alpha) in [(ring.r_in_km, 0.50f32), (ring.r_out_km, 0.40f32)] {
            let r = r_km * au_per_km;
            let mut pts = Vec::with_capacity(segs + 1);
            for i in 0..=segs {
                let a = i as f64 / segs as f64 * TAU;
                pts.push(center + ring.axis_a() * (r * a.cos()) + ring.axis_b() * (r * a.sin()));
            }
            sd.push_polyline(&pts, rgb, alpha);
        }
        return;
    }
    let bands: Vec<(f64, f64, f32)> = ring
        .bands
        .iter()
        .map(|b| (b.r0_km, b.r1_km, b.opacity))
        .collect();
    let segs = if r_out_px > 60.0 { 128 } else { 64 };
    sd.push_ring(
        center,
        ring.axis_a(),
        ring.axis_b(),
        &bands,
        au_per_km,
        rgb,
        segs,
    );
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
    build_scene_with(
        crate::quality::settings(),
        camera,
        scene,
        world,
        rect,
        pixels_per_point,
    )
}

/// 同上，但显式指定档位参数：无头测试可以并行比较不同档，不必切全局 `TIER`。
/// 画质档位只裁「每帧重新组装」的绘制量，`World` / `Catalog` 仍是完整目录；
/// High 档所有参数都等于改动前的取值，无头测试因此保持原行为。
pub fn build_scene_with(
    q: crate::quality::Params,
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
    // A1.2 纹理上限自适应：目标像素 = 逻辑 × dpr_eff × render_scale_eff，
    // 两次串联采样（dpr_eff 先于 render_scale_eff，地板 1/dpr_eff 依赖前者）。
    // dpr_cap 默认不设上限，只在撑不住 max_texture_dimension_2d 时收紧。
    let dpr_eff = ppp.min(crate::quality::dpr_cap(
        rect.width(),
        rect.height(),
        ppp,
        q.render_scale,
        crate::quality::max_texture_dim(),
    ));
    let rs_eff = crate::quality::render_scale_eff(q.render_scale, dpr_eff);
    let w_px = (rect.width() as f64 * f64::from(dpr_eff) * f64::from(rs_eff))
        .round()
        .max(1.0) as u32;
    let h_px = (rect.height() as f64 * f64::from(dpr_eff) * f64::from(rs_eff))
        .round()
        .max(1.0) as u32;
    let aspect = rect.width() as f64 / rect.height().max(1.0) as f64;
    let view_proj = camera.view_proj_local(aspect);
    let mut sd = SceneData::new(view_proj, camera.eye(), w_px, h_px);
    // 离屏 target 相对屏幕物理像素（逻辑 × ppp）的倍率
    sd.px_scale = dpr_eff * rs_eff / ppp;
    sd.ambient = 0.12;
    // 兜底方向；实际着色由 shader 按天体位置指向太阳计算
    sd.light_dir = Vec3::new(1.0, 0.0, 0.0);

    let height_pts = rect.height().max(1.0);

    // ---- 天球装饰星（亮度呼吸，位置固定在方向球上）----
    // 相机离开银河系盘面后，沿着假想「银河带」聚集的那部分装饰星同步变暗：
    // 真正的银河系这时已经显形为一张盘，再留一条方向对不上的星带就穿帮了。
    let leave_milky_way = if scene.show_sky {
        world.milky_way.exit_fade(camera.eye())
    } else {
        0.0
    };
    if scene.show_sky {
        let spread = crate::sky::sky_spread(equivalent_scale(camera, rect));
        let sky_dist = camera.dist * 1e5;
        for s in crate::sky::SKY.stars.iter().step_by(q.sky_stride) {
            let dir = Vec3::new(
                f64::from(s.dir[0]),
                f64::from(s.dir[1]),
                f64::from(s.dir[2]),
            );
            let rel = dir * sky_dist;
            // 角半径约 0.5~2.4 px，折算成世界半径
            let r_au = sky_dist * f64::from(s.r) * 0.0007;
            let alpha_boost = (f64::from(spread)).clamp(0.5, 1.5) as f32;
            let dim = 1.0 - 0.8 * leave_milky_way * s.band;
            let rgb_c = [
                (s.rgb[0] as f32 * dim).clamp(0.0, 255.0) as u8,
                (s.rgb[1] as f32 * dim).clamp(0.0, 255.0) as u8,
                (s.rgb[2] as f32 * alpha_boost * dim).clamp(0.0, 255.0) as u8,
            ];
            sd.push_sphere_rel(rel.to_f32(), r_au, rgb_c, 1.0);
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
        // 行星环：真实环带半径（环面由极轴定），观赏模式下随行星一起放大
        if let Some(ring) = &b.ring {
            push_planet_ring(&mut sd, camera, rect, pos, ring, r_vis / r_true, b.rgb);
        }
    }

    // ---- 小行星带（统计背景点）----
    //
    // 灶神星/智神星/健神星走上面的天体通道，有标签和读数；这里只是「主带确实有这么多石头」
    // 的观感底座：4 万粒按真实日距分布（含柯克伍德空隙），不参与命中与标签。
    {
        let au_px = camera.au_per_px(&rect).max(1e-30);
        // 主带中心 2.6 AU 在屏幕上的半径；太小连点都不值得画
        let belt_px = 2.6 / au_px;
        if belt_px >= 6.0 {
            // 远视角抽稀：四万个 1.8 px 的圆点会糊成一片白斑
            let step: usize = if belt_px < 25.0 {
                8
            } else if belt_px < 70.0 {
                3
            } else {
                1
            };
            for p in world
                .belt
                .iter()
                .step_by(step.saturating_mul(q.belt_stride))
            {
                // 太阳辐照 ∝ 1/a²，取平方根压平动态范围：外侧颗粒略暗
                let flux = (2.75 / p.a_au.max(0.1)).sqrt().clamp(0.75, 1.3);
                // 距离衰减：点画成固定像素大小，不衰减的话贴着行星看时四万个点会糊满天
                let d = (p.pos - camera.eye()).length().max(0.6);
                let atten = ((5.0 / d) * (5.0 / d)).clamp(0.15, 1.0);
                sd.push_belt_point(p.pos, p.brightness * flux * atten as f32);
            }
        }
    }

    // ---- 轨道线（唯一一层，由「轨道」开关控制）----
    //
    // 每颗天体都沿自己的开普勒椭圆走：行星、矮行星用日心要素，卫星用母心要素。
    // 用真实椭圆而不是平均日距正圆，星球才会正好压在自己的线上。
    // 行星/探测器轨道原本的上限是卫星/系外行星的 2 倍（720 vs 360），保持这个
    // 比例就能让四路采样统一吃档位参数，且 High 档仍等于改动前的取值。
    let major_max_segs = q.orbit_max_segs * 2;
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
            let pts =
                orbit_points_step(b, camera, rect, world.days, q.orbit_step_px, major_max_segs);
            sd.push_polyline(&pts, b.rgb, ORBIT_ALPHA);
        }
        // 绕日探测器（帕克）的椭圆轨道；星际飞离的探测器没有 elem，跳过。
        // 采样相位取 world.days（时间参数化后不再各帧读时钟）。
        let days = world.days;
        for pr in &world.probes {
            let Some(e) = pr.elem else {
                continue;
            };
            let r_px = orbit_px_radius(e.a, camera, rect);
            if !(ORBIT_DRAW_MIN_PX..=ORBIT_DRAW_MAX_PX).contains(&r_px) {
                continue;
            }
            let pts =
                probe_orbit_points_step(pr, camera, rect, days, q.orbit_step_px, major_max_segs);
            sd.push_polyline(&pts, pr.rgb, PROBE_ORBIT_ALPHA);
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
                    let pts = moon_orbit_points_step(
                        m.a,
                        m.elem,
                        parent.pos(),
                        camera,
                        rect,
                        world.days,
                        q.orbit_step_px,
                        q.orbit_max_segs,
                    );
                    sd.push_polyline(&pts, m.rgb, MOON_ORBIT_ALPHA);
                }
            }
        }
    }

    // ---- 系外行星（绕其他恒星；与卫星同一套画法，中心是母星）----
    if scene.show_exoplanets {
        for p in &world.exoplanets {
            if !scene.exo_visible(p) {
                continue;
            }
            let pos = p.pos();
            let dist_cam = pos.distance(camera.eye());
            let r_true = p.rkm / crate::world::AU_KM;
            let r_vis = if scene.true_size {
                r_true
            } else {
                r_true.max(min_visual_radius_au(dist_cam, height_pts, 1.8))
            };
            sd.push_sphere_styled(pos, r_vis, p.rgb, 0.0, moon_style(p.name));

            if scene.show_orbits {
                let r_px = orbit_px_radius(p.a, camera, rect);
                if (ORBIT_DRAW_MIN_PX..=ORBIT_DRAW_MAX_PX).contains(&r_px) {
                    let pts = moon_orbit_points_step(
                        p.a,
                        p.elem,
                        p.parent_pos,
                        camera,
                        rect,
                        world.days,
                        q.orbit_step_px,
                        q.orbit_max_segs,
                    );
                    sd.push_polyline(&pts, p.rgb, EXO_ORBIT_ALPHA);
                }
            }
        }
    }

    // ---- 探测器（小球，标记主要靠标签）----
    for pr in world.probes.iter().filter(|_| scene.show_probes) {
        let pos = pr.pos();
        let dist_cam = pos.distance(camera.eye());
        let r = min_visual_radius_au(dist_cam, height_pts, 1.2).max(1e-8);
        sd.push_sphere(pos, r, pr.rgb, 0.35);
    }

    // ---- 恒星（真实距离，自发光）----
    for s in &world.stars {
        if !scene.star_visible(s) {
            continue;
        }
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

    // ---- 星系盘 ----
    // 每个星系是一张躺在自己盘面里的贴片：旋臂、核球、尘带由 shader 按盘面坐标现算，
    // 所以近看有结构、远看是一团有核的光斑，倾角与视大小都来自真实数据。
    // 透明面之间没有深度可依，只能按「由远及近」排好序交给渲染器。
    let mut disks: Vec<(f64, render3d::GalaxyQuad)> = Vec::new();
    let eye = camera.eye();
    {
        let mut add_disk = |g: &Galaxy, alpha: f32| {
            let center = g.pos();
            let dist_cam = center.distance(eye);
            let r_px = galaxy_radius_px(g, dist_cam, height_pts);
            // 不到半个像素就不画贴片（叠加层的圆点负责报位置）
            if !r_px.is_finite() || r_px < 0.5 {
                return;
            }
            // 整个在视野外才剔除；相机贴得很近时中心可能出画，盘面却还在眼里
            let off_screen = dist_cam > g.radius_au() * 2.0
                && !camera
                    .project(center, &rect)
                    .is_some_and(|p| on_screen(p, rect, r_px as f32 + 40.0));
            if off_screen {
                return;
            }
            disks.push((
                dist_cam,
                render3d::GalaxyQuad {
                    center,
                    radius_au: g.radius_au(),
                    axis_a: g.axis_a,
                    axis_b: g.axis_b * g.axis_ratio,
                    rgb: g.rgb,
                    shape: g.shape.id(),
                    seed: g.seed,
                    bar: g.bar,
                    detail: galaxy_detail(r_px),
                    alpha,
                },
            ));
        };
        for (g, alpha) in visible_galaxies(world, eye) {
            add_disk(g, alpha);
        }
    }
    disks.sort_by(|a, b| b.0.total_cmp(&a.0));
    for (_, q) in &disks {
        sd.push_galaxy(q);
    }

    // ---- 黄道膜：几乎透明的黄道平面 ----
    // 近景（特写行星/卫星）不画：相机贴到黄道面几万公里以内时，这张 ±2400 AU 的
    // 巨幅薄纱会以近乎共面的角度糊满全屏，只剩一堆渐变条纹。
    if scene.show_membrane && camera.dist > MEMBRANE_MIN_DIST_AU {
        sd.push_membrane(MEMBRANE_HALF_AU);
    }

    // ---- 光速演示：黄道面扩散的金黄色半透明圆盘 ----
    // 与黄道膜分属两条管线：不受 show_membrane 开关与近景剔除影响，演示在任何视图下都能看到。
    // r_px 上限剔除保留：盘大到覆盖整屏时再画只是徒增一个巨型四边形。
    if scene.light_on {
        let r = scene.light_t * C_AU_PER_S;
        if r.is_finite() && r > 0.0 && orbit_px_radius(r, camera, rect) < 80_000.0 {
            sd.push_light_disk(r);
        }
    }

    sd
}

/// 轨道/圆环在屏幕上的近似半径（px），用于 LOD 剔除。
fn orbit_px_radius(r_au: f64, camera: &Camera, rect: Rect) -> f64 {
    r_au / camera.au_per_px(&rect)
}

/// 天体轨道折线（世界坐标，日心黄道系），可指定采样步长上限（px）与段数上限。
///
/// 关键点：用**天体自己的六根数**采样，而不是平均日距画正圆。
/// 正圆和真实位置最多差 `ecc·a`（火星 ≈0.14 AU、水星 ≈0.06 AU），
/// 屏幕上就是几十像素的空档——"轨道和星星连不上"就是它。
///
/// 悬停拾取也走这里并传更密的参数：巨圆的相邻采样点若隔着几百像素，
/// 夹住光标的那一段会落在视口外被丢掉，表现就是"画得出来、悬停不亮"。
fn orbit_points_step(
    b: &crate::world::Body,
    camera: &Camera,
    rect: Rect,
    days: f64,
    step_px: f64,
    max_segs: usize,
) -> Vec<Vec3> {
    let r_px = orbit_px_radius(b.dist, camera, rect);
    // 采样步长锁在 ~3px，兼顾大圆（弧长）和远景（压缩）
    let segs = ((TAU * r_px / step_px) as usize).clamp(128, max_segs.max(128));
    match b.elem {
        Some(e) => e.sample_orbit(segs, days),
        None => (0..=segs)
            .map(|i| {
                let a = i as f64 / segs as f64 * TAU;
                Vec3::new(b.dist * a.cos(), b.dist * a.sin(), 0.0)
            })
            .collect(),
    }
}

/// 绕日探测器轨道折线（世界坐标，日心黄道系）。
///
/// 与行星轨道同源：用探测器自己的六根数采样，探测器才会正好压在线上。
/// `days` 只决定采样的起始相位（第一段落在探测器当前位置），椭圆本身与时刻无关。
fn probe_orbit_points_step(
    pr: &crate::world::Probe,
    camera: &Camera,
    rect: Rect,
    days: f64,
    step_px: f64,
    max_segs: usize,
) -> Vec<Vec3> {
    let Some(e) = pr.elem else {
        return Vec::new();
    };
    let r_px = orbit_px_radius(e.a, camera, rect);
    let segs = ((TAU * r_px / step_px) as usize).clamp(128, max_segs.max(128));
    e.sample_orbit(segs, days)
}

/// 绕母心的轨道折线（卫星与系外行星共用）：母心要素采样后平移到母星当前位置。
/// `a` 为半长轴（AU），`elem` 为局部轨道要素。
#[allow(clippy::too_many_arguments)]
fn moon_orbit_points_step(
    a: f64,
    elem: Option<crate::world::Elements>,
    parent: Vec3,
    camera: &Camera,
    rect: Rect,
    days: f64,
    step_px: f64,
    max_segs: usize,
) -> Vec<Vec3> {
    let r_px = orbit_px_radius(a, camera, rect);
    let segs = ((TAU * r_px / step_px) as usize).clamp(64, max_segs.max(64));
    match elem {
        Some(e) => e
            .sample_orbit(segs, days)
            .into_iter()
            .map(|p| p + parent)
            .collect(),
        None => (0..=segs)
            .map(|i| {
                let t = i as f64 / segs as f64 * TAU;
                parent + Vec3::new(a * t.cos(), a * t.sin(), 0.0)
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

/// 悬停命中的轨道：名字、配色、世界坐标采样点（高亮时直接重画，不再算一遍）、
/// 以及「点它该跳到哪」——天体当前所在的世界坐标。
pub struct OrbitHit {
    pub name: String,
    pub rgb: [u8; 3],
    pub pts: Vec<Vec3>,
    /// 跳转落点：行星/矮行星取自身位置，卫星取母星 + 卫星位置
    pub focus: Vec3,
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
        // 与绘制端同一套 LOD（`draw.rs` 轨道线那段用的是同一个区间）：
        // 太小的圆不画；贴脸特写时半径十几万像素的巨圆同样不画——
        // 不画出来的线就不能被悬停、更不能被点中。
        if !(ORBIT_DRAW_MIN_PX..=ORBIT_DRAW_MAX_PX).contains(&r_px) {
            return false;
        }
        ring_may_be_visible(camera, rect, center, radius)
    };

    let mut consider = |name: &str, rgb_c: [u8; 3], focus: Vec3, pts: Vec<Vec3>| {
        let d = polyline_screen_distance(camera, rect, &pts, pos);
        if d <= tol_px && best.as_ref().is_none_or(|(bd, _)| d < *bd) {
            best = Some((
                d,
                OrbitHit {
                    name: name.to_string(),
                    rgb: rgb_c,
                    pts,
                    focus,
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
            b.pos(),
            orbit_points_step(
                b,
                camera,
                rect,
                world.days,
                ORBIT_PICK_STEP_PX,
                ORBIT_PICK_MAX_SEGS,
            ),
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
                m.pos(),
                moon_orbit_points_step(
                    m.a,
                    m.elem,
                    parent,
                    camera,
                    rect,
                    world.days,
                    ORBIT_PICK_STEP_PX,
                    ORBIT_PICK_MAX_SEGS,
                ),
            );
        }
    }
    if scene.show_exoplanets {
        for p in &world.exoplanets {
            if !scene.exo_visible(p) {
                continue;
            }
            let r_px = orbit_px_radius(p.a, camera, rect);
            let radius = p.elem.map_or(p.a * 1.2, |e| e.a * (1.0 + e.ecc));
            if !visible(p.parent_pos, radius, r_px) {
                continue;
            }
            consider(
                p.name,
                p.rgb,
                p.pos(),
                moon_orbit_points_step(
                    p.a,
                    p.elem,
                    p.parent_pos,
                    camera,
                    rect,
                    world.days,
                    ORBIT_PICK_STEP_PX,
                    ORBIT_PICK_MAX_SEGS,
                ),
            );
        }
    }
    for pr in &world.probes {
        let Some(e) = pr.elem else {
            continue;
        };
        let r_px = orbit_px_radius(e.a, camera, rect);
        let radius = e.a * (1.0 + e.ecc);
        if !visible(Vec3::ZERO, radius, r_px) {
            continue;
        }
        consider(
            pr.name,
            pr.rgb,
            pr.pos(),
            // 拾取不在乎起始相位（整条椭圆是同一个点集），直接用 world.days。
            probe_orbit_points_step(
                pr,
                camera,
                rect,
                world.days,
                ORBIT_PICK_STEP_PX,
                ORBIT_PICK_MAX_SEGS,
            ),
        );
    }
    best.map(|(_, h)| h)
}

/// 高亮被悬停的那条轨道（比 1px 底图更亮更粗，给出"我抓到了谁"的确认感）。
///
/// 投影与拾取同源（`project_raw`），画出来的就是能命中的那一段；屏幕外的端点
/// 用 [`clip_segment`] 收进裁剪框，免得几万像素的坐标原样丢给 tessellator。
fn highlight_orbit(painter: &Painter, camera: &Camera, rect: Rect, hit: &OrbitHit) {
    let stroke = Stroke::new(1.6, rgb(hit.rgb, 215));
    // 比画布大一圈即可：再远的点对裁剪没有信息量
    let clip = rect.expand2(vec2(rect.width(), rect.height()));
    let mut run: Vec<Pos2> = Vec::new();
    let flush = |run: &mut Vec<Pos2>| {
        if run.len() >= 2 {
            painter.add(Shape::line(core::mem::take(run), stroke));
        } else {
            run.clear();
        }
    };
    let mut prev: Option<Pos2> = None;
    for w in &hit.pts {
        let cur = camera.project_raw(*w, &rect);
        if let (Some(a), Some(b)) = (prev, cur) {
            match clip_segment(a, b, clip) {
                // 起点没被截断：接着上一段画
                Some((s, e)) if (s - a).length() <= 0.5 => {
                    if run.is_empty() {
                        run.push(s);
                    }
                    run.push(e);
                }
                // 起点被截掉：说明从框外绕回来了，断开重开
                Some((s, e)) => {
                    flush(&mut run);
                    run.push(s);
                    run.push(e);
                }
                // 整段在框外
                None => flush(&mut run),
            }
        }
        prev = cur;
    }
    flush(&mut run);
}

/// 线段 → 矩形裁剪（Liang–Barsky），保留框内那一段。
fn clip_segment(a: Pos2, b: Pos2, clip: Rect) -> Option<(Pos2, Pos2)> {
    let d = b - a;
    let (mut t0, mut t1) = (0.0_f32, 1.0_f32);
    for (p, q) in [
        (-d.x, a.x - clip.min.x),
        (d.x, clip.max.x - a.x),
        (-d.y, a.y - clip.min.y),
        (d.y, clip.max.y - a.y),
    ] {
        if p.abs() <= f32::EPSILON {
            if q < 0.0 {
                return None; // 平行且在框外
            }
            continue;
        }
        let r = q / p;
        if p < 0.0 {
            if r > t1 {
                return None;
            }
            t0 = t0.max(r);
        } else {
            if r < t0 {
                return None;
            }
            t1 = t1.min(r);
        }
    }
    if t0 > t1 {
        return None;
    }
    Some((a + d * t0, a + d * t1))
}

/// 悬停提示：光标旁的小牌子，写「火星轨道」+ 一截淡色的「点击跳转」。
fn orbit_tooltip(painter: &Painter, rect: Rect, pos: Pos2, name: &str, rgb_c: [u8; 3]) {
    let galley = painter.layout_no_wrap(
        format!("{name}轨道"),
        FontId::proportional(12.0),
        Color32::from_rgb(232, 237, 247),
    );
    let hint = painter.layout_no_wrap("点击跳转".to_owned(), FontId::proportional(10.0), SUB);
    let gap = 7.0;
    let size = vec2(
        galley.size().x + gap + hint.size().x,
        galley.size().y.max(hint.size().y),
    );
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
    painter.galley(
        pos2(bg.min.x + 16.0 + size.x - hint.size().x, origin.y + 2.0),
        hint,
        SUB,
    );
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

/* ============================ 太阳系方位牌 ============================ */

/// 方位牌的圆心离画布边缘的距离
const SUN_HINT_INSET: f32 = 40.0;
/// 方位牌（圆牌）半径
const SUN_HINT_RADIUS: f32 = 14.0;
/// 太阳的配色（与 `world.json` 里太阳的 `rgb` 一致）
const SUN: Color32 = Color32::from_rgb(255, 210, 122);

/// 「太阳系在那边」方位牌：太阳系不在画面里时贴着画布边缘出现。
#[derive(Clone, Copy, Debug)]
pub struct SunHint {
    /// 圆牌 + 文字的可点范围
    pub rect: Rect,
    /// 太阳系相对视线的屏幕方向（单位向量，y 向下）
    pub dir: Vec2,
}

/// 太阳系不在画面里时，画出方位牌；在画面里返回 `None`。
///
/// 位置：沿太阳系方向把圆牌贴到画布内圈上；那里被面板 / 坐标系（`obstacles`，上一帧的
/// 矩形）挡住时，沿内圈向两侧找最近的空位。箭头始终指向太阳系的真实方向，文字写明
/// 距离；太阳系在相机背后时标注「身后」——这时它不在任何一个屏幕方向上，
/// 朝箭头指的一侧转过去就能把它转进画面。
pub fn draw_sun_hint(
    painter: &Painter,
    camera: &Camera,
    rect: Rect,
    sun: Vec3,
    obstacles: &[Rect],
    hover: Option<Pos2>,
) -> Option<SunHint> {
    let (b, behind) = camera.bearing(sun)?;
    // 几乎正对或正背对视轴时方位向量退化，给个固定方向（放到底边），靠「身后」字样说明
    let dir = if b.length_sq() > 1e-6 {
        b.normalized()
    } else {
        Vec2::new(0.0, 1.0)
    };
    let alpha = match camera.project_raw(sun, &rect) {
        Some(p) => {
            let out = (rect.min.x - p.x)
                .max(p.x - rect.max.x)
                .max(rect.min.y - p.y)
                .max(p.y - rect.max.y);
            if out <= 0.0 {
                return None;
            }
            let t = (out / 40.0).clamp(0.0, 1.0);
            t * t * (3.0 - 2.0 * t)
        }
        None => 1.0,
    };

    let font = FontId::proportional(12.0);
    let dist_au = sun.distance(camera.eye());
    let name = painter.layout_no_wrap(
        if behind {
            "太阳系（身后）"
        } else {
            "太阳系"
        }
        .to_string(),
        font.clone(),
        faded(FG, alpha),
    );
    let dist = painter.layout_no_wrap(
        format!("· {}", crate::world::fmt_dist(dist_au)),
        font,
        faded(SUB, alpha),
    );
    let text_size = vec2(
        name.size().x + 6.0 + dist.size().x,
        name.size().y.max(dist.size().y),
    );

    let inset = SUN_HINT_INSET
        .min(rect.width() * 0.3)
        .min(rect.height() * 0.3);
    let inner = rect.shrink(inset);
    let center = inner.center();
    let half = vec2(inner.width() * 0.5, inner.height() * 0.5);
    // 把圆牌放到「从画布中心沿 d 走到内圈」的位置，文字摆在圆牌背离画布边缘的一侧
    let place = |d: Vec2| -> (Rect, Rect, Rect) {
        let k = (half.x / d.x.abs().max(1e-3)).min(half.y / d.y.abs().max(1e-3));
        let p = center + d * k;
        let badge = Rect::from_center_size(p, Vec2::splat(SUN_HINT_RADIUS * 2.0));
        let (tx0, ty0) = if d.y.abs() >= d.x.abs() {
            let top = if d.y < 0.0 {
                p.y + SUN_HINT_RADIUS + 4.0
            } else {
                p.y - SUN_HINT_RADIUS - 4.0 - text_size.y
            };
            (p.x - text_size.x * 0.5, top)
        } else {
            let left = if d.x < 0.0 {
                p.x + SUN_HINT_RADIUS + 4.0
            } else {
                p.x - SUN_HINT_RADIUS - 4.0 - text_size.x
            };
            (left, p.y - text_size.y * 0.5)
        };
        // 落在四角时文字会伸出画布，夹回来
        let left = tx0.clamp(
            rect.min.x + 4.0,
            (rect.max.x - 4.0 - text_size.x).max(rect.min.x + 4.0),
        );
        let top = ty0.clamp(
            rect.min.y + 4.0,
            (rect.max.y - 4.0 - text_size.y).max(rect.min.y + 4.0),
        );
        let text = Rect::from_min_size(pos2(left, top), text_size);
        (badge.union(text), badge, text)
    };
    let free = |r: Rect| obstacles.iter().all(|o| !r.intersects(o.expand(4.0)));
    let rotate =
        |d: Vec2, a: f32| Vec2::new(d.x * a.cos() - d.y * a.sin(), d.x * a.sin() + d.y * a.cos());
    // 先试正对太阳系的位置，再以 6° 为步长向两侧找空位（最多各转 180°）
    let step = 6.0_f32.to_radians();
    let (hit, badge, text) = (0..=30)
        .flat_map(|k| [1.0, -1.0].map(|s| rotate(dir, step * k as f32 * s)))
        .map(place)
        .find(|(hit, _, _)| free(*hit))
        .unwrap_or_else(|| place(dir));

    let c = badge.center();
    painter.circle_filled(
        c,
        SUN_HINT_RADIUS,
        faded(Color32::from_rgba_unmultiplied(14, 18, 28, 225), alpha),
    );
    painter.circle_stroke(c, SUN_HINT_RADIUS, Stroke::new(1.2, faded(SUN, alpha)));
    let side = Vec2::new(-dir.y, dir.x);
    painter.add(eframe::egui::Shape::convex_polygon(
        vec![
            c + dir * 8.0,
            c - dir * 4.5 + side * 5.0,
            c - dir * 4.5 - side * 5.0,
        ],
        faded(SUN, alpha),
        Stroke::NONE,
    ));
    painter.galley(text.min, name, faded(FG, alpha));
    painter.galley(
        pos2(text.min.x + text_size.x - dist.size().x, text.min.y),
        dist,
        faded(SUB, alpha),
    );
    if hover.is_some_and(|p| hit.expand(4.0).contains(p)) {
        hint_pill(painter, rect, c, "点击转向太阳系（保持当前距离）");
    }
    Some(SunHint {
        rect: hit.expand(4.0),
        dir,
    })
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
    orbit: Option<&OrbitHit>,
) -> Vec<HitTarget> {
    let ppp = painter.ctx().pixels_per_point();
    let sd = build_scene(camera, scene, world, rect, ppp);
    render3d::paint_scene(painter, rect, sd);
    draw_overlays(painter, camera, scene, world, rect, hover, orbit)
}

/// 叠加层；返回值是本帧所有可点目标（应用层存一帧，供右键跳转命中）。
fn draw_overlays(
    painter: &Painter,
    camera: &Camera,
    scene: &Scene,
    world: &World,
    rect: Rect,
    hover: Option<Pos2>,
    orbit: Option<&OrbitHit>,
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
        let jump = Jump::Body { pos, r_au: r_true };
        hits.push(HitTarget::at(
            p,
            r_px.max(6.0) as f32,
            jump,
            b.name,
            b.rgb,
            b.pri,
        ));

        if !scene.label_ok(b.pri) {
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
                " · Ø {} km",
                crate::world::group_thousands((b.rkm * 2.0).round() as u64)
            ));
        }
        let sub2: &str = &sub;
        let fade = label_fade(camera, pos);
        if let Some(lr) = placer.place(
            painter,
            p,
            &[
                (b.name, 12.0, faded(FG, fade)),
                (sub2, 11.0, faded(SUB, fade)),
            ],
            r_px.max(6.0) as f32 + 7.0,
            b.pri,
            rect,
        ) {
            hits.push(HitTarget::label(
                lr,
                p,
                Jump::Body { pos, r_au: r_true },
                b.name,
                b.rgb,
                b.pri,
            ));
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
                Jump::Body { pos, r_au: r_true },
                m.name,
                m.rgb,
                30,
            ));

            if !scene.label_ok(30) {
                continue;
            }
            let sub = format!(
                "Ø {} km",
                crate::world::group_thousands((m.rkm * 2.0).round() as u64)
            );
            let sub2: &str = &sub;
            let fade = label_fade(camera, pos);
            if let Some(lr) = placer.place(
                painter,
                p,
                &[
                    (m.name, 12.0, faded(FG, fade)),
                    (sub2, 11.0, faded(SUB, fade)),
                ],
                r_px.max(4.0) as f32 + 6.0,
                30,
                rect,
            ) {
                hits.push(HitTarget::label(
                    lr,
                    p,
                    Jump::Body { pos, r_au: r_true },
                    m.name,
                    m.rgb,
                    30,
                ));
            }
        }
    }

    // ---- 系外行星（标签/命中）----
    if scene.show_exoplanets {
        for ep in &world.exoplanets {
            if !scene.exo_visible(ep) {
                continue;
            }
            let pos = ep.pos();
            let Some(p) = camera.project(pos, &rect) else {
                continue;
            };
            if !on_screen(p, rect, 40.0) {
                continue;
            }
            // 与母星屏幕重合（远视角下整颗行星系缩成一个点，标签归恒星）
            if let Some(pp) = camera.project(ep.parent_pos, &rect)
                && p.distance(pp) < MERGE_PX
            {
                continue;
            }

            let dist_cam = pos.distance(camera.eye());
            let r_true = ep.rkm / crate::world::AU_KM;
            let r_vis = if scene.true_size {
                r_true
            } else {
                r_true.max(min_visual_radius_au(dist_cam, height_pts, 1.8))
            };
            let r_px = render3d::unit_sphere_radius_px(r_vis, dist_cam, f64::from(height_pts));
            if r_px < 1.0 {
                if scene.true_size {
                    let mark = true_mark_px(r_true);
                    painter.circle_filled(p, mark, rgb(ep.rgb, 255));
                } else {
                    painter.circle_filled(p, 1.8, rgb(ep.rgb, 255));
                    painter.circle_stroke(p, 4.0, Stroke::new(1.0, rgb(ep.rgb, 70)));
                }
            }

            let jump = Jump::Body { pos, r_au: r_true };
            hits.push(HitTarget::at(
                p,
                r_px.max(4.0) as f32,
                jump,
                ep.name,
                ep.rgb,
                ep.pri,
            ));

            if !scene.label_ok(ep.pri) {
                continue;
            }
            let mut sub = format!(
                "Ø {} km",
                crate::world::group_thousands((ep.rkm * 2.0).round() as u64)
            );
            if ep.hz {
                sub.insert_str(0, "宜居带 · ");
            }
            if !ep.note.is_empty() {
                sub.push_str(" · ");
                sub.push_str(ep.note);
            }
            let sub2: &str = &sub;
            let fade = label_fade(camera, pos);
            if let Some(lr) = placer.place(
                painter,
                p,
                &[
                    (ep.name, 12.0, faded(FG, fade)),
                    (sub2, 11.0, faded(SUB, fade)),
                ],
                r_px.max(4.0) as f32 + 6.0,
                ep.pri,
                rect,
            ) {
                hits.push(HitTarget::label(lr, p, jump, ep.name, ep.rgb, ep.pri));
            }
        }
    }

    // ---- 探测器 ----
    for pr in world.probes.iter().filter(|_| scene.show_probes) {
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
        // 贴脸时画机型草图，远看仍是一个三角标记
        let sketch = probe_sketch_px(pos.distance(camera.eye()));
        let marker_r = if sketch >= SKETCH_MIN_PX {
            draw_probe_sketch(painter, p, sketch, pr.name, pr.rgb);
            sketch * 0.55
        } else {
            let tri = vec![
                pos2(p.x, p.y - 5.0),
                pos2(p.x + 4.5, p.y + 4.0),
                pos2(p.x - 4.5, p.y + 4.0),
            ];
            painter.add(Shape::convex_polygon(tri, rgb(pr.rgb, 255), Stroke::NONE));
            5.0
        };
        hits.push(HitTarget::at(
            p,
            marker_r.max(6.0),
            // 探测器是点目标：跳过去停在固定距离
            Jump::Body { pos, r_au: 0.0 },
            pr.name,
            pr.rgb,
            pr.pri,
        ));
        if !scene.label_ok(pr.pri) {
            continue;
        }
        let mut sub = fmt_dist(pr.dist);
        if !pr.note.is_empty() {
            sub.push_str(" · ");
            sub.push_str(pr.note);
        }
        let sub2: &str = &sub;
        let fade = label_fade(camera, pos);
        if let Some(lr) = placer.place(
            painter,
            p,
            &[
                (pr.name, 12.0, faded(FG, fade)),
                (sub2, 11.0, faded(SUB, fade)),
            ],
            marker_r + 6.0,
            pr.pri,
            rect,
        ) {
            hits.push(HitTarget::label(
                lr,
                p,
                Jump::Body { pos, r_au: 0.0 },
                pr.name,
                pr.rgb,
                pr.pri,
            ));
        }
    }

    // ---- 恒星 ----
    for s in &world.stars {
        if !scene.star_visible(s) {
            continue;
        }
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
        // 有行星的恒星按整个行星系取景，无行星的按 1 R☉ 贴脸
        let star_jump = Jump::Body {
            pos,
            r_au: world.system_radius_au(s.name),
        };
        hits.push(HitTarget::at(p, sz + 4.0, star_jump, s.name, s.rgb, s.pri));
        if !scene.label_ok(s.pri) {
            continue;
        }
        let mut sub = format!("{} 光年（黄纬 {:+.0}°）", s.d_ly, s.lat_deg);
        if !s.note.is_empty() {
            sub.push_str(" · ");
            sub.push_str(s.note);
        }
        let sub2: &str = &sub;
        let fade = label_fade(camera, pos);
        if let Some(lr) = placer.place(
            painter,
            p,
            &[
                (s.name, 12.0, faded(FG, fade)),
                (sub2, 11.0, faded(SUB, fade)),
            ],
            sz + 8.0,
            s.pri,
            rect,
        ) {
            hits.push(HitTarget::label(lr, p, star_jump, s.name, s.rgb, s.pri));
        }
    }

    // ---- 星系（含银河系：相机离开盘面后才出现）----
    // 盘面本身画出来之后就不再叠固定大小的圆点/圆环，只在缩成一两个像素时用圆点报位置。
    for (g, alpha) in visible_galaxies(world, camera.eye()) {
        let pos = g.pos();
        let Some(p) = camera.project(pos, &rect) else {
            continue;
        };
        let dist_cam = pos.distance(camera.eye());
        let r_px = galaxy_radius_px(g, dist_cam, height_pts) as f32;
        if !on_screen(p, rect, r_px + 40.0) {
            continue;
        }
        let a8 = |v: f32| (v * alpha).clamp(0.0, 255.0) as u8;
        let mut sub = format!("{} · {}", fmt_dist(g.dist_au()), g.kind);
        if g.kind.is_empty() {
            sub = fmt_dist(g.dist_au());
        }
        if r_px < 2.5 {
            // 缩成一个点：实心点 + 一圈弱环，比恒星点大一档
            painter.circle_filled(p, 1.8, rgb(g.rgb, a8(235.0)));
            painter.circle_stroke(p, 4.5, Stroke::new(1.0, rgb(g.rgb, a8(70.0))));
        }
        // 命中区：小点按最小可点尺寸，大盘覆盖盘面的大部分
        let hit_r = if r_px < 2.5 {
            7.0
        } else {
            (r_px * 0.8).clamp(7.0, 420.0)
        };
        let galaxy_jump = Jump::Galaxy {
            pos,
            r_au: g.radius_au(),
        };
        hits.push(HitTarget::at(p, hit_r, galaxy_jump, g.name, g.rgb, g.pri));
        if !scene.label_ok(g.pri) {
            continue;
        }
        let sub2: &str = &sub;
        let note: &str = g.note;
        let with_note = r_px >= 40.0 && !note.is_empty();
        // 大盘的标签落在盘缘内侧，别被甩出画面
        let fade = label_fade(camera, pos) * alpha;
        let placed = if with_note {
            placer.place(
                painter,
                p,
                &[
                    (g.name, 12.0, faded(FG, fade)),
                    (sub2, 11.0, faded(SUB, fade)),
                    (note, 10.5, faded(SUB, fade * 0.85)),
                ],
                r_px.min(60.0) + 8.0,
                g.pri,
                rect,
            )
        } else {
            placer.place(
                painter,
                p,
                &[
                    (g.name, 12.0, faded(FG, fade)),
                    (sub2, 11.0, faded(SUB, fade)),
                ],
                r_px.min(60.0) + 8.0,
                g.pri,
                rect,
            )
        };
        if let Some(lr) = placed {
            hits.push(HitTarget::label(lr, p, galaxy_jump, g.name, g.rgb, g.pri));
        }
    }

    // ---- 区域带 / 壳层标签（圈线已由黄道膜取代，只留文字锚点）----
    // 这些是地图内容标注，纯净模式照常显示。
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
    // 纯净模式：不画坐标系、不画任何悬停提示；交互命中也在应用层跳过。
    if scene.clean_map {
        return hits;
    }
    let giz = gizmo(camera, rect);
    let canvas_hover = hover.filter(|p| !giz.rect.contains(*p));

    if let Some(p) = canvas_hover {
        if let Some(h) = hit_at(&hits, p) {
            // 悬停星体：描一圈 + 提示右键跳转（比轨道线更具体，优先）
            painter.circle_stroke(h.marker, 7.5, Stroke::new(1.3, rgb(h.rgb, 225)));
            hint_pill(painter, rect, p, &format!("右键跳转 · {}", h.name));
        } else if let Some(orb) = orbit {
            // 悬停轨道线：高亮这条线 + 报出名字（行星、矮行星、卫星同一套）
            highlight_orbit(painter, camera, rect, orb);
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
    for g in &world.galaxies {
        if g.dist_au() <= r {
            hits.push((g.dist_au(), g.name));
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

/* ============================ 悬停卡片 ============================ */

/// 卡片内容宽度（px）。正文按它换行，长条目不会把卡片撑出屏幕。
pub const CARD_W: f32 = 322.0;

/// 悬停天体时贴在其标记旁的信息卡。
///
/// 位置规则：标签在右就把卡片放左边，反过来也一样——避免卡片压住
/// 天体名；两边都放得下时优先选不压 `avoid` 里浮动面板的那侧；
/// 再按估算尺寸夹进画布，最后交给 egui 的 `constrain_to` 兜底。
/// 卡片本身 `interactable(false)`：鼠标能"穿"过去，不会因为卡片出现
/// 反而挡住下层的悬停命中（否则会自己把自己闪掉）。
///
/// 返回卡片实际占用的屏幕矩形（测试断言与后续避让用）。
pub fn hover_card(
    ctx: &eframe::egui::Context,
    rect: Rect,
    marker: Pos2,
    label: Rect,
    avoid: &[Rect],
    body_rgb: [u8; 3],
    card: &crate::world::CardView,
) -> Rect {
    use eframe::egui::{self, RichText};

    let accent = rgb(body_rgb, 255);
    // 估算高度：标题 + 每条参数 +（有说明时）说明段。宁可估高一点：
    // Area 的 constrain_to 要到下一帧才按真实尺寸生效，首帧只能靠这个估值。
    let est_h =
        78.0 + card.facts.len() as f32 * 27.0 + if card.summary.is_empty() { 0.0 } else { 76.0 };
    let gap = 20.0;
    let to_right = label.center().x <= marker.x;
    let pad = 12.0;
    // 贴在 label（标记 + 名牌的并集框）外侧，而不是标记旁 gap 处：
    // 名牌比标记宽得多，从标记算起会把「火星 1.52 AU」这类名牌压掉半截。
    let right_x = (label.max.x + gap).clamp(
        rect.min.x + pad,
        (rect.max.x - CARD_W - pad).max(rect.min.x + pad),
    );
    let left_x = (label.min.x - gap - CARD_W).clamp(
        rect.min.x + pad,
        (rect.max.x - CARD_W - pad).max(rect.min.x + pad),
    );
    let y = (marker.y - 30.0).clamp(
        rect.min.y + pad,
        (rect.max.y - est_h - pad).max(rect.min.y + pad),
    );
    // 两侧里优先挑不压浮动面板的那边；两边都压时取遮挡面积小的。
    let cand = |x: f32| Rect::from_min_size(pos2(x, y), vec2(CARD_W, est_h));
    let overlap = |r: Rect| {
        avoid
            .iter()
            .map(|p| {
                let i = r.intersect(*p);
                if i.width() > 0.0 && i.height() > 0.0 {
                    i.area()
                } else {
                    0.0
                }
            })
            .sum::<f32>()
    };
    let (pref, alt) = if to_right {
        (right_x, left_x)
    } else {
        (left_x, right_x)
    };
    let x = if overlap(cand(pref)) <= overlap(cand(alt)) {
        pref
    } else {
        alt
    };

    let mut frame = egui::Frame::popup(ctx.style_of(egui::Theme::Dark).as_ref());
    frame.fill = Color32::from_rgba_unmultiplied(11, 15, 25, 244);
    frame.stroke = Stroke::new(1.0, rgb(body_rgb, 110));
    frame.corner_radius = egui::CornerRadius::same(10);
    frame.inner_margin = egui::Margin::symmetric(14, 12);

    egui::Area::new(egui::Id::unique("hover_card"))
        .order(egui::Order::Tooltip)
        .interactable(false)
        .movable(false)
        .fixed_pos(pos2(x, y))
        .constrain_to(rect.shrink(6.0))
        .show(ctx, |ui| {
            frame.show(ui, |ui| {
                ui.set_min_width(CARD_W - 28.0);
                ui.set_max_width(CARD_W - 28.0);
                // 标题行：色点 + 名字 + 右侧类型
                ui.horizontal(|ui| {
                    let (dot, _) = ui.allocate_exact_size(vec2(9.0, 9.0), egui::Sense::hover());
                    ui.painter().circle_filled(dot.center(), 4.5, accent);
                    ui.label(RichText::new(&card.name).size(15.0).strong().color(FG));
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        ui.label(RichText::new(&card.kind).size(10.5).color(SUB));
                    });
                });
                ui.add_space(4.0);
                ui.separator();
                ui.add_space(2.0);

                // 参数两列：左列定宽（名），右列定宽换行（值）。
                // 不用 egui::Grid——它的列宽按内容测量，长值不会在卡片宽度内换行，
                // 会把一张卡片撑成一条竖线（实测高度能从 340 px 涨到 780 px）。
                let content_w = CARD_W - 28.0;
                for (k, v) in &card.facts {
                    ui.horizontal_top(|ui| {
                        ui.allocate_ui_with_layout(
                            vec2(62.0, 0.0),
                            egui::Layout::top_down(egui::Align::Min),
                            |ui| {
                                ui.label(RichText::new(k).size(11.0).color(SUB));
                            },
                        );
                        let rest = (content_w - 62.0 - ui.spacing().item_spacing.x).max(80.0);
                        ui.allocate_ui_with_layout(
                            vec2(rest, 0.0),
                            egui::Layout::top_down(egui::Align::Min),
                            |ui| {
                                ui.add(
                                    egui::Label::new(RichText::new(v).size(12.0).color(FG)).wrap(),
                                );
                            },
                        );
                    });
                    ui.add_space(2.0);
                }

                if !card.summary.is_empty() {
                    ui.add_space(6.0);
                    ui.separator();
                    ui.add_space(2.0);
                    ui.add(
                        egui::Label::new(RichText::new(&card.summary).size(11.0).color(SUB)).wrap(),
                    );
                }
                ui.add_space(6.0);
                ui.label(
                    RichText::new("右键 · 飞到跟前")
                        .size(10.0)
                        .color(Color32::from_rgb(108, 119, 140)),
                );
            });
        })
        .response
        .rect
}
