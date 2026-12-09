//! 轨道相机：绕注视点旋转（yaw/pitch）、推拉、平移、平滑飞行。
//!
//! 坐标系：日心黄道，Z 轴指向黄道北。俯仰 ±89.9°（顶视 = 90°，不越过极点翻转）。

use eframe::egui;

use crate::linalg::{Mat4, Vec3};

pub const FOV_Y: f64 = 50.0_f64.to_radians();
/// 距离上下界（AU）：太阳表面 ~ 银河系地标
pub const DIST_MIN: f64 = 0.001;
pub const DIST_MAX: f64 = 3e5 * crate::world::LY_AU;

#[derive(Clone, Copy, Debug)]
pub struct Camera {
    /// 注视点（世界坐标 AU）
    pub target: Vec3,
    /// 方位角（rad，XY 平面，从 +X 逆时针）
    pub yaw: f64,
    /// 俯仰角（rad，+ = 从黄道面向上看）
    pub pitch: f64,
    /// 相机到注视点距离（AU）
    pub dist: f64,
    // 平滑目标（指数趋近）
    pub fly_yaw: f64,
    pub fly_pitch: f64,
    pub fly_dist: f64,
    pub fly_target: Vec3,
    /// 飞行中（面板/自测用）
    pub flying: bool,
}

impl Default for Camera {
    fn default() -> Self {
        // 初始视角：斜 45° 俯视内太阳系（FR-2.7）
        Self::from_pose(Vec3::ZERO, 2.30, 45.0_f64.to_radians(), 4.05)
    }
}

impl Camera {
    pub fn from_pose(target: Vec3, yaw: f64, pitch: f64, dist: f64) -> Self {
        let dist = dist.clamp(DIST_MIN, DIST_MAX);
        Self {
            target,
            yaw,
            pitch,
            dist,
            fly_yaw: yaw,
            fly_pitch: pitch,
            fly_dist: dist,
            fly_target: target,
            flying: false,
        }
    }

    /// 视野半径（AU）→ 相机距离：目标球面占半高的 85%（与 2D fit_radius 语义一致）。
    pub fn dist_for_radius(radius: f64) -> f64 {
        let r = radius.max(1e-12);
        (r / (0.85 * (FOV_Y * 0.5).tan())).clamp(DIST_MIN, DIST_MAX)
    }

    /// 相机位置（世界坐标）
    pub fn eye(&self) -> Vec3 {
        let cp = self.pitch.cos();
        Vec3::new(
            self.target.x + self.dist * cp * self.yaw.cos(),
            self.target.y + self.dist * cp * self.yaw.sin(),
            self.target.z + self.dist * self.pitch.sin(),
        )
    }

    /// 视图投影矩阵（世界坐标，f64 精度）——标签投影用。
    pub fn view_proj(&self, aspect: f64) -> Mat4 {
        let view = Mat4::look_at(self.eye(), self.target, Vec3::Z);
        // 近远平面随相机距离推导（NFR-10），禁止全局固定值
        let near = (self.dist * 1e-7).max(1e-12);
        let far = (self.dist * 1e8).max(near * 1e6);
        let proj = Mat4::perspective(FOV_Y, aspect.max(1e-6), near, far);
        proj.mul(view)
    }

    /// 相机相对坐标（`world - eye`）→ 裁剪空间。GPU 顶点上传用。
    ///
    /// 与 [`Self::view_proj`] 的区别：顶点已减过相机位置，视图矩阵只保留旋转。
    /// 这样 f32 顶点在超远尺度下仍有足够精度（NFR-10）。
    pub fn view_proj_local(&self, aspect: f64) -> Mat4 {
        let rel_target = self.target - self.eye();
        let view = Mat4::look_at(Vec3::ZERO, rel_target, Vec3::Z);
        let near = (self.dist * 1e-7).max(1e-12);
        let far = (self.dist * 1e8).max(near * 1e6);
        Mat4::perspective(FOV_Y, aspect.max(1e-6), near, far).mul(view)
    }

