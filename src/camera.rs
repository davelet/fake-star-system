//! 轨道相机：绕注视点旋转（yaw/pitch）、推拉、平移、平滑飞行。
//!
//! 坐标系：日心黄道，Z 轴指向黄道北。俯仰 ±89.9°（顶视 = 90°，不越过极点翻转）。

use std::f64::consts::{PI, TAU};

use eframe::egui;

use crate::linalg::{Mat4, Vec3};

pub const FOV_Y: f64 = 50.0_f64.to_radians();
/// 距离上下界（AU）：太阳表面 ~ 银河系地标
///
/// `DIST_MIN` 是**滚轮缩放**的下限（0.001 AU ≈ 15 万 km，还在所有行星外面）；
/// `DIST_NEAR_MIN` 是**特写跳转**的绝对下限，只用来防 0——小卫星半径只有十几公里，
/// 想贴脸就必须允许比滚轮更深。
pub const DIST_MIN: f64 = 0.001;
pub const DIST_NEAR_MIN: f64 = 1e-7;
pub const DIST_MAX: f64 = 3e5 * crate::world::LY_AU;
/// 俯仰限位（±89.9°）
pub const PITCH_LIMIT: f64 = 89.9_f64.to_radians();

/// 定时运镜的起止位姿与进度（[`Camera::tween_to`] 用）。
///
/// 与指数趋近的 `fly_*` 并存：定时运镜优先级更高，跑完或被打断后交还控制。
#[derive(Clone, Copy, Debug)]
struct Tween {
    from_target: Vec3,
    from_yaw: f64,
    from_pitch: f64,
    from_dist: f64,
    to_target: Vec3,
    to_yaw: f64,
    to_pitch: f64,
    to_dist: f64,
    elapsed: f64,
    duration: f64,
}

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
    /// 定时运镜（启动推镜等固定时长的镜头）
    tween: Option<Tween>,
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
            tween: None,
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
        let p = self.project_raw(world, rect)?;
        // 允许稍出屏（标签避让需要），超出 2 倍视口就丢弃
        let margin_x = rect.width() * 1.0;
        let margin_y = rect.height() * 1.0;
        if p.x < rect.min.x - margin_x
            || p.x > rect.max.x + margin_x
            || p.y < rect.min.y - margin_y
            || p.y > rect.max.y + margin_y
        {
            return None;
        }
        Some(p)
    }

    /// 同上，但不做"出屏太远"的裁剪——只挡相机后方与非法值。
    ///
    /// 轨道拾取需要它：几千像素半径的巨圆，夹住光标的那个线段的端点往往在
    /// 视口外一两个屏幕处，用 [`Self::project`] 会把整段丢掉，于是"画得出来、
    /// 悬停不亮"。
    pub fn project_raw(&self, world: Vec3, rect: &egui::Rect) -> Option<egui::Pos2> {
        let aspect = rect.width() as f64 / rect.height().max(1.0) as f64;
        let [x, y, z, w] = self.view_proj(aspect).transform_point4(world);
        // w 是沿视线的深度（透视矩阵第四行是 -1）：w <= 0 表示点在相机后方。
        // 必须先判 w 再除——除完 w 之后 x/y 被负号翻到镜像位置、z 挤到 1 附近，
        // 一律"看着在画面里"，于是相机后的天体会在屏中央凭空画出标记和命中框。
        if !w.is_finite() || w <= 0.0 {
            return None;
        }
        let (nx, ny, nz) = (x / w, y / w, z / w);
        // 按 `Mat4::perspective` 的 [0,1] 深度约定，[0,1] 之外本该剔除；
        // 这里放宽到 [-1, 1.5]，让贴着近/远平面的天体不至于闪没。
        if !(-1.0..=1.5).contains(&nz) {
            return None;
        }
        let sx = rect.min.x as f64 + (nx * 0.5 + 0.5) * rect.width() as f64;
        let sy = rect.min.y as f64 + (0.5 - ny * 0.5) * rect.height() as f64;
        if !sx.is_finite() || !sy.is_finite() {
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
        self.tween = None;
        self.fly_target = target;
        self.fly_yaw = yaw;
        self.fly_pitch = pitch.clamp(-PITCH_LIMIT, PITCH_LIMIT);
        self.fly_dist = dist.clamp(DIST_MIN, DIST_MAX);
        self.flying = true;
    }

    /// 特写跳转：允许比滚轮缩放下限更近（小行星/卫星只有十几公里半径），
    /// 绝对下限 `DIST_NEAR_MIN` 只防 0。
    pub fn fly_to_close(&mut self, target: Vec3, yaw: f64, pitch: f64, dist: f64) {
        self.tween = None;
        self.fly_target = target;
        self.fly_yaw = yaw;
        self.fly_pitch = pitch.clamp(-PITCH_LIMIT, PITCH_LIMIT);
        self.fly_dist = dist.clamp(DIST_NEAR_MIN, DIST_MAX);
        self.flying = true;
    }

    /// 定时运镜：在 `duration` 秒内从当前位姿插值到目标位姿，到时精确落位。
    ///
    /// 与 [`Self::fly_to`] 的指数趋近不同，这里时长固定、终点可预测，专门用于
    /// 启动时「八大行星全景 → 内太阳系」这类一次性镜头。距离按对数插值（缩放的
    /// 视觉速度均匀），朝向按最短弧旋转。
    pub fn tween_to(&mut self, target: Vec3, yaw: f64, pitch: f64, dist: f64, duration: f64) {
        let to_pitch = pitch.clamp(-PITCH_LIMIT, PITCH_LIMIT);
        let to_dist = dist.clamp(DIST_MIN, DIST_MAX);
        // yaw 走最短弧，避免为了 2π 的整数倍绕一大圈
        let mut dyaw = (yaw - self.yaw).rem_euclid(TAU);
        if dyaw > PI {
            dyaw -= TAU;
        }
        self.tween = Some(Tween {
            from_target: self.target,
            from_yaw: self.yaw,
            from_pitch: self.pitch,
            from_dist: self.dist,
            to_target: target,
            to_yaw: self.yaw + dyaw,
            to_pitch,
            to_dist,
            elapsed: 0.0,
            duration: duration.max(1e-3),
        });
        self.flying = true;
    }

    /// 是否正在定时运镜。
    #[allow(dead_code)]
    pub fn tweening(&self) -> bool {
        self.tween.is_some()
    }

    /// 每帧推进：先跑定时运镜，其次是指数趋近飞行；返回是否仍在运动。
    #[must_use]
    pub fn smooth(&mut self, dt: f64) -> bool {
        if let Some(mut t) = self.tween.take() {
            t.elapsed = (t.elapsed + dt.max(0.0)).min(t.duration);
            let p = (t.elapsed / t.duration).clamp(0.0, 1.0);
            if p >= 1.0 {
                // 精确落位，不留浮点残差
                self.yaw = t.to_yaw;
                self.pitch = t.to_pitch;
                self.dist = t.to_dist;
                self.target = t.to_target;
                self.sync_fly_goal();
                self.flying = false;
                return false;
            }
            // smootherstep：起步与收尾都没有速度突变
            let e = p * p * p * (p * (p * 6.0 - 15.0) + 10.0);
            self.yaw = t.from_yaw + (t.to_yaw - t.from_yaw) * e;
            self.pitch = t.from_pitch + (t.to_pitch - t.from_pitch) * e;
            self.dist = t.from_dist * (t.to_dist / t.from_dist).powf(e);
            self.target = Vec3::new(
                t.from_target.x + (t.to_target.x - t.from_target.x) * e,
                t.from_target.y + (t.to_target.y - t.from_target.y) * e,
                t.from_target.z + (t.to_target.z - t.from_target.z) * e,
            );
            self.tween = Some(t);
            return true;
        }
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

    /// 把平滑目标同步到当前位姿（运镜结束/被打断后保持状态自洽）。
    fn sync_fly_goal(&mut self) {
        self.fly_yaw = self.yaw;
        self.fly_pitch = self.pitch;
        self.fly_dist = self.dist;
        self.fly_target = self.target;
    }

    /// 用户手动接管：中断飞行或运镜，立即按当前值继续。
    pub fn interrupt_fly(&mut self) {
        self.tween = None;
        self.flying = false;
    }

    /// 旋转（rad 增量）。
    pub fn rotate(&mut self, dyaw: f64, dpitch: f64) {
        self.interrupt_fly();
        self.yaw += dyaw;
        self.pitch = (self.pitch + dpitch).clamp(-PITCH_LIMIT, PITCH_LIMIT);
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
        // 已经在特写距离（比 DIST_MIN 更近）时，滚轮可以继续靠近，但不会一次弹回 15 万 km
        let floor = if self.dist < DIST_MIN {
            (self.dist * 0.5).max(DIST_NEAR_MIN)
        } else {
            DIST_MIN
        };
        let new_dist = (self.dist / f).clamp(floor, DIST_MAX);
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

    /// 自动跟踪光圈：注视点归位太阳，距离拉远到半径 `r_au` 的圆盘完整落在屏幕内。
    ///
    /// 圆盘躺在黄道面（XY 平面），屏幕水平方向恰好在盘面内，所以水平半轴 = r、
    /// 垂直半轴 ≤ r；竖屏时水平更紧，用 `aspect` 折算。只拉远不拉近（光圈单调
    /// 增长），并打断飞行/运镜，避免两套距离目标互相拉扯。
    pub fn fit_light_disk(&mut self, r_au: f64, aspect: f64) {
        if !r_au.is_finite() || r_au <= 0.0 || !aspect.is_finite() || aspect <= 0.0 {
            return;
        }
        self.interrupt_fly();
        self.target = Vec3::ZERO;
        let fit_r = r_au / aspect.min(1.0);
        let need = Self::dist_for_radius(fit_r);
        if self.dist < need {
            self.dist = need;
        }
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
    fn tween_lands_exactly_at_end_of_duration() {
        let mut c = Camera::default();
        let (y0, d0) = (c.yaw, c.dist);
        c.tween_to(Vec3::ZERO, y0 + 0.4, c.pitch, d0 * 20.0, 0.5);
        // 半程：还在路上，不能提前到位
        let _ = c.smooth(0.25);
        assert!(c.flying && c.tweening());
        assert!(c.dist > d0 && c.dist < d0 * 20.0, "半程 dist={}", c.dist);
        // 再半秒：精确落位
        let _ = c.smooth(0.25);
        assert!(!c.flying && !c.tweening());
        assert!((c.dist - d0 * 20.0).abs() < 1e-12 * d0 * 20.0);
        assert!((c.yaw - (y0 + 0.4)).abs() < 1e-12);
    }

    #[test]
    fn tween_is_cancelled_by_manual_input() {
        let mut c = Camera::default();
        c.tween_to(Vec3::ZERO, 1.0, 0.5, 60.0, 1.0);
        let _ = c.smooth(0.1);
        let d = c.dist;
        c.rotate(0.01, 0.0);
        assert!(!c.tweening() && !c.flying);
        let _ = c.smooth(0.5);
        assert!((c.dist - d).abs() < 1e-12, "中断后不该再被运镜带动");
    }

    #[test]
    fn fly_to_replaces_running_tween() {
        let mut c = Camera::default();
        c.tween_to(Vec3::ZERO, 1.0, 0.5, 60.0, 1.0);
        c.fly_to(Vec3::new(9.5, 0.0, 0.0), 1.0, 0.2, 5.0);
        assert!(!c.tweening());
        for _ in 0..200 {
            let _ = c.smooth(0.033);
        }
        assert!(!c.flying);
        assert!((c.dist - 5.0).abs() < 1e-6);
    }

    #[test]
    fn fit_light_disk_pulls_back_and_recenters() {
        let r = rect();
        let aspect = r.width() as f64 / r.height() as f64;
        let mut c = Camera::from_pose(Vec3::new(30.0, 0.0, 0.0), 2.3, 0.4, 0.01);
        c.fly_to(Vec3::ZERO, 1.0, 0.2, 5.0); // 假设正在飞行：自适应必须接管
        let r_au = 2.0;
        c.fit_light_disk(r_au, aspect);

        assert!(!c.flying && !c.tweening(), "跟踪不应和运镜互相拉扯");
        assert!((c.target - Vec3::ZERO).length() < 1e-12, "视线应回到太阳");
        assert!(
            c.dist >= Camera::dist_for_radius(r_au) - 1e-9,
            "应拉远到能装下光圈: dist={}",
            c.dist
        );
        // 圆盘水平半轴 = r，必须落在屏幕半宽内
        let half_w = (FOV_Y * 0.5).tan() * c.dist * aspect;
        assert!(r_au <= half_w, "光圈应完整在屏内: r={r_au} half_w={half_w}");
    }

    #[test]
    fn fit_light_disk_only_pulls_back() {
        let mut c = Camera::from_pose(Vec3::ZERO, 2.3, 0.4, 100.0);
        c.fit_light_disk(0.5, 1.5);
        assert!((c.dist - 100.0).abs() < 1e-9, "光圈比视野小，不该拉近");

        c.fit_light_disk(500.0, 1.5);
        assert!(c.dist > 100.0, "光圈变大后必须继续拉远");

        let before = c.dist;
        c.fit_light_disk(-1.0, 1.5);
        c.fit_light_disk(f64::NAN, 1.5);
        assert!((c.dist - before).abs() < 1e-9, "非法半径应被忽略");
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
