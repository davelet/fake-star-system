//! 应用外壳：3D 轨道相机交互、浮动面板、预设位姿、光速演示。
//!
//! 交互约定：
//! - 左键拖拽 = 环绕（yaw/pitch）
//! - Shift + 拖拽 / 右键拖拽 / 中键拖拽 = 平移
//! - 滚轮 = 以光标为锚点缩放
//! - 方向键平移、+/- 缩放、0 回内太阳系、Esc 退出

use eframe::egui::{self, Color32, Id, Pos2, Rect, Sense};

use crate::camera::Camera;
use crate::draw::{self, Scene};
use crate::linalg::Vec3;
use crate::world::{C_AU_PER_S, LY_AU, World, fmt_dist, fmt_light};

const FG: Color32 = Color32::from_rgb(232, 237, 247);
const SUB: Color32 = Color32::from_rgb(147, 160, 184);
const WARM: Color32 = Color32::from_rgb(255, 210, 122);

/// 列表行：(名称, 距离文本, 配色, 世界坐标)
type ListItem = (String, String, [u8; 3], Vec3);
type ListGroup = (&'static str, Vec<ListItem>);

/// 预设视图：(内部 key, 按钮名, 视野半径 AU)
///
/// 唯一的预设清单——按钮、`FAKE_SELFTEST` 自测、测试用例都从它派生。
pub const PRESETS: &[(&str, &str, f64)] = &[
    ("sun", "太阳表面", 0.0066),
    ("inner", "内太阳系", 1.6),
    ("planets", "八大行星", 30.5),
    ("kuiper", "柯伊伯带", 52.0),
    ("helio", "日球层 · 旅行者", 180.0),
    ("oort", "奥尔特云", 100_000.0),
    ("stars", "邻近恒星", 45.0 * LY_AU),
    ("far", "银河系地标", 30_000.0 * LY_AU),
];

/// 预设的视野半径；未知 key 返回 None
pub fn preset_radius(key: &str) -> Option<f64> {
    PRESETS
        .iter()
        .find(|(k, _, _)| *k == key)
        .map(|(_, _, r)| *r)
}

/// 启动运镜：从当前（八大行星全景）位姿在 [`INTRO_SECS`] 秒内推到内太阳系。
///
/// 只改距离、不动朝向，视觉上就是一次推镜。用户一拖一动就会打断它：
/// `rotate` / `zoom_at` / `pan_pixels` / `apply_preset` 都会先清掉运镜。
fn start_intro(camera: &mut Camera) {
    let radius = preset_radius("inner").unwrap_or(1.6);
    camera.tween_to(
        camera.target,
        camera.yaw,
        camera.pitch,
        Camera::dist_for_radius(radius),
        INTRO_SECS,
    );
}

/// 启动运镜时长（秒）：八大行星全景 → 内太阳系。
///
/// 这是唯一的调速旋钮——改这一个数即可，0.5～3 秒都是合理区间。
pub const INTRO_SECS: f64 = 2.0;

/// 跳转到天体时，它的**真实半径**占画面半高的比例（0.16 → 直径约 1/3 屏高）。
///
/// 想更贴脸就调大（0.3 已经贴到表面），想留点上下文就调小（0.08）。
pub const FOCUS_VIEW_FRAC: f64 = 0.16;

/// 没有真实半径的目标（探测器这类点目标）跳到多近：0.05 AU。
const FOCUS_POINT_DIST: f64 = 0.05;

/// 轨道线悬停/点击的容差（像素）。调大更好点中，调小更不容易误触。
pub const ORBIT_HOVER_TOL: f32 = 7.0;

pub struct SolarApp {
    world: World,
    camera: Camera,
    scene: Scene,
    panel_rects: Vec<Rect>,
    /// 上一帧的可点目标（标签/标记）。立即模式下输入早于绘制，跳转命中要晚一帧。
    hits: Vec<draw::HitTarget>,
    list_open: bool,
    light_speed: f64,
    /// 自测模式：环境变量 `FAKE_SELFTEST=<preset>` 时，按帧序自动点击预设并退出。
    selftest: Option<(String, u32)>,
}

/// 启动位姿：八大行星全景，观察角沿用默认（斜 45° 俯视）。
fn intro_start_camera() -> Camera {
    let base = Camera::default();
    let radius = preset_radius("planets").unwrap_or(30.5);
    Camera::from_pose(
        base.target,
        base.yaw,
        base.pitch,
        Camera::dist_for_radius(radius),
    )
}

impl SolarApp {
    pub fn new(cc: &eframe::CreationContext<'_>) -> Self {
        cc.egui_ctx.set_visuals(egui::Visuals::dark());
        // 注入 wgpu 常驻资源（管线 / 球体网格 / 离屏目标）
        crate::render3d::install_gpu_state(cc);
        Self::new_headless()
    }

    /// 不依赖 `eframe::CreationContext` 的构造器，供无头单元测试使用。
    pub fn new_headless() -> Self {
        let mut camera = intro_start_camera();
        // 启动运镜：从八大行星全景推近到内太阳系，画面里只做推镜不改朝向
        start_intro(&mut camera);
        Self {
            world: World::new(),
            camera,
            scene: Scene::default(),
            panel_rects: Vec::new(),
            hits: Vec::new(),
            list_open: true,
            light_speed: 1e6,
            selftest: None,
        }
    }

    /// 真实渲染链自测：`FAKE_SELFTEST=kuiper` 时自动点击预设并退出。
    ///
    /// key 必须在 `PRESETS` 里，否则直接 panic（写进 crash.log）——
    /// 传错名字时静默跑完 210 帧再退出，等于给自己一个假的"通过"。
    pub fn with_selftest(mut self, key: impl Into<String>) -> Self {
        let key = key.into();
        if preset_radius(&key).is_none() {
            let valid = PRESETS
                .iter()
                .map(|(k, _, _)| *k)
                .collect::<Vec<_>>()
                .join(" / ");
            panic!("FAKE_SELFTEST={key} 不是已知预设；可用：{valid}");
        }
        self.selftest = Some((key, 0));
        self
    }

    fn pointer_over_panel(&self, p: Option<Pos2>) -> bool {
        p.is_some_and(|p| self.panel_rects.iter().any(|r| r.contains(p)))
    }

    /// 飞到预设位姿：注视太阳，距离由视野半径推导，保留当前观察角。
    pub fn apply_preset(&mut self, key: &str, _rect: Rect) {
        if let Some(radius) = preset_radius(key) {
            let dist = Camera::dist_for_radius(radius);
            self.camera
                .fly_to(Vec3::ZERO, self.camera.yaw, self.camera.pitch, dist);
        }
    }

    /// 聚焦天体：注视点直接落在天体征上，相机距离按它的**真实半径**反推，
    /// 让天体占画面半高的 `FOCUS_VIEW_FRAC`——跳过去就是一张特写，而不是远远看着一个点。
    pub fn focus_body(&mut self, pos: Vec3, _rect: Rect, _right_inset: f32) {
        let r_look = self.look_radius_au(pos);
        let dist = if r_look > 0.0 {
            // 13.4 个半径开外：球面明显占屏，又不至于穿进表面
            (r_look / (FOCUS_VIEW_FRAC * (crate::camera::FOV_Y * 0.5).tan())).max(r_look * 2.2)
        } else {
            FOCUS_POINT_DIST
        };
        self.camera
            .fly_to_close(pos, self.camera.yaw, self.camera.pitch, dist);
    }

    /// 天体"看起来有多大"的参考半径（AU）：有真实半径用真实值，
    /// 恒星按 1 R☉ 估，探测器这类点目标返回 0（退回固定距离）。
    fn look_radius_au(&self, pos: Vec3) -> f64 {
        let at = |p: Vec3| p.distance(pos) < 1e-9;
        if let Some(b) = self.world.bodies.iter().find(|b| at(b.pos())) {
            return b.rkm / crate::world::AU_KM;
        }
        if let Some(m) = self.world.moons.iter().find(|m| at(m.pos())) {
            return m.rkm / crate::world::AU_KM;
        }
        if self.world.stars.iter().any(|s| at(s.pos())) {
            return crate::world::STAR_RADIUS_AU;
        }
        0.0
    }

    /// 立体坐标系点击：把注视点搬到该屏幕位置对应的世界坐标，保留观察角与距离。
    ///
    /// 点到部件外（或不在轴上）返回 false，什么都不做。
    pub fn gizmo_jump(&mut self, rect: Rect, screen: Pos2) -> bool {
        let giz = draw::gizmo(&self.camera, rect);
        let Some(world) = draw::gizmo_pick(&giz, screen) else {
            return false;
        };
        // 0.45s 滑过去：比瞬移好判断"我跳到哪儿了"
        self.camera.tween_to(
            world,
            self.camera.yaw,
            self.camera.pitch,
            self.camera.dist,
            0.45,
        );
        true
    }

    /// 暴露相机状态供测试断言。
    #[cfg(test)]
    pub fn camera_state(&self) -> Camera {
        self.camera
    }

    /// 自动跟踪是否开启（测试断言用）。
    #[cfg(test)]
    pub fn light_follow(&self) -> bool {
        self.scene.light_follow
    }

    /// 光行时间（测试断言用，验证暂停/继续）。
    #[cfg(test)]
    pub fn light_t(&self) -> f64 {
        self.scene.light_t
    }

    /// 是否暂停（测试断言用）。
    #[cfg(test)]
    pub fn light_paused(&self) -> bool {
        self.scene.light_paused
    }

    /// 直接布置光速演示状态（测试断言用，绕开面板点击）。
    #[cfg(test)]
    pub fn set_light_demo(&mut self, on: bool, follow: bool, t: f64) {
        self.scene.light_on = on;
        self.scene.light_follow = follow;
        self.scene.light_t = t;
    }

    /// 单独设置暂停状态（测试断言用）。
    #[cfg(test)]
    pub fn set_light_paused(&mut self, paused: bool) {
        self.scene.light_paused = paused;
    }

    /// 上一帧的可点目标（测试断言用）。
    #[cfg(test)]
    pub fn hits(&self) -> &[draw::HitTarget] {
        &self.hits
    }

    /// 暴露面板矩形供测试测量。
    #[cfg(test)]
    pub fn panel_rects(&self) -> &[Rect] {
        &self.panel_rects
    }
}

impl eframe::App for SolarApp {
    fn ui(&mut self, ui: &mut egui::Ui, _frame: &mut eframe::Frame) {
        self.tick(ui);
    }
}

impl SolarApp {
    /// 每帧逻辑：输入、画布、浮动面板。抽出来便于无头单元测试直接驱动。
    pub fn tick(&mut self, ui: &mut egui::Ui) {
        let rect = ui.max_rect();

        // ---------- 输入 ----------
        let (
            scroll_y,
            zoom_delta,
            hover,
            drag_delta,
            press_on_canvas,
            secondary_drag,
            shift_down,
            dt,
            keys,
            esc,
        ) = ui.input(|i| {
            let press_on_canvas = i.pointer.any_down()
                && i.pointer
                    .press_origin()
                    .is_some_and(|p| !self.pointer_over_panel(Some(p)));
            let secondary_drag = i.pointer.secondary_down() || i.pointer.middle_down();
            (
                f64::from(i.smooth_scroll_delta().y),
                f64::from(i.zoom_delta()),
                i.pointer.hover_pos(),
                i.pointer.delta(),
                press_on_canvas,
                secondary_drag,
                i.modifiers.shift,
                i.stable_dt,
                (
                    i.key_pressed(egui::Key::ArrowLeft),
                    i.key_pressed(egui::Key::ArrowRight),
                    i.key_pressed(egui::Key::ArrowUp),
                    i.key_pressed(egui::Key::ArrowDown),
                    i.key_pressed(egui::Key::Plus) || i.key_pressed(egui::Key::Equals),
                    i.key_pressed(egui::Key::Minus),
                    i.key_pressed(egui::Key::Num0),
                ),
                i.key_pressed(egui::Key::Escape),
            )
        });

        // 用户一旦自己动了视角（拖拽/滚轮/方向键），自动跟踪立即退出：
        // 再点一次「自动跟踪」按钮会重新把光圈限制回屏幕内。
        let zoom_f = zoom_delta * (scroll_y * 0.0016).exp();
        let manual_view = (press_on_canvas && (drag_delta.x != 0.0 || drag_delta.y != 0.0))
            || (hover.is_some() && !self.pointer_over_panel(hover) && (zoom_f - 1.0).abs() > 1e-4)
            || keys.0
            || keys.1
            || keys.2
            || keys.3
            || keys.4
            || keys.5;
        if manual_view {
            self.scene.light_follow = false;
        }

        // 方向键：沿视平面平移（每次 60px）
        let pan_step = 60.0f64;
        if keys.0 {
            self.camera.pan_pixels(-pan_step, 0.0, &rect);
        }
        if keys.1 {
            self.camera.pan_pixels(pan_step, 0.0, &rect);
        }
        if keys.2 {
            self.camera.pan_pixels(0.0, -pan_step, &rect);
        }
        if keys.3 {
            self.camera.pan_pixels(0.0, pan_step, &rect);
        }
        if keys.4 {
            self.camera.zoom_at(1.4, rect.center(), &rect);
        }
        if keys.5 {
            self.camera.zoom_at(1.0 / 1.4, rect.center(), &rect);
        }
        if keys.6 {
            self.apply_preset("inner", rect);
        }

        // 拖拽：Shift / 右键 / 中键 = 平移；左键 = 环绕
        if press_on_canvas {
            let (dx, dy) = (f64::from(drag_delta.x), f64::from(drag_delta.y));
            if dx != 0.0 || dy != 0.0 {
                if secondary_drag || shift_down {
                    self.camera.pan_pixels(dx, dy, &rect);
                } else {
                    // 环绕：水平 → yaw，垂直 → pitch
                    let k = 0.008;
                    self.camera.rotate(-dx * k, -dy * k);
                }
            }
        }
        // 缩放：以光标为锚点
        if let Some(p) = hover
            && !self.pointer_over_panel(hover)
            && (zoom_f - 1.0).abs() > 1e-4
        {
            self.camera.zoom_at(zoom_f, p, &rect);
        }

        // 暂停只冻结光行时间，光膜照常显示（autotrack 也保持当前视野，不会回拉）
        if self.scene.light_on && !self.scene.light_paused {
            self.scene.light_t += f64::from(dt) * self.light_speed;
        }
        // 自动跟踪：光圈增长时同步拉远视角，整圈始终留在屏幕内。
        // 光速演示关着时 light_t = 0，fit_light_disk 会直接返回，不改变相机。
        if self.scene.light_follow {
            let aspect = rect.width() as f64 / rect.height().max(1.0) as f64;
            self.camera
                .fit_light_disk(self.scene.light_t * C_AU_PER_S, aspect);
        }
        // 掉帧（首帧建管线等）时不让运镜一步跨过大半段，单帧最多推进 0.1s
        let _ = self.camera.smooth(f64::from(dt).min(0.1));

        // ---------- 画布 ----------
        // 面板上方的光标不算画布悬停（否则轨道名牌会从面板底下冒出来）
        let canvas_hover = if self.pointer_over_panel(hover) {
            None
        } else {
            hover
        };

        // 悬停到哪条轨道线：一帧只算一次，绘制高亮和点击跳转共用同一份结果
        // （右下角坐标系上方不算：那里交给 gizmo）
        let giz_rect = draw::gizmo(&self.camera, rect).rect;
        let orbit_hover = canvas_hover
            .filter(|p| !giz_rect.contains(*p) && draw::hit_at(&self.hits, *p).is_none())
            .and_then(|p| {
                draw::orbit_at(
                    &self.camera,
                    &self.world,
                    &self.scene,
                    rect,
                    p,
                    ORBIT_HOVER_TOL,
                )
            });

        // 立体坐标系：在轴上点一下 = 把注视点搬到那个世界坐标（0.45s 滑过去）
        if let Some(p) = canvas_hover
            && ui.input(|i| i.pointer.primary_clicked())
        {
            let giz = self.gizmo_jump(rect, p);
            if giz {
                self.scene.light_follow = false;
            }
            // 左键点轨道线 = 跳到那条轨道上的天体（与悬停高亮同一套命中）
            if !giz
                && draw::hit_at(&self.hits, p).is_none()
                && let Some(orb) = &orbit_hover
            {
                let focus = orb.focus;
                self.scene.light_follow = false;
                self.focus_body(focus, rect, 0.0);
            }
        }

        // 右键点星体（标签或标记）= 直接跳过去；右键拖拽仍然是平移，egui 自己区分
        if let Some(p) = canvas_hover {
            if draw::hit_at(&self.hits, p).is_some() || orbit_hover.is_some() {
                // 可跳转的地方给个手型光标
                ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
            }
            if ui.input(|i| i.pointer.secondary_clicked())
                && let Some(world) = draw::hit_at(&self.hits, p).map(|h| h.world)
            {
                self.scene.light_follow = false;
                self.focus_body(world, rect, 0.0);
            }
        }

        let painter = ui.painter_at(rect);
        self.hits = draw::draw_scene(
            &painter,
            &self.camera,
            &self.scene,
            &self.world,
            rect,
            canvas_hover,
            orbit_hover.as_ref(),
        );
        let _ = ui.interact(rect, ui.scope_id().with("canvas"), Sense::click_and_drag());

        // ---------- 浮动面板 ----------
        let SolarApp {
            world,
            camera,
            scene,
            panel_rects,
            hits: _,
            list_open,
            light_speed,
            selftest: _,
        } = self;

        panel_rects.clear();
        let mut preset_clicked: Option<String> = None;
        let mut focus_clicked: Option<Vec3> = None;
        let mut close_clicked = false;
        let ro = draw::readout(camera, rect);
        let ctx = ui.ctx().clone();

        // 左上：读数
        let r = egui::Area::new(Id::unique("readout"))
            .fixed_pos(Pos2::new(rect.min.x + 14.0, rect.min.y + 14.0))
            .movable(false)
            .show(&ctx, |ui| {
                panel_frame(ui.style()).show(ui, |ui| {
                    // min+max 同值 = 定宽
                    ui.set_min_width(280.0);
                    ui.set_max_width(280.0);
                    ui.horizontal(|ui| {
                        ui.label(egui::RichText::new("fake star system").size(15.0).color(FG));
                        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                            if ui
                                .small_button(egui::RichText::new("关闭 (Esc)").size(11.0))
                                .clicked()
                            {
                                close_clicked = true;
                            }
                        });
                    });
                    ui.add_space(6.0);
                    egui::Grid::new("ro_grid")
                        .num_columns(2)
                        .spacing([12.0, 3.0])
                        .show(ui, |ui| {
                            ui.label(egui::RichText::new("1 像素 =").color(SUB));
                            ui.label(
                                egui::RichText::new(fmt_dist(ro.px_au))
                                    .size(13.0)
                                    .color(WARM),
                            );
                            ui.end_row();

                            ui.label(egui::RichText::new("屏幕半宽").color(SUB));
                            ui.label(egui::RichText::new(fmt_dist(ro.half_au)).color(FG));
                            ui.end_row();

                            ui.label(egui::RichText::new("光走过 1 像素").color(SUB));
                            ui.label(egui::RichText::new(fmt_light(ro.light_px)).color(FG));
                            ui.end_row();

                            ui.label(egui::RichText::new("光到屏幕边缘").color(SUB));
                            ui.label(egui::RichText::new(fmt_light(ro.light_edge)).color(FG));
                            ui.end_row();
                        });

                    if scene.light_on {
                        ui.add_space(6.0);
                        ui.separator();
                        egui::Grid::new("lt_grid")
                            .num_columns(2)
                            .spacing([12.0, 3.0])
                            .show(ui, |ui| {
                                ui.label(egui::RichText::new("光已传播").color(SUB));
                                ui.label(
                                    egui::RichText::new(fmt_light(scene.light_t))
                                        .size(13.0)
                                        .color(WARM),
                                );
                                ui.end_row();
                                ui.label(egui::RichText::new("已到达").color(SUB));
                                ui.label(
                                    egui::RichText::new(draw::light_reached(world, scene.light_t))
                                        .color(FG),
                                );
                                ui.end_row();
                            });
                    }
                });
            })
            .response
            .rect;
        panel_rects.push(r);

        // 左下：控制
        let r = egui::Area::new(Id::unique("controls"))
            .fixed_pos(Pos2::new(rect.min.x + 14.0, rect.max.y - 190.0))
            .movable(false)
            .show(&ctx, |ui| {
                panel_frame(ui.style()).show(ui, |ui| {
                    ui.set_min_width(520.0);
                    ui.label(egui::RichText::new("跳到").color(SUB));
                    ui.horizontal_wrapped(|ui| {
                        for (key, name, _) in PRESETS {
                            if ui
                                .add(egui::Button::new(egui::RichText::new(*name).size(12.0)))
                                .clicked()
                            {
                                preset_clicked = Some((*key).to_string());
                            }
                        }
                    });
                    ui.add_space(6.0);
                    ui.label(egui::RichText::new("显示").color(SUB));
                    ui.horizontal_wrapped(|ui| {
                        for (on, label) in [
                            (&mut scene.show_sky, "星空"),
                            (&mut scene.show_membrane, "黄道膜"),
                            (&mut scene.show_orbits, "轨道"),
                            (&mut scene.show_labels, "标签"),
                            (&mut scene.show_moons, "卫星"),
                            (&mut scene.true_size, "真实大小"),
                        ] {
                            let resp =
                                ui.selectable_label(*on, egui::RichText::new(label).size(12.0));
                            // 轨道线只有一层：开关管到底，含矮行星与卫星
                            let resp = if label == "轨道" {
                                resp.on_hover_text("行星/矮行星/卫星的轨道线，悬停可高亮并显示名字")
                            } else {
                                resp
                            };
                            if resp.clicked() {
                                *on = !*on;
                            }
                        }
                    });
                    ui.add_space(4.0);
                    ui.horizontal_wrapped(|ui| {
                        if ui
                            .selectable_label(
                                scene.light_on,
                                egui::RichText::new("光速演示").size(12.0),
                            )
                            .clicked()
                        {
                            scene.light_on = !scene.light_on;
                            scene.light_t = 0.0;
                            scene.light_paused = false; // 关掉再开默认继续播放
                        }
                        for (v, name) in [
                            (1.0f64, "1×"),
                            (1e3, "1千×"),
                            (1e6, "100万×"),
                            (1e8, "1亿×"),
                            (1e10, "100亿×"),
                        ] {
                            if ui
                                .selectable_label(
                                    (*light_speed - v).abs() < v * 1e-6,
                                    egui::RichText::new(name).size(12.0),
                                )
                                .clicked()
                            {
                                *light_speed = v;
                            }
                        }
                        ui.add_space(6.0);
                        // 一个按钮两种文案：运行中显示「暂停」，暂停中显示「继续」
                        if ui
                            .button(egui::RichText::new(if scene.light_paused {
                                "继续"
                            } else {
                                "暂停"
                            }).size(12.0))
                            .on_hover_text(if scene.light_paused {
                                "继续光行传播：光圈从暂停处接着扩大"
                            } else {
                                "冻结光行传播：光圈停在当前大小，光膜继续显示"
                            })
                            .clicked()
                        {
                            scene.light_paused = !scene.light_paused;
                        }
                        ui.add_space(6.0);
                        let resp = ui.selectable_label(
                            scene.light_follow,
                            egui::RichText::new("自动跟踪").size(12.0),
                        );
                        if resp
                            .on_hover_text(
                                "光圈扩大时自动拉远视角、回到太阳中心，让整圈始终在屏幕内。\n鼠标拖动/滚轮缩放/点击跳转会退出跟踪；再点一次即可重新限制回光圈。",
                            )
                            .clicked()
                        {
                            scene.light_follow = !scene.light_follow;
                        }
                    });
                    ui.add_space(4.0);
                    ui.label(
                        egui::RichText::new("拖拽环绕 · Shift/右键平移 · 滚轮缩放")
                            .size(11.0)
                            .color(SUB),
                    );
                });
            })
            .response
            .rect;
        panel_rects.push(r);
        let controls_top = r.min.y;

        // 右侧：天体列表
        let r = egui::Area::new(Id::unique("list"))
            .fixed_pos(Pos2::new(rect.max.x - 250.0, rect.min.y + 14.0))
            .movable(false)
            .show(&ctx, |ui| {
                panel_frame(ui.style()).show(ui, |ui| {
                    ui.set_min_width(232.0);
                    ui.set_max_width(232.0);
                    ui.horizontal(|ui| {
                        ui.label(egui::RichText::new("天体列表").size(13.0).color(FG));
                        if ui.small_button(if *list_open { "收起" } else { "展开" }).clicked() {
                            *list_open = !*list_open;
                        }
                    });
                    if !*list_open {
                        return;
                    }
                    egui::ScrollArea::vertical()
                        // 给右下角的立体坐标系留出位置
                        .max_height((rect.height() - 300.0).max(200.0))
                        .auto_shrink([false, true])
                        .show(ui, |ui| {
                            let mut groups: Vec<ListGroup> = Vec::new();

                            groups.push((
                                "太阳与行星",
                                world
                                    .bodies
                                    .iter()
                                    .filter(|b| b.cat != crate::world::Cat::Dwarf)
                                    .map(|b| {
                                        (b.name.to_string(), fmt_dist(b.dist), b.rgb, b.pos())
                                    })
                                    .collect(),
                            ));
                            groups.push((
                                "矮行星",
                                world
                                    .bodies
                                    .iter()
                                    .filter(|b| b.cat == crate::world::Cat::Dwarf)
                                    .map(|b| {
                                        (b.name.to_string(), fmt_dist(b.dist), b.rgb, b.pos())
                                    })
                                    .collect(),
                            ));
                            groups.push((
                                "大卫星",
                                world
                                    .moons
                                    .iter()
                                    .map(|m| {
                                        (m.name.to_string(), fmt_dist(m.a), m.rgb, m.pos())
                                    })
                                    .collect(),
                            ));
                            groups.push((
                                "探测器",
                                world
                                    .probes
                                    .iter()
                                    .map(|p| {
                                        (p.name.to_string(), fmt_dist(p.dist), p.rgb, p.pos())
                                    })
                                    .collect(),
                            ));
                            groups.push((
                                "邻近恒星",
                                world
                                    .stars
                                    .iter()
                                    .filter(|s| !s.far)
                                    .map(|s| {
                                        (
                                            s.name.to_string(),
                                            format!("{} 光年", s.d_ly),
                                            s.rgb,
                                            s.pos(),
                                        )
                                    })
                                    .collect(),
                            ));
                            groups.push((
                                "更远的地标",
                                world
                                    .stars
                                    .iter()
                                    .filter(|s| s.far)
                                    .map(|s| {
                                        (
                                            s.name.to_string(),
                                            format!("{} 光年", s.d_ly),
                                            s.rgb,
                                            s.pos(),
                                        )
                                    })
                                    .collect(),
                            ));

                            for (title, items) in groups {
                                ui.add_space(6.0);
                                ui.label(egui::RichText::new(title).size(11.0).color(SUB));
                                for (name, dist, rgb_c, pos) in items {
                                    let color = Color32::from_rgb(rgb_c[0], rgb_c[1], rgb_c[2]);
                                    ui.horizontal(|ui| {
                                        let (dot, _) =
                                            ui.allocate_exact_size(egui::vec2(10.0, 10.0), Sense::hover());
                                        ui.painter().circle_filled(dot.center(), 4.0, color);
                                        let resp = ui
                                            .selectable_label(
                                                false,
                                                egui::RichText::new(name.as_str()).size(12.0),
                                            )
                                            .on_hover_text(dist.clone());
                                        if resp.clicked() {
                                            focus_clicked = Some(pos);
                                        }
                                        ui.with_layout(
                                            egui::Layout::right_to_left(egui::Align::Center),
                                            |ui| {
                                                ui.label(
                                                    egui::RichText::new(dist.as_str()).size(11.0).color(SUB),
                                                );
                                            },
                                        );
                                    });
                                }
                            }

                            ui.add_space(8.0);
                            ui.label(
                                egui::RichText::new(
                                    "行星方位取 J2000 历元平均要素，轨道按开普勒椭圆绘制；恒星按真实距离沿黄经方向放置，括号内为偏离黄道面的黄纬。所有半径、轨道、距离均为真实值。",
                                )
                                .size(11.0)
                                .color(SUB),
                            );
                        });
                });
            })
            .response
            .rect;
        panel_rects.push(r);

        // 比例尺：等面板布局完成后按控制面板实际顶边定位
        let bar_y = (controls_top - 24.0).max(rect.min.y + 60.0);
        let layer = egui::LayerId::new(egui::Order::Foreground, Id::unique("scale_bar"));
        draw::draw_scale_bar(&ui.ctx().layer_painter(layer), camera, rect, bar_y);

        if let Some(key) = preset_clicked {
            self.apply_preset(&key, rect);
        }
        if let Some(pos) = focus_clicked {
            let right_inset = (rect.max.x - r.min.x) + 8.0;
            self.focus_body(pos, rect, right_inset);
        }
        // 无标题栏全屏：Esc 或「关闭」按钮退出
        if esc || close_clicked {
            ui.ctx().send_viewport_cmd(egui::ViewportCommand::Close);
        }

        // 自测模式：第 30 帧点预设，第 210 帧退出
        if self.selftest.is_some() {
            let (key, n) = {
                let s = self.selftest.as_mut().unwrap();
                s.1 += 1;
                (s.0.clone(), s.1)
            };
            if n == 30 {
                self.apply_preset(&key, rect);
                eprintln!("[selftest] applied preset {key}");
            }
            if n == 210 {
                eprintln!("[selftest] done, exiting");
                ui.ctx().send_viewport_cmd(egui::ViewportCommand::Close);
            }
            ui.ctx().request_repaint();
        }

        if self.scene.light_on || self.camera.flying {
            ui.ctx().request_repaint();
        }
    }
}

fn panel_frame(style: &egui::Style) -> egui::Frame {
    let mut f = egui::Frame::popup(style);
    f.fill = Color32::from_rgba_unmultiplied(14, 18, 28, 228);
    f.stroke = egui::Stroke::new(1.0, Color32::from_rgba_unmultiplied(255, 255, 255, 32));
    f.corner_radius = egui::CornerRadius::same(10);
    f.inner_margin = egui::Margin::same(12);
    f
}