    /// 世界坐标 → 屏幕像素（含视锥剔除）。`rect` 为画布矩形（points）。
    pub fn project(&self, world: Vec3, rect: &egui::Rect) -> Option<egui::Pos2> {
        let aspect = rect.width() as f64 / rect.height().max(1.0) as f64;
        let clip = self.view_proj(aspect).transform_point(world);
        // clip 已除 w：x/y ∈ [-1,1] 在画面内；z<0 在相机后方
        if clip.z < -1.0 || clip.z > 1.5 {
            return None;
        }
        let sx = rect.min.x as f64 + (clip.x * 0.5 + 0.5) * rect.width() as f64;
        let sy = rect.min.y as f64 + (0.5 - clip.y * 0.5) * rect.height() as f64;
        if !sx.is_finite() || !sy.is_finite() {
            return None;
        }
        // 允许稍出屏（标签避让需要），超出 2 倍视口就丢弃
        let margin_x = rect.width() as f64 * 1.0;
        let margin_y = rect.height() as f64 * 1.0;
        if sx < rect.min.x as f64 - margin_x
            || sx > rect.max.x as f64 + margin_x
            || sy < rect.min.y as f64 - margin_y
            || sy > rect.max.y as f64 + margin_y
        {
            return None;
        }
        Some(egui::pos2(sx as f32, sy as f32))
    }

    /// 屏幕一点在目标平面上的世界坐标（缩放锚点，FR-2.2）：
    /// 射线与「过注视点、垂直视线的平面」之交。
    pub fn anchor_on_target_plane(&self, screen: egui::Pos2, rect: &egui::Rect) -> Vec3 {
        let ndc_x = ((screen.x - rect.min.x) / rect.width().max(1.0)) as f64 * 2.0 - 1.0;
        let ndc_y = 1.0 - ((screen.y - rect.min.y) / rect.height().max(1.0)) as f64 * 2.0;
        let eye = self.eye();
        let fwd = (self.target - eye).normalized();
        let right = fwd.cross(Vec3::Z).normalized();
        let up = right.cross(fwd);
        let half_h = (FOV_Y * 0.5).tan() * self.dist;
        let aspect = rect.width() as f64 / rect.height().max(1.0) as f64;
        let half_w = half_h * aspect;
        // 与目标平面（过 target、法线 = fwd）的交点
        eye + fwd * self.dist + right * (ndc_x * half_w) + up * (ndc_y * half_h)
    }

    /// 平滑飞行到位姿（可被用户输入打断）。
    pub fn fly_to(&mut self, target: Vec3, yaw: f64, pitch: f64, dist: f64) {
        self.fly_target = target;
        self.fly_yaw = yaw;
        self.fly_pitch = pitch.clamp(-89.9_f64.to_radians(), 89.9_f64.to_radians());
        self.fly_dist = dist.clamp(DIST_MIN, DIST_MAX);
        self.flying = true;
    }

    /// 每帧指数趋近；返回是否仍在飞行。
    #[must_use]
    pub fn smooth(&mut self, dt: f64) -> bool {
        if !self.flying {
            return false;
        }
        let k = 1.0 - (-6.0_f64 * dt).exp().clamp(0.0, 1.0);
        self.yaw += (self.fly_yaw - self.yaw) * k;
        self.pitch += (self.fly_pitch - self.pitch) * k;
        self.dist *= (self.fly_dist / self.dist).powf(k);
        self.target.x += (self.fly_target.x - self.target.x) * k;
        self.target.y += (self.fly_target.y - self.target.y) * k;
        self.target.z += (self.fly_target.z - self.target.z) * k;
        let done = (self.dist - self.fly_dist).abs() / self.fly_dist.max(1e-30) < 1e-4
            && (self.fly_pitch - self.pitch).abs() < 1e-4
            && (self.fly_yaw - self.yaw).abs() < 1e-4
            && (self.target - self.fly_target).length() < self.fly_dist * 1e-4;
        if done {
            self.dist = self.fly_dist;
            self.pitch = self.fly_pitch;
            self.yaw = self.fly_yaw;
            self.target = self.fly_target;
            self.flying = false;
        }
        self.flying
    }

    /// 用户手动接管：中断飞行，立即按当前值继续。
    pub fn interrupt_fly(&mut self) {
        self.flying = false;
    }

    /// 旋转（rad 增量）。
    pub fn rotate(&mut self, dyaw: f64, dpitch: f64) {
        self.interrupt_fly();
        self.yaw += dyaw;
        self.pitch = (self.pitch + dpitch).clamp(-89.9_f64.to_radians(), 89.9_f64.to_radians());
    }

