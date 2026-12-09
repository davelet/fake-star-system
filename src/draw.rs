//! 画布渲染：网格、区域带、轨道、天体、标签避让、比例尺。
//!
//! 大圆用自适应折线绘制（egui 内置圆在超大半径下会退化成多边形）。

use std::f64::consts::TAU;

use eframe::egui::{Align2, Color32, FontId, Painter, Pos2, Rect, Shape, Stroke, pos2, vec2};

use crate::world::{C_AU_PER_S, LY_AU, World, fmt_dist, fmt_light, nice_step};

const BG: Color32 = Color32::from_rgb(5, 7, 13);
const FG: Color32 = Color32::from_rgb(232, 237, 247);
const SUB: Color32 = Color32::from_rgb(147, 160, 184);
const GRID: Color32 = Color32::from_rgba_unmultiplied_const(255, 255, 255, 18);

pub const S_MIN: f64 = 1e-7;
pub const S_MAX: f64 = 3e6;

/* ============================ 视图变换 ============================ */

#[derive(Clone, Copy)]
pub struct View {
    /// 世界坐标中心（AU）
    pub cx: f64,
    pub cy: f64,
    /// 像素 / AU
    pub scale: f64,
    pub target_scale: f64,
    pub target_cx: f64,
    pub target_cy: f64,
    /// 缩放锚点：世界坐标 + 屏幕坐标
    anchor: Option<(f64, f64, f32, f32)>,
    /// 上一帧的画布矩形，供锚点缩放换算
    last_rect: Option<Rect>,
}

impl Default for View {
    fn default() -> Self {
        Self {
            cx: 0.0,
            cy: 0.0,
            scale: 1e-3,
            target_scale: 1e-3,
            target_cx: 0.0,
            target_cy: 0.0,
            anchor: None,
            last_rect: None,
        }
    }
}

impl View {
    pub fn screen_of(&self, wx: f64, wy: f64, rect: Rect) -> Pos2 {
        let c = rect.center();
        pos2(
            (c.x as f64 + (wx - self.cx) * self.scale) as f32,
            (c.y as f64 + (wy - self.cy) * self.scale) as f32,
        )
    }

    pub fn zoom_at(&mut self, factor: f64, screen: Pos2, rect: Rect) {
        let new_scale = (self.target_scale * factor).clamp(S_MIN, S_MAX);
        let (wx, wy) = {
            let c = rect.center();
            (
                self.cx + (screen.x as f64 - c.x as f64) / self.scale,
                self.cy + (screen.y as f64 - c.y as f64) / self.scale,
            )
        };
        self.target_scale = new_scale;
        self.anchor = Some((wx, wy, screen.x, screen.y));
    }

    pub fn pan_by(&mut self, dx: f64, dy: f64) {
        self.cx += dx;
        self.cy += dy;
        self.target_cx = self.cx;
        self.target_cy = self.cy;
        // 平移会把光标下的世界点一起带走，锚点跟着走；
        // 直接清掉 anchor 会让「缩放 + 拖拽」同帧发生时画面跳一下。
        if let Some((wx, wy, ax, ay)) = self.anchor {
            self.anchor = Some((wx + dx, wy + dy, ax, ay));
        }
    }

    pub fn fly_to(&mut self, cx: f64, cy: f64, scale: f64) {
        self.target_cx = cx;
        self.target_cy = cy;
        self.target_scale = scale.clamp(S_MIN, S_MAX);
        self.anchor = None;
    }

