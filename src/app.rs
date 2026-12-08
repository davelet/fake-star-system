//! 应用外壳：交互（缩放/平移/快捷键）、浮动面板、预设视图、光速演示。

use eframe::egui::{self, Color32, Id, Pos2, Rect, Sense};

use crate::draw::{self, Scene, View};
use crate::world::{LY_AU, World, fmt_dist, fmt_light};

const FG: Color32 = Color32::from_rgb(232, 237, 247);
const SUB: Color32 = Color32::from_rgb(147, 160, 184);
const WARM: Color32 = Color32::from_rgb(255, 210, 122);

/// 列表行：(名称, 距离文本, 配色, 世界坐标 x, y)
type ListItem = (String, String, [u8; 3], f64, f64);
type ListGroup = (&'static str, Vec<ListItem>);

/// 预设视图：(内部 key, 按钮名, 视野半径 AU)
///
/// 这里是唯一的预设清单——按钮、`FAKE_SELFTEST` 自测、测试用例都从它派生，
/// 加一个预设不用再改三处。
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

pub struct SolarApp {
    world: World,
    view: View,
    scene: Scene,
    panel_rects: Vec<Rect>,
    list_open: bool,
    light_speed: f64,
    /// 自测模式：环境变量 `FAKE_SELFTEST=<preset>` 时，按帧序自动点击预设并退出。
    /// 用于在真实 wgpu 渲染链下复现崩溃，不参与正常运行。
    selftest: Option<(String, u32)>,
}

impl SolarApp {
    pub fn new(cc: &eframe::CreationContext<'_>) -> Self {
        cc.egui_ctx.set_visuals(egui::Visuals::dark());
        Self::new_headless()
    }

    /// 不依赖 `eframe::CreationContext` 的构造器，供无头单元测试使用。
    pub fn new_headless() -> Self {
        Self {
            world: World::new(),
            view: View::default(),
            scene: Scene::default(),
            panel_rects: Vec::new(),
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

    pub fn apply_preset(&mut self, key: &str, rect: Rect) {
        if let Some(radius) = preset_radius(key) {
            self.view.fly_to(0.0, 0.0, View::fit_radius(radius, rect));
        }
    }

    /// 暴露视图状态供测试断言。
    #[cfg(test)]
    pub fn view_state(&self) -> View {
        self.view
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
        self.view.note_rect(rect);

        // ---------- 输入 ----------
        let (scroll_y, zoom_delta, hover, drag_delta, press_on_canvas, dt, keys, esc) =
            ui.input(|i| {
                // 只有「按下的那一刻在画布上」才认这次拖动：
                // 在面板上按下再拖出来，不该把画面一起带走。
                let press_on_canvas = i.pointer.any_down()
                    && i.pointer
                        .press_origin()
                        .is_some_and(|p| !self.pointer_over_panel(Some(p)));
                (
                    f64::from(i.smooth_scroll_delta().y),
                    f64::from(i.zoom_delta()),
                    i.pointer.hover_pos(),
                    i.pointer.delta(),
                    press_on_canvas,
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

        let pan = 60.0 / self.view.scale;
        if keys.0 {
            self.view.pan_by(-pan, 0.0);
        }
        if keys.1 {
            self.view.pan_by(pan, 0.0);
        }
        if keys.2 {
            self.view.pan_by(0.0, -pan);
        }
        if keys.3 {
            self.view.pan_by(0.0, pan);
        }
        if keys.4 {
            self.view.zoom_at(1.4, rect.center(), rect);
        }
        if keys.5 {
            self.view.zoom_at(1.0 / 1.4, rect.center(), rect);
        }
        if keys.6 {
            self.apply_preset("inner", rect);
        }

        // 拖动：只看按下时是否落在画布上，拖到面板上方也不中断
        if press_on_canvas {
            let (dx, dy) = (f64::from(drag_delta.x), f64::from(drag_delta.y));
            if dx != 0.0 || dy != 0.0 {
                self.view
                    .pan_by(-dx / self.view.scale, -dy / self.view.scale);
            }
        }
        // 缩放：以光标为锚点，光标在面板上时不缩放
        if let Some(p) = hover
            && !self.pointer_over_panel(hover)
        {
            let f = zoom_delta * (scroll_y * 0.0016).exp();
            if (f - 1.0).abs() > 1e-4 {
                self.view.zoom_at(f, p, rect);
            }
        }

        if self.scene.light_on {
            self.scene.light_t += f64::from(dt) * self.light_speed;
        }
        self.view.smooth(dt);

        // ---------- 画布 ----------
        let painter = ui.painter_at(rect);
        draw::draw_scene(&painter, &self.view, &self.scene, &self.world, rect);
        let _ = ui.interact(rect, ui.scope_id().with("canvas"), Sense::click_and_drag());

        // ---------- 浮动面板 ----------
        let SolarApp {
            world,
            view,
            scene,
            panel_rects,
            list_open,
            light_speed,
            selftest: _,
        } = self;

        panel_rects.clear();
        let mut preset_clicked: Option<String> = None;
        let mut focus_clicked: Option<(f64, f64)> = None;
        let mut close_clicked = false;
        let ro = draw::readout(view, rect);
        let ctx = ui.ctx().clone();

        // 左上：读数
        let r = egui::Area::new(Id::unique("readout"))
            .fixed_pos(Pos2::new(rect.min.x + 14.0, rect.min.y + 14.0))
            .movable(false)
            .show(&ctx, |ui| {
                panel_frame(ui.style()).show(ui, |ui| {
                    // min+max 同值 = 定宽。否则 ui.horizontal 的 right_to_left 行
                    // 会撑满 Area 默认宽度（egui default_area_size 600px）。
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
            .fixed_pos(Pos2::new(rect.min.x + 14.0, rect.max.y - 180.0))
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
                            (&mut scene.show_orbits, "轨道"),
                            (&mut scene.show_labels, "标签"),
                            (&mut scene.show_moons, "卫星"),
                            (&mut scene.true_size, "真实大小"),
                        ] {
                            if ui
                                .selectable_label(*on, egui::RichText::new(label).size(12.0))
                                .clicked()
                            {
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
                    });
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
                    // 定宽 232：auto_shrink([false, true]) 的 ScrollArea 会占满
                    // ui 可用宽度（Area 默认 600px），必须显式封顶。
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
                        .max_height((rect.height() - 130.0).max(200.0))
                        .auto_shrink([false, true])
                        .show(ui, |ui| {
                            let mut groups: Vec<ListGroup> = Vec::new();

                            groups.push((
                                "太阳与行星",
                                world
                                    .bodies
                                    .iter()
                                    .filter(|b| b.cat != crate::world::Cat::Dwarf)
                                    .map(|b| (b.name.to_string(), fmt_dist(b.dist), b.rgb, b.x, b.y))
                                    .collect(),
                            ));
                            groups.push((
                                "矮行星",
                                world
                                    .bodies
                                    .iter()
                                    .filter(|b| b.cat == crate::world::Cat::Dwarf)
                                    .map(|b| (b.name.to_string(), fmt_dist(b.dist), b.rgb, b.x, b.y))
                                    .collect(),
                            ));
                            groups.push((
                                "大卫星",
                                world
                                    .moons
                                    .iter()
                                    // 卫星列表显示到母星的距离（月球 → 384,4xx km），
                                    // 不是日心距——后者每颗都写着「1 AU」，没有信息量
                                    .map(|m| (m.name.to_string(), fmt_dist(m.a), m.rgb, m.x, m.y))
                                    .collect(),
                            ));
                            groups.push((
                                "探测器",
                                world
                                    .probes
                                    .iter()
                                    .map(|p| {
                                        (p.name.to_string(), fmt_dist(p.dist), p.rgb, p.x, p.y)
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
                                            s.x,
                                            s.y,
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
                                            s.x,
                                            s.y,
                                        )
                                    })
                                    .collect(),
                            ));

                            for (title, items) in groups {
                                ui.add_space(6.0);
                                ui.label(egui::RichText::new(title).size(11.0).color(SUB));
                                for (name, dist, rgb, x, y) in items {
                                    let color = Color32::from_rgb(rgb[0], rgb[1], rgb[2]);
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
                                            focus_clicked = Some((x, y));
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
                                    "行星方位取 J2000 历元平均黄经，轨道按正圆绘制；恒星按真实距离沿黄经方向放置，括号内为偏离黄道面的黄纬。所有半径、轨道、距离均为真实值。",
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

        // 比例尺：等面板布局完成后按控制面板实际顶边定位，画在面板上方，
        // 不再用 rect.max.y - 96 的固定值（那个位置永远落在控制面板矩形内）。
        // 用前景图层绘制，保证不被任何浮动面板遮住。
        let bar_y = (controls_top - 24.0).max(rect.min.y + 60.0);
        let layer = egui::LayerId::new(egui::Order::Foreground, Id::unique("scale_bar"));
        draw::draw_scale_bar(&ui.ctx().layer_painter(layer), view, rect, bar_y);

        if let Some(key) = preset_clicked {
            self.apply_preset(&key, rect);
        }
        if let Some((x, y)) = focus_clicked {
            // 右侧列表占掉的宽度要传进去，否则点中的天体正好落在面板底下
            let right_inset = (rect.max.x - r.min.x) + 8.0;
            self.view.focus_body(x, y, rect, right_inset);
        }
        // 无标题栏全屏：Esc 或「关闭」按钮退出
        if esc || close_clicked {
            ui.ctx().send_viewport_cmd(egui::ViewportCommand::Close);
        }

        // 自测模式：第 30 帧点预设，第 210 帧退出。整个过程走真实 wgpu 渲染链。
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

        if self.scene.light_on || (self.view.scale - self.view.target_scale).abs() > 1e-9 {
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