    /// 以光标为锚点缩放（f>1 拉近）。
    pub fn zoom_at(&mut self, factor: f64, screen: egui::Pos2, rect: &egui::Rect) {
        self.interrupt_fly();
        let f = if factor.is_finite() && factor > 0.0 {
            factor
        } else {
            1.0
        };
        let anchor = self.anchor_on_target_plane(screen, rect);
        let new_dist = (self.dist / f).clamp(DIST_MIN, DIST_MAX);
        let actual = self.dist / new_dist;
        // 保持锚点在屏幕同处：注视点朝锚点按比例收放
        self.target = anchor + (self.target - anchor) * (1.0 / actual);
        self.dist = new_dist;
    }

    /// 沿视平面平移（屏幕像素）。
    pub fn pan_pixels(&mut self, dx: f64, dy: f64, rect: &egui::Rect) {
        self.interrupt_fly();
        let half_h = (FOV_Y * 0.5).tan() * self.dist;
        let aspect = rect.width() as f64 / rect.height().max(1.0) as f64;
        let half_w = half_h * aspect;
        let wpp_x = half_w * 2.0 / rect.width().max(1.0) as f64;
        let wpp_y = half_h * 2.0 / rect.height().max(1.0) as f64;
        let eye = self.eye();
        let fwd = (self.target - eye).normalized();
        let right = fwd.cross(Vec3::Z).normalized();
        let up = right.cross(fwd);
        self.target = self.target + right * (-dx * wpp_x) + up * (dy * wpp_y);
    }

    /// 目标平面处 1 像素 = ? AU（读数用）
    pub fn au_per_px(&self, rect: &egui::Rect) -> f64 {
        let half_h = (FOV_Y * 0.5).tan() * self.dist;
        2.0 * half_h / rect.height().max(1.0) as f64
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rect() -> egui::Rect {
        egui::Rect::from_min_size(egui::pos2(0.0, 0.0), egui::vec2(1280.0, 720.0))
    }

    #[test]
    fn default_pose_is_oblique_inner() {
        let c = Camera::default();
        assert!(c.pitch > 0.3 && c.pitch < 1.2, "pitch={}", c.pitch);
        assert!(c.dist > 1.0 && c.dist < 10.0, "dist={}", c.dist);
    }

    #[test]
    fn dist_for_radius_matches_2d_fit_semantics() {
        let d = Camera::dist_for_radius(1.6);
        // 半高（AU）应略大于 1.6/0.85
        let half_h = (FOV_Y * 0.5).tan() * d;
        assert!((half_h * 0.85 - 1.6).abs() < 1e-9);
    }

    #[test]
    fn project_center_is_canvas_center() {
        let c = Camera::default();
        let r = rect();
        let p = c.project(c.target, &r).unwrap();
        assert!((p.x - r.center().x).abs() < 1.0);
        assert!((p.y - r.center().y).abs() < 1.0);
    }

    #[test]
    fn zoom_anchor_keeps_plane_point() {
        let mut c = Camera::default();
        let r = rect();
        let cursor = egui::pos2(900.0, 250.0);
        let before = c.anchor_on_target_plane(cursor, &r);
        let before_px = c.project(before, &r);
        c.zoom_at(1.5, cursor, &r);
        let after_px = c.project(before, &r);
        if let (Some(b), Some(a)) = (before_px, after_px) {
            assert!((a - b).length() < 8.0, "b={b:?} a={a:?}");
        }
    }

    #[test]
    fn fly_reaches_target() {
        let mut c = Camera::default();
        c.fly_to(Vec3::new(9.5, 0.0, 0.0), 1.0, 0.2, 5.0);
        for _ in 0..200 {
            let _ = c.smooth(0.033);
        }
        assert!(!c.flying);
        assert!((c.target - Vec3::new(9.5, 0.0, 0.0)).length() < 1e-6);
        assert!((c.dist - 5.0).abs() < 1e-6);
    }

    #[test]
    fn rotate_clamps_pitch() {
        let mut c = Camera::default();
        c.rotate(0.0, 10.0);
        assert!(c.pitch <= 89.9_f64.to_radians() + 1e-9);
    }

    #[test]
    fn au_per_px_scales_with_dist() {
        let r = rect();
        let mut c = Camera::default();
        let a = c.au_per_px(&r);
        c.dist *= 2.0;
        let b = c.au_per_px(&r);
        assert!((b / a - 2.0).abs() < 1e-9);
    }
}