    /// 让 target 与太阳同框，并摆到「扣除右侧面板后的可视区」中心。
    ///
    /// `right_inset` 是被右侧面板吃掉的像素宽度（无面板传 0）；否则点列表里的
    /// 天体时，目标正好落在列表面板底下。
    pub fn focus_body(&mut self, wx: f64, wy: f64, rect: Rect, right_inset: f32) {
        let d = (wx * wx + wy * wy).sqrt();
        if d == 0.0 {
            self.fly_to(0.0, 0.0, fit_radius(1.6, rect));
            return;
        }
        let usable_w = (rect.width() - right_inset).max(rect.width() * 0.4);
        let scale =
            ((usable_w.min(rect.height()) as f64) / 2.0 * 0.8 / (d * 0.5)).clamp(S_MIN, S_MAX);
        // 希望目标与太阳的中点出现在 safe_x 上；世界中心按这个反推，
        // 右侧有面板时中心右移，内容整体左移让出位置。
        let safe_x = rect.min.x + usable_w * 0.5;
        let shift = (rect.center().x - safe_x) as f64 / scale;
        self.target_cx = wx * 0.5 + shift;
        self.target_cy = wy * 0.5;
        self.target_scale = scale;
        self.anchor = None;
    }

    pub fn smooth(&mut self, dt: f32) {
        let k = 1.0 - (0.001f64).powf(dt.max(1e-4) as f64);
        let ls = self.scale.ln();
        let lt = self.target_scale.ln();
        if (lt - ls).abs() > 1e-4 {
            self.scale = (ls + (lt - ls) * k).exp();
        } else {
            self.scale = self.target_scale;
        }
        if let Some((wx, wy, ax, ay)) = self.anchor
            && let Some(rect) = self.last_rect
        {
            let c = rect.center();
            self.cx = wx - (ax as f64 - c.x as f64) / self.scale;
            self.cy = wy - (ay as f64 - c.y as f64) / self.scale;
            self.target_cx = self.cx;
            self.target_cy = self.cy;
            return;
        }
        self.cx += (self.target_cx - self.cx) * k;
        self.cy += (self.target_cy - self.cy) * k;
    }

    /// 每帧记录画布矩形，供锚点缩放使用
    pub fn note_rect(&mut self, rect: Rect) {
        self.last_rect = Some(rect);
    }

    pub fn fit_radius(radius: f64, rect: Rect) -> f64 {
        fit_radius(radius, rect)
    }
}

fn fit_radius(radius: f64, rect: Rect) -> f64 {
    ((rect.height().min(rect.width()) as f64) / 2.0 * 0.85 / radius.max(1e-12)).clamp(S_MIN, S_MAX)
}

/* ============================ 基础图元 ============================ */

fn rgb(c: [u8; 3], a: u8) -> Color32 {
    Color32::from_rgba_unmultiplied(c[0], c[1], c[2], a)
}

/// 点是否可能落在画布内（`margin` 为容差，允许画在边界外一点）。
///
/// 用 `rect.min/max` 而不是 `rect.width()/height()`：画布矩形不一定从 (0,0) 开始，
/// 之前那版把坐标和宽高混着比，矩形一旦有偏移剔除就失准。
fn on_screen(p: Pos2, rect: Rect, margin: f32) -> bool {
    p.x >= rect.min.x - margin
        && p.x <= rect.max.x + margin
        && p.y >= rect.min.y - margin
        && p.y <= rect.max.y + margin
}

/// 与母体的屏幕分离小于该像素数时视为重合，标记与标签都不画。
/// 与 `draw_orbits` 的轨道环剔除阈值一致：轨道缩成一点时，
/// 天体再画就只剩堆在太阳上的一坨标签（远尺度下内行星尤其明显）。
pub(crate) const MERGE_PX: f64 = 2.0;

/// `dist_au` 为到母体（太阳或行星）的距离（AU）。太阳本身（0）永不剔除。
pub(crate) fn merged_with_parent(dist_au: f64, scale: f64) -> bool {
    dist_au > 0.0 && dist_au * scale < MERGE_PX
}

/// 自适应折线画圆（只画落在 clip 内的弧段）
pub fn draw_ring(painter: &Painter, center: Pos2, r: f64, clip: Rect, stroke: Stroke) {
    if !r.is_finite() || r < 0.5 {
        return;
    }
    let r32 = r as f32;
    let bbox = Rect::from_min_max(
        pos2(center.x - r32, center.y - r32),
        pos2(center.x + r32, center.y + r32),
    );
    if !clip.intersects(bbox) {
        return;
    }

    // 粗扫 720 个角度找可见段，再在每段内按误差 0.5px 细分
    let expand = clip.expand(3.0);
    const COARSE: usize = 720;
    let mut run: Vec<Pos2> = Vec::new();
    let coarse_pts: Vec<Pos2> = (0..=COARSE)
        .map(|i| {
            let a = i as f64 / COARSE as f64 * TAU;
            pos2(
                (center.x as f64 + r * a.cos()) as f32,
                (center.y as f64 + r * a.sin()) as f32,
            )
        })
        .collect();

    let dtheta = (8.0 * 0.5 / r).sqrt().min(TAU / 48.0);
    for i in 0..COARSE {
        let p0 = coarse_pts[i];
        let p1 = coarse_pts[i + 1];
        let visible = expand.contains(p0) || expand.contains(p1);
        if !visible {
            if run.len() >= 2 {
                painter.add(Shape::line(std::mem::take(&mut run), stroke));
            } else {
                run.clear();
            }
            continue;
        }
        // 细分这一段
        let a0 = i as f64 / COARSE as f64 * TAU;
        let steps = ((TAU / COARSE as f64) / dtheta).ceil().max(1.0) as usize;
        for s in 0..=steps {
            let a = a0 + s as f64 / steps as f64 * (TAU / COARSE as f64);
            let p = pos2(
                (center.x as f64 + r * a.cos()) as f32,
                (center.y as f64 + r * a.sin()) as f32,
            );
            if run.last().is_none_or(|last| *last != p) {
                run.push(p);
            }
        }
    }
    if run.len() >= 2 {
        painter.add(Shape::line(run, stroke));
    }
}

/// 环带填充：用若干四边形拼出
fn fill_annulus(painter: &Painter, center: Pos2, r0: f64, r1: f64, color: Color32, clip: Rect) {
    if !r1.is_finite() || r1 <= r0 || r1 < 1.0 {
        return;
    }
    let r1_32 = r1 as f32;
    let bbox = Rect::from_min_max(
        pos2(center.x - r1_32, center.y - r1_32),
        pos2(center.x + r1_32, center.y + r1_32),
    );
    if !clip.intersects(bbox) {
        return;
    }
    let n = 180usize;
    for i in 0..n {
        let a0 = i as f64 / n as f64 * TAU;
        let a1 = (i + 1) as f64 / n as f64 * TAU;
        let p = |r: f64, a: f64| {
            pos2(
                (center.x as f64 + r * a.cos()) as f32,
                (center.y as f64 + r * a.sin()) as f32,
            )
        };
        let pts = vec![p(r0, a0), p(r1, a0), p(r1, a1), p(r0, a1)];
        let quad = Rect::from_points(&pts);
        if !clip.intersects(quad) {
            continue;
        }
        painter.add(Shape::convex_polygon(pts, color, Stroke::NONE));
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

    /// lines: (文字, 字号, 颜色)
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

/* ============================ 主绘制 ============================ */

pub struct Scene {
    pub show_sky: bool,
    pub show_orbits: bool,
    pub show_labels: bool,
    pub show_moons: bool,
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
            true_size: true,
            light_on: false,
            light_t: 0.0,
        }
    }
}

pub fn draw_scene(painter: &Painter, view: &View, scene: &Scene, world: &World, rect: Rect) {
    painter.rect_filled(rect, 0u8, BG);
    if scene.show_sky {
        crate::sky::SKY.draw(painter, rect, crate::sky::sky_spread(view.scale));
    }

    draw_grid(painter, view, rect);
    draw_zones(painter, view, rect);
    if scene.show_orbits {
        draw_orbits(painter, view, world, scene, rect);
    }

    let mut placer = LabelPlacer::new();

    // 天体
    for b in &world.bodies {
        let p = view.screen_of(b.x, b.y, rect);
        if !on_screen(p, rect, 60.0) || merged_with_parent(b.dist, view.scale) {
            continue;
        }
        let r_true = b.rkm / crate::world::AU_KM * view.scale;
        let color = rgb(b.rgb, 255);
        let drawn_r = if scene.true_size && r_true >= 0.9 {
            painter.circle_filled(p, r_true as f32, color);
            if b.id == "saturn" {
                let rr = r_true as f32 * 2.25;
                painter.add(Shape::closed_line(
                    ellipse_points(p, rr, rr * 0.42, 96),
                    Stroke::new((r_true as f32 * 0.22).max(1.0), rgb(b.rgb, 140)),
                ));
            }
            r_true as f32
        } else {
            painter.circle_filled(p, 3.0, color);
            painter.circle_stroke(p, 6.0, Stroke::new(1.0, rgb(b.rgb, 90)));
            6.0
        };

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
        if b.rkm / crate::world::AU_KM * view.scale >= 1.2 {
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
            drawn_r.max(6.0) + 7.0,
            b.pri,
            rect,
        );
    }

    // 卫星
    if scene.show_moons {
        for m in &world.moons {
            let p = view.screen_of(m.x, m.y, rect);
            if !on_screen(p, rect, 40.0) || merged_with_parent(m.a, view.scale) {
                continue;
            }
            let r_true = m.rkm / crate::world::AU_KM * view.scale;
            let color = rgb(m.rgb, 255);
            let drawn_r = if scene.true_size && r_true >= 0.9 {
                painter.circle_filled(p, r_true as f32, color);
                r_true as f32
            } else {
                painter.circle_filled(p, 2.0, color);
                painter.circle_stroke(p, 4.0, Stroke::new(1.0, rgb(m.rgb, 80)));
                4.0
            };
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
                drawn_r.max(4.0) + 6.0,
                30,
                rect,
            );
        }
    }

    // 探测器
    for pr in &world.probes {
        let p = view.screen_of(pr.x, pr.y, rect);
        if !on_screen(p, rect, 30.0) || merged_with_parent(pr.dist, view.scale) {
            continue;
        }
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

    // 恒星
    for s in &world.stars {
        let p = view.screen_of(s.x, s.y, rect);
        if !on_screen(p, rect, 30.0) {
            continue;
        }
        let color = rgb(s.rgb, 255);
        let sz = if s.far { 4.0 } else { 3.0 };
        painter.circle_filled(p, sz, color);
        painter.circle_stroke(p, sz + 4.0, Stroke::new(1.0, rgb(s.rgb, 76)));
        if !scene.show_labels {
            continue;
        }
        let lat = s.lat_deg;
        let sub = format!("{} 光年（黄纬 {:+.0}°）", s.d_ly, lat);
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

    // 光速演示
    if scene.light_on {
        let r = scene.light_t * C_AU_PER_S * view.scale;
        if r.is_finite() && r > 0.5 && r < 60_000.0 {
            draw_ring(
                painter,
                view.screen_of(0.0, 0.0, rect),
                r,
                rect,
                Stroke::new(1.5, Color32::from_rgb(255, 220, 140)),
            );
        }
    }

    // 行星区缩成一点时的提示
    if 30.07 * view.scale < 6.0 {
        let p = view.screen_of(0.0, 0.0, rect);
        painter.text(
            pos2(p.x + 14.0, p.y + 18.0),
            Align2::LEFT_CENTER,
            "← 八大行星的轨道全部在这一个点里",
            FontId::proportional(11.0),
            SUB,
        );
    }
}

fn ellipse_points(center: Pos2, rx: f32, ry: f32, n: usize) -> Vec<Pos2> {
    (0..n)
        .map(|i| {
            let a = i as f32 / n as f32 * std::f32::consts::TAU;
            pos2(center.x + rx * a.cos(), center.y + ry * a.sin())
        })
        .collect()
}

fn draw_grid(painter: &Painter, view: &View, rect: Rect) {
    let center = view.screen_of(0.0, 0.0, rect);
    let step = nice_step(70.0 / view.scale);
    let max_r = (rect.width().hypot(rect.height()) as f64) * 0.75 / view.scale;
    let d0 = step.log10().floor() as i32;
    let mut items = Vec::new();
    for d in d0..=d0 + 14 {
        for m in [1.0, 2.0, 5.0] {
            let v = m * 10f64.powi(d);
            if v >= step * 0.999 && v <= max_r {
                items.push(v);
            }
        }
        if 10f64.powi(d + 1) > max_r {
            break;
        }
    }
    for v in items {
        let r = v * view.scale;
        if r < 3.0 {
            continue;
        }
        draw_ring(painter, center, r, rect, Stroke::new(1.0, GRID));
        let ly = center.y - r as f32;
        if ly > rect.min.y + 8.0 && ly < rect.max.y - 8.0 {
            painter.text(
                pos2(center.x, ly - 2.0),
                Align2::CENTER_BOTTOM,
                fmt_dist(v),
                FontId::proportional(11.0),
                Color32::from_rgba_unmultiplied(160, 175, 200, 190),
            );
        }
    }
}

fn draw_zones(painter: &Painter, view: &View, rect: Rect) {
    let center = view.screen_of(0.0, 0.0, rect);
    for z in crate::world::zones() {
        let r0 = z.r0 * view.scale;
        let r1 = z.r1 * view.scale;
        if r1 < 2.0 {
            continue;
        }
        fill_annulus(painter, center, r0, r1.min(2e7), rgb(z.rgb, z.alpha), rect);
        let dash = Stroke::new(1.0, rgb(z.rgb, 115));
        draw_ring(painter, center, r0, rect, dash);
        draw_ring(painter, center, r1.min(2e7), rect, dash);
        ring_label(painter, view, rect, z.r0, &format!("{} 内缘", z.name));
        ring_label(painter, view, rect, z.r1, &format!("{} 外缘", z.name));
    }
    for sh in crate::world::shells() {
        let st = Stroke::new(1.2, rgb(sh.rgb, 180));
        draw_ring(painter, center, sh.r * view.scale, rect, st);
        ring_label(painter, view, rect, sh.r, sh.name);
    }
}

fn ring_label(painter: &Painter, view: &View, rect: Rect, r_au: f64, text: &str) {
    let r = r_au * view.scale;
    if !(46.0..=20_000.0).contains(&r) {
        return;
    }
    let c = view.screen_of(0.0, 0.0, rect);
    let y = c.y + r as f32;
    if y < rect.min.y + 10.0 || y > rect.max.y - 10.0 {
        return;
    }
    painter.text(
        pos2(c.x, y + 3.0),
        Align2::CENTER_TOP,
        text,
        FontId::proportional(11.0),
        Color32::from_rgba_unmultiplied(190, 205, 230, 215),
    );
}

fn draw_orbits(painter: &Painter, view: &View, world: &World, scene: &Scene, rect: Rect) {
    let center = view.screen_of(0.0, 0.0, rect);
    let st = Stroke::new(1.0, Color32::from_rgba_unmultiplied(255, 255, 255, 41));
    for b in &world.bodies {
        if b.dist == 0.0 {
            continue;
        }
        let r = b.dist * view.scale;
        if !(2.0..=60_000.0).contains(&r) {
            continue;
        }
        draw_ring(painter, center, r, rect, st);
    }
    if !scene.show_moons {
        return;
    }
    let st2 = Stroke::new(1.0, Color32::from_rgba_unmultiplied(255, 255, 255, 33));
    for m in &world.moons {
        let r = m.a * view.scale;
        if !(3.0..=60_000.0).contains(&r) {
            continue;
        }
        let parent = world.body(m.parent);
        draw_ring(
            painter,
            view.screen_of(parent.x, parent.y, rect),
            r,
            rect,
            st2,
        );
    }
}

/// 比例尺：`y0` 为横线所在的 y（由调用方按面板实际位置决定，避免被浮动面板压住）。
pub fn draw_scale_bar(painter: &Painter, view: &View, rect: Rect, y0: f32) {
    let target = 130.0 / view.scale;
    let len = nice_step(target);
    let px = (len * view.scale) as f32;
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

/// 比例尺标签。主单位来自 `world::dist`；只有主单位不是光年时，
/// 才在括号里补一个换算（光年 / 光行时），否则会印出「31.6 光年（32 光年）」。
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

pub fn readout(view: &View, rect: Rect) -> Readout {
    let px = 1.0 / view.scale;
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
