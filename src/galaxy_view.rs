//! 「银河四季」演示界面：黄道面 / 银道面的姿态 + 一年四季的银河夜空。
//!
//! 复用主画布之外的一整套自绘：左侧是两平面姿态的三维示意图（银道面、
//! 倾斜 60.19° 的地球轨道面、四个季节的地球位置），右侧是从上海仰望的
//! 全天盘面（银河带、银心、黄道、地平圈、方位），下面一排是四季缩略对比。
//!
//! 与主界面的关系：`SolarApp` 只在 `open` 为真时调用 [`GalaxyView::ui`]，
//! 画在 `Order::Foreground` 的浮动区里，盖住整个画布；所有数据都来自
//! [`crate::galactic`] 的纯数学层，本模块只做几何与配色。

use eframe::egui::{
    self, Align2, Color32, CursorIcon, FontId, Id, Pos2, Rect, Sense, Shape, Stroke, StrokeKind,
    Vec2,
};

use crate::galactic::{self, Horizon, SEASONS, Sky};

/* ============================ 配色 ============================ */

const BG: Color32 = Color32::from_rgb(6, 9, 16);
const CARD: Color32 = Color32::from_rgb(13, 17, 27);
const LINE: Color32 = Color32::from_rgba_premultiplied(38, 46, 64, 90);
const FG: Color32 = Color32::from_rgb(232, 237, 247);
const SUB: Color32 = Color32::from_rgb(147, 160, 184);
const WARM: Color32 = Color32::from_rgb(255, 210, 122);
/// 银道面 / 银河带的基色（冷蓝白）
const GAL: Color32 = Color32::from_rgb(150, 178, 238);
/// 黄道 / 太阳的基色（暖黄）
const ECL: Color32 = Color32::from_rgb(255, 196, 120);
/// 地球的基色
const EARTH: Color32 = Color32::from_rgb(120, 200, 235);

/// 播放速度范围（单位：演示日/秒）：最慢 5 秒一天，最快一秒五天
const SPEED_MIN: f64 = 0.2;
const SPEED_MAX: f64 = 5.0;
/// 默认一秒一天（一年约 6 分钟）
const SPEED_DEFAULT: f64 = 1.0;

/// 一年的天数（演示年份 2026 非闰年）
const YEAR_DAYS: f64 = 365.0;

/// 太阳在银河里上下振荡的振幅（pc，实际约 70–100 pc）与周期（百万年）
const SUN_OSC_AMP_PC: f64 = 80.0;
const SUN_OSC_PERIOD_MYR: f64 = 65.0;

/// 现在往回推到上一次穿过银道面的时间（百万年）：
/// 取 z(0) = +20.8 pc 且太阳正在向北远离银盘，与「上次穿盘约 200–300 万年前」一致。
fn last_disk_crossing_myr() -> f64 {
    SUN_OSC_PERIOD_MYR * (galactic::SUN_Z_PC / SUN_OSC_AMP_PC).asin() / std::f64::consts::TAU
}

/// 距今 t（百万年，负数为过去）太阳系高出银道面的高度（pc）
fn sun_z_pc(t_myr: f64) -> f64 {
    let phase = std::f64::consts::TAU * (t_myr + last_disk_crossing_myr()) / SUN_OSC_PERIOD_MYR;
    SUN_OSC_AMP_PC * phase.sin()
}

/// 速度滑块走对数刻度：1 天/秒正好在中间，慢端 5 秒/天与快端 5 天/秒对称好调。
fn speed_to_slider(speed: f64) -> f64 {
    speed.clamp(SPEED_MIN, SPEED_MAX).log10()
}

fn speed_from_slider(v: f64) -> f64 {
    let lo = speed_to_slider(SPEED_MIN);
    let hi = speed_to_slider(SPEED_MAX);
    (10_f64.powf(v.clamp(lo, hi)) * 100.0).round() / 100.0
}

/// 慢速用「X 秒/天」、快速用「X 天/秒」显示，避免 0.2 天/秒这种别扭读数
fn speed_label(speed: f64) -> String {
    if speed >= 1.0 {
        format!("{} 天/秒", (speed * 100.0).round() / 100.0)
    } else {
        format!("{} 秒/天", (1.0 / speed * 100.0).round() / 100.0)
    }
}

fn year_duration_label(speed: f64) -> String {
    let secs = YEAR_DAYS / speed;
    if secs >= 120.0 {
        format!("约 {:.0} 分钟走完一年", secs / 60.0)
    } else {
        format!("约 {:.0} 秒走完一年", secs)
    }
}

/* ============================ 状态 ============================ */

/// 演示面板的全部可变状态。默认收起，按 F2 或点控制面板的按钮打开。
pub struct GalaxyView {
    /// 是否展开
    pub open: bool,
    /// 当天是第几天（1..=365，可带小数）
    day: f64,
    /// 当地钟表时（18..=30，>24 表示次日凌晨）
    hour: f64,
    /// 正在播放一年
    playing: bool,
    /// 播放速度：每秒走多少演示日（由底部「速度」滑块调节）
    speed: f64,
    /// 银河带的星尘（固定种子，只生成一次）
    dust: Vec<Dust>,
}

/// 银河带里的一颗装饰星尘：银经 / 银纬 / 亮度 / 半径
struct Dust {
    l: f64,
    b: f64,
    a: u8,
    r: f32,
}

impl Default for GalaxyView {
    fn default() -> Self {
        Self {
            open: false,
            day: 172.0,
            hour: 21.0,
            playing: false,
            speed: SPEED_DEFAULT,
            dust: dust_field(),
        }
    }
}

impl GalaxyView {
    pub fn new() -> Self {
        Self::default()
    }

    /// 开关面板（F2 / 按钮）
    pub fn toggle(&mut self) {
        self.open = !self.open;
        if !self.open {
            self.playing = false;
        }
    }

    /// 当前第几天（测试与外部读取用）
    pub fn day(&self) -> f64 {
        self.day
    }

    /// 设定第几天（钳到 1..=365）
    pub fn set_day(&mut self, day: f64) {
        self.day = day.clamp(1.0, YEAR_DAYS);
    }

    /// 当前当地时刻（18..=30）
    pub fn hour(&self) -> f64 {
        self.hour
    }

    pub fn set_hour(&mut self, hour: f64) {
        self.hour = hour.clamp(18.0, 30.0);
    }

    pub fn playing(&self) -> bool {
        self.playing
    }

    pub fn set_playing(&mut self, playing: bool) {
        self.playing = playing;
    }

    /// 当前播放速度（演示日/秒）
    pub fn speed(&self) -> f64 {
        self.speed
    }

    /// 设定播放速度，钳到 `SPEED_MIN..=SPEED_MAX`
    pub fn set_speed(&mut self, speed: f64) {
        self.speed = speed.clamp(SPEED_MIN, SPEED_MAX);
    }

    /// 按帧时与当前速度推进播放，到年底回卷。
    fn advance(&mut self, dt: f64) {
        if !self.playing {
            return;
        }
        self.day += dt.clamp(0.0, 0.25) * self.speed;
        while self.day > YEAR_DAYS {
            self.day -= YEAR_DAYS;
        }
        self.day = self.day.max(1.0);
    }

    /* ---------------------------- 主入口 ---------------------------- */

    /// 画出整个演示面板，返回它占用的矩形（供主界面登记为「面板区」，
    /// 避免指针落在上面时还去命中底下的天体）。
    pub fn ui(&mut self, ui: &mut egui::Ui, rect: Rect) -> Rect {
        let ctx = ui.ctx().clone();
        self.advance(f64::from(ui.input(|i| i.stable_dt)));

        egui::Area::new(Id::unique("galaxy_demo"))
            .fixed_pos(rect.min)
            .order(egui::Order::Foreground)
            .show(&ctx, |ui| {
                ui.set_min_size(rect.size());
                self.paint(ui, rect);
            });

        if self.playing {
            ctx.request_repaint();
        }
        rect
    }

    /// 面板主体：分栏、图、控件。拆出来只为了让 [`Self::ui`] 保持干净。
    fn paint(&mut self, ui: &mut egui::Ui, rect: Rect) {
        let p = ui.painter().clone();
        p.rect_filled(rect, 0.0, BG);

        let pad = 22.0_f32;
        let area = rect.shrink(pad);
        if area.width() < 640.0 || area.height() < 420.0 {
            // 窗口被压得太小：只留一句提示，不去画挤成一团的图
            p.text(
                area.center(),
                Align2::CENTER_CENTER,
                "窗口太小：把窗口拉大一些（至少 700 × 480）",
                FontId::proportional(14.0),
                SUB,
            );
            return;
        }

        let header = Rect::from_min_size(area.min, Vec2::new(area.width(), 44.0));
        let footer_h = 100.0;
        let footer = Rect::from_min_max(Pos2::new(area.min.x, area.max.y - footer_h), area.max);
        let body = Rect::from_min_max(
            Pos2::new(area.min.x, header.max.y + 6.0),
            Pos2::new(area.max.x, footer.min.y - 10.0),
        );

        // ⑤ 太阳系穿盘示意：空间够时在主体底部占一条通栏，太小则让位给原有四块
        let band_h = if body.width() >= 760.0 && body.height() >= 400.0 {
            (body.height() * 0.27).clamp(124.0, 175.0)
        } else {
            0.0
        };
        let main = Rect::from_min_max(
            body.min,
            Pos2::new(
                body.max.x,
                body.max.y - band_h - if band_h > 0.0 { 10.0 } else { 0.0 },
            ),
        );
        let left_w = (main.width() * 0.43).clamp(320.0, 620.0);
        let left = Rect::from_min_size(main.min, Vec2::new(left_w, main.height()));
        let right = Rect::from_min_max(Pos2::new(left.max.x + 20.0, main.min.y), main.max);

        self.header(ui, &p, header);
        self.footer(ui, &p, footer);
        self.left_panel(&p, left);
        self.right_panel(ui, &p, right);
        if band_h > 0.0 {
            self.galactic_motion_panel(
                &p,
                Rect::from_min_max(Pos2::new(body.min.x, main.max.y + 10.0), body.max),
            );
        }
    }

    /* ---------------------------- 顶部 ---------------------------- */

    fn header(&mut self, ui: &mut egui::Ui, p: &egui::Painter, rect: Rect) {
        p.text(
            rect.left_top(),
            Align2::LEFT_TOP,
            "银河四季",
            FontId::proportional(22.0),
            FG,
        );
        p.text(
            rect.left_top() + Vec2::new(104.0, 6.0),
            Align2::LEFT_TOP,
            format!(
                "黄道面与银道面夹角 {:.2}° · 上海（{:.1}°N）· {} 年",
                galactic::PLANE_ANGLE_DEG,
                galactic::OBS_LAT_DEG,
                galactic::DEMO_YEAR
            ),
            FontId::proportional(12.5),
            SUB,
        );
        let btn = Rect::from_min_size(
            Pos2::new(rect.max.x - 92.0, rect.min.y + 2.0),
            Vec2::new(92.0, 26.0),
        );
        if ui
            .put(
                btn,
                egui::Button::new(egui::RichText::new("关闭").size(13.0)),
            )
            .on_hover_text("Esc / F2 也可以关闭")
            .clicked()
        {
            self.open = false;
            self.playing = false;
        }
        p.line_segment(
            [
                Pos2::new(rect.min.x, rect.max.y + 4.0),
                Pos2::new(rect.max.x, rect.max.y + 4.0),
            ],
            Stroke::new(1.0, LINE),
        );
    }

    /* ---------------------------- 底部控件 ---------------------------- */

    fn footer(&mut self, ui: &mut egui::Ui, p: &egui::Painter, rect: Rect) {
        let mut x = rect.min.x;
        let row = Rect::from_min_size(rect.min, Vec2::new(rect.width(), 28.0));
        for season in SEASONS.iter() {
            let r = Rect::from_min_size(Pos2::new(x, row.min.y), Vec2::new(66.0, 26.0));
            let active = (self.day - season.doy).abs() < 0.6;
            let resp = ui.put(
                r,
                egui::Button::new(egui::RichText::new(season.name).size(12.5)),
            );
            if resp
                .on_hover_text(format!("{}（第 {} 天）", season.date, season.doy as u32))
                .clicked()
            {
                self.day = season.doy;
                self.playing = false;
            }
            // 选中态：按钮下方一条暖色短线
            if active {
                p.line_segment(
                    [
                        Pos2::new(r.min.x + 6.0, r.max.y + 3.0),
                        Pos2::new(r.max.x - 6.0, r.max.y + 3.0),
                    ],
                    Stroke::new(2.0, WARM),
                );
            }
            x += 72.0;
        }

        // 播放 / 暂停
        let play = Rect::from_min_size(Pos2::new(x + 10.0, row.min.y), Vec2::new(96.0, 26.0));
        let label = if self.playing {
            "暂停"
        } else {
            "播放一年"
        };
        if ui
            .put(
                play,
                egui::Button::new(egui::RichText::new(label).size(12.5)),
            )
            .on_hover_text(format!(
                "按下面的速度自动走完一整年（{}，{}）",
                speed_label(self.speed),
                year_duration_label(self.speed)
            ))
            .clicked()
        {
            self.playing = !self.playing;
        }
        x = play.max.x + 10.0;
        let reset = Rect::from_min_size(Pos2::new(x, row.min.y), Vec2::new(78.0, 26.0));
        if ui
            .put(
                reset,
                egui::Button::new(egui::RichText::new("回到今天").size(12.5)),
            )
            .on_hover_text("回到真实日历的今天（时刻固定 21:00，便于四季对比）")
            .clicked()
        {
            self.day = galactic::demo_doy_from_unix(crate::world::now_unix_s());
            self.hour = 21.0;
            self.playing = false;
        }

        // 第二行：日期 / 时刻滑块
        let y = rect.min.y + 34.0;
        let (m, d) = galactic::month_day_of_year(galactic::DEMO_YEAR, self.day.round() as u32);
        p.text(
            Pos2::new(rect.min.x, y + 3.0),
            Align2::LEFT_TOP,
            "日期",
            FontId::proportional(12.0),
            SUB,
        );
        let date_slider =
            Rect::from_min_size(Pos2::new(rect.min.x + 40.0, y), Vec2::new(250.0, 22.0));
        ui.put(
            date_slider,
            egui::Slider::new(&mut self.day, 1.0..=YEAR_DAYS).show_value(false),
        );
        p.text(
            Pos2::new(date_slider.max.x + 10.0, y + 2.0),
            Align2::LEFT_TOP,
            format!("{m} 月 {d} 日"),
            FontId::proportional(12.5),
            FG,
        );

        let hour_x = date_slider.max.x + 92.0;
        p.text(
            Pos2::new(hour_x, y + 3.0),
            Align2::LEFT_TOP,
            "时刻",
            FontId::proportional(12.0),
            SUB,
        );
        let hour_slider = Rect::from_min_size(Pos2::new(hour_x + 40.0, y), Vec2::new(180.0, 22.0));
        ui.put(
            hour_slider,
            egui::Slider::new(&mut self.hour, 18.0..=30.0).show_value(false),
        );
        let hh = (self.hour.round() as i32) % 24;
        p.text(
            Pos2::new(hour_slider.max.x + 10.0, y + 2.0),
            Align2::LEFT_TOP,
            format!("{hh}:00"),
            FontId::proportional(12.5),
            FG,
        );
        if self.hour > 24.5 {
            p.text(
                Pos2::new(hour_slider.max.x + 52.0, y + 3.0),
                Align2::LEFT_TOP,
                "（次日）",
                FontId::proportional(11.0),
                SUB,
            );
        }

        // 第三行：播放速度拖动条
        let y = rect.min.y + 68.0;
        p.text(
            Pos2::new(rect.min.x, y + 3.0),
            Align2::LEFT_TOP,
            "速度",
            FontId::proportional(12.0),
            SUB,
        );
        let speed_slider =
            Rect::from_min_size(Pos2::new(rect.min.x + 40.0, y), Vec2::new(250.0, 22.0));
        let mut speed_log = speed_to_slider(self.speed);
        ui.put(
            speed_slider,
            egui::Slider::new(
                &mut speed_log,
                speed_to_slider(SPEED_MIN)..=speed_to_slider(SPEED_MAX),
            )
            .show_value(false),
        );
        self.speed = speed_from_slider(speed_log);
        p.text(
            Pos2::new(speed_slider.max.x + 10.0, y + 2.0),
            Align2::LEFT_TOP,
            format!(
                "{} · {}",
                speed_label(self.speed),
                year_duration_label(self.speed)
            ),
            FontId::proportional(12.5),
            FG,
        );
        if rect.width() > 760.0 {
            p.text(
                Pos2::new(speed_slider.max.x + 230.0, y + 3.0),
                Align2::LEFT_TOP,
                "最慢 5 秒/天 · 最快 5 天/秒",
                FontId::proportional(11.0),
                SUB,
            );
        }
    }

    /* ---------------------------- 左：姿态图 ---------------------------- */

    fn left_panel(&mut self, p: &egui::Painter, rect: Rect) {
        p.text(
            rect.left_top(),
            Align2::LEFT_TOP,
            "① 两个平面的姿态",
            FontId::proportional(14.0),
            FG,
        );
        p.text(
            rect.left_top() + Vec2::new(140.0, 2.0),
            Align2::LEFT_TOP,
            "示意，角度真实、长度不按比例",
            FontId::proportional(11.0),
            SUB,
        );

        // 给 ①、读数、② 各留够下界，主体变矮时也不会把 ② 挤没
        let avail = rect.height() - 22.0 - 98.0;
        let fig_h = (avail * 0.56).clamp(130.0, (avail - 76.0).max(130.0));
        let fig = Rect::from_min_max(
            Pos2::new(rect.min.x, rect.min.y + 22.0),
            Pos2::new(rect.max.x, rect.min.y + 22.0 + fig_h),
        );
        let lon_sun = self.sun_lon();
        self.draw_planes(p, fig, lon_sun);

        // 读数
        let b = galactic::sun_gal_lat(lon_sun);
        let z_au = -b.to_radians().sin();
        let read = Rect::from_min_max(
            Pos2::new(rect.min.x, fig.max.y + 2.0),
            Pos2::new(rect.max.x, fig.max.y + 96.0),
        );
        self.readouts(p, read, lon_sun, b, z_au);

        // 太阳银纬的一年
        let track = Rect::from_min_max(Pos2::new(rect.min.x, read.max.y + 2.0), rect.max);
        self.latitude_track(p, track, lon_sun);
    }

    /// 三维示意：银道面（过太阳）、倾斜 60.19° 的地球轨道面、地球、交线。
    fn draw_planes(&self, p: &egui::Painter, rect: Rect, lon_sun: f64) {
        let elev = 24.0_f64.to_radians();
        let center = Pos2::new(rect.center().x, rect.center().y + 6.0);
        let scale = (rect.width() * 0.30).min(rect.height() * 0.62);
        let project = |v: [f64; 3]| -> Pos2 {
            let sx = v[0];
            let sy = v[1] * elev.sin() + v[2] * elev.cos();
            Pos2::new(
                center.x + (sx as f32) * scale,
                center.y - (sy as f32) * scale,
            )
        };

        // 银道面：填充椭圆 + 三圈网格。半径 1.45 只是画面尺寸，不是真实距离。
        let ring = |r: f64| -> Vec<Pos2> {
            (0..=120)
                .map(|i| {
                    let t = f64::from(i) / 120.0 * std::f64::consts::TAU;
                    project([r * t.cos(), r * t.sin(), 0.0])
                })
                .collect()
        };
        p.add(Shape::convex_polygon(
            ring(1.45),
            Color32::from_rgba_unmultiplied(40, 62, 120, 46),
            Stroke::new(1.0, Color32::from_rgba_unmultiplied(90, 120, 200, 120)),
        ));
        for r in [0.55, 1.0, 1.45] {
            p.add(Shape::closed_line(
                ring(r),
                Stroke::new(1.0, Color32::from_rgba_unmultiplied(90, 120, 200, 55)),
            ));
        }

        // 地球轨道面：黄道圆，倾斜 60.19°
        let orbit: Vec<Pos2> = (0..=180)
            .map(|i| {
                let lon = f64::from(i) / 180.0 * 360.0;
                project(galactic::ecl_to_gal_vec(lon, 0.0))
            })
            .collect();
        p.add(Shape::convex_polygon(
            orbit.clone(),
            Color32::from_rgba_unmultiplied(255, 200, 120, 16),
            Stroke::NONE,
        ));
        p.add(Shape::closed_line(orbit, Stroke::new(1.6, ECL)));

        // 交线（两平面的交线，也就是太阳银纬的零点）
        let n1 = project(galactic::ecl_to_gal_vec(90.0, 0.0));
        let n2 = project(galactic::ecl_to_gal_vec(270.0, 0.0));
        p.extend(Shape::dashed_line(
            &[n1, n2],
            Stroke::new(1.2, Color32::from_rgba_unmultiplied(200, 220, 255, 140)),
            6.0,
            5.0,
        ));
        for n in [n1, n2] {
            p.circle_stroke(n, 3.5, Stroke::new(1.4, GAL));
        }

        // 北银极方向：按比例投影会跑到画布外，这里把箭头顶端夹进画布。
        // 图偏矮/偏窄时，中心锚点减边距可能小于顶/左边锚点，先把上下界排序，
        // 否则 clamp 收到 min > max 会直接 panic（v1.0.0 wasm 短窗口实跑）。
        let mut pole = project([0.0, 0.0, 1.55]);
        let x_lo = rect.min.x + 40.0;
        let x_hi = rect.max.x - 60.0;
        pole.x = pole.x.clamp(x_lo.min(x_hi), x_lo.max(x_hi));
        let y_lo = rect.min.y + 30.0;
        let y_hi = center.y - 60.0;
        pole.y = pole.y.clamp(y_lo.min(y_hi), y_lo.max(y_hi));
        p.extend(Shape::dashed_line(
            &[center, pole],
            Stroke::new(1.0, Color32::from_rgba_unmultiplied(150, 180, 240, 110)),
            4.0,
            4.0,
        ));
        p.text(
            pole + Vec2::new(4.0, -6.0),
            Align2::LEFT_BOTTOM,
            "北银极",
            FontId::proportional(10.5),
            SUB,
        );

        // 太阳
        p.circle_filled(center, 6.5, WARM);
        p.circle_filled(center, 2.5, Color32::from_rgb(255, 245, 210));
        p.text(
            center + Vec2::new(9.0, 6.0),
            Align2::LEFT_TOP,
            "太阳",
            FontId::proportional(11.5),
            WARM,
        );

        // 地球：黄经 = 太阳黄经 + 180°
        let earth_v = galactic::ecl_to_gal_vec(lon_sun + 180.0, 0.0);
        let earth = project(earth_v);
        let feet = project([earth_v[0], earth_v[1], 0.0]);
        p.line_segment(
            [earth, feet],
            Stroke::new(1.0, Color32::from_rgba_unmultiplied(120, 200, 235, 130)),
        );
        p.circle_filled(
            feet,
            2.0,
            Color32::from_rgba_unmultiplied(120, 200, 235, 120),
        );
        p.circle_filled(earth, 5.0, EARTH);
        // 地球正好落在某个节气刻痕上时，把节气名并进地球标签，避免两行字叠加
        let on_season = SEASONS
            .iter()
            .find(|s| {
                let lon =
                    galactic::sun_ecl_lon(galactic::jd_of_day_of_year(galactic::DEMO_YEAR, s.doy));
                (project(galactic::ecl_to_gal_vec(lon + 180.0, 0.0)) - earth).length() < 12.0
            })
            .map(|s| s.name);
        let earth_label = match on_season {
            Some(name) => format!("地球 · {name}"),
            None => "地球".to_owned(),
        };
        // 标签朝画布外侧放，避免和节气刻痕的文字叠在一起
        let outward = if earth.x >= center.x { 1.0 } else { -1.0 };
        p.text(
            earth + Vec2::new(8.0 * outward, -4.0),
            if outward > 0.0 {
                Align2::LEFT_BOTTOM
            } else {
                Align2::RIGHT_BOTTOM
            },
            earth_label,
            FontId::proportional(11.5),
            EARTH,
        );

        // 四季位置的小刻痕
        for s in SEASONS.iter() {
            let lon =
                galactic::sun_ecl_lon(galactic::jd_of_day_of_year(galactic::DEMO_YEAR, s.doy));
            let v = galactic::ecl_to_gal_vec(lon + 180.0, 0.0);
            let pos = project(v);
            p.circle_filled(
                pos,
                2.0,
                Color32::from_rgba_unmultiplied(200, 210, 230, 120),
            );
            // 地球正好压在这个节气上时，只留「地球」一个标签，别叠两层字
            if (pos - earth).length() < 12.0 {
                continue;
            }
            let out = (pos - center).normalized() * 16.0;
            p.text(
                pos + out,
                Align2::CENTER_CENTER,
                s.name,
                FontId::proportional(10.0),
                SUB,
            );
        }

        // 夹角标注：轨道最高点与银道面之间的竖线
        let top = galactic::ecl_to_gal_vec(180.0, 0.0);
        let top_px = project(top);
        let top_feet = project([top[0], top[1], 0.0]);
        p.line_segment(
            [top_px, top_feet],
            Stroke::new(1.0, Color32::from_rgba_unmultiplied(255, 200, 120, 90)),
        );
        p.text(
            Pos2::new(top_px.x + 6.0, (top_px.y + top_feet.y) * 0.5),
            Align2::LEFT_CENTER,
            format!("{:.2}°", galactic::PLANE_ANGLE_DEG),
            FontId::proportional(12.5),
            ECL,
        );

        // 面名
        p.text(
            Pos2::new(rect.min.x + 4.0, rect.max.y - 30.0),
            Align2::LEFT_BOTTOM,
            "银道面（过太阳）",
            FontId::proportional(11.5),
            GAL,
        );
        p.text(
            Pos2::new(rect.min.x + 4.0, rect.max.y - 12.0),
            Align2::LEFT_BOTTOM,
            "黄道面 = 地球轨道面",
            FontId::proportional(11.5),
            ECL,
        );
        p.text(
            Pos2::new(rect.max.x - 4.0, rect.max.y - 12.0),
            Align2::RIGHT_BOTTOM,
            "虚线 = 两面交线",
            FontId::proportional(11.0),
            SUB,
        );
    }

    /// 姿态图下面的四行读数
    fn readouts(&self, p: &egui::Painter, rect: Rect, lon_sun: f64, b: f64, z_au: f64) {
        let row = |i: usize| rect.min.y + i as f32 * 21.0;
        let season = galactic::season_index(lon_sun);
        p.text(
            Pos2::new(rect.min.x, row(0)),
            Align2::LEFT_TOP,
            format!(
                "太阳黄经 λ = {lon_sun:.1}°（{} 附近）",
                SEASONS[season].name
            ),
            FontId::proportional(12.0),
            FG,
        );
        p.text(
            Pos2::new(rect.min.x + 250.0, row(0)),
            Align2::LEFT_TOP,
            format!("太阳银纬 b = {b:+.2}°"),
            FontId::proportional(12.0),
            if b.abs() < 0.5 { WARM } else { GAL },
        );
        p.text(
            Pos2::new(rect.min.x, row(1)),
            Align2::LEFT_TOP,
            format!("地球偏离「过太阳的银道面」的高度 z = {z_au:+.3} AU（以北为正）"),
            FontId::proportional(12.0),
            FG,
        );
        p.text(
            Pos2::new(rect.min.x, row(2)),
            Align2::LEFT_TOP,
            format!(
                "太阳系整体还高出银道面 {:.1} pc（≈ {:.0} 万 AU），图中 ±1 AU 的摆动只有它的 {:.0} 万分之一",
                galactic::SUN_Z_PC,
                galactic::SUN_Z_PC * galactic::AU_PER_PC / 1e4,
                galactic::SUN_Z_PC * galactic::AU_PER_PC / 1e4
            ),
            FontId::proportional(11.0),
            SUB,
        );
        p.text(
            Pos2::new(rect.min.x, row(3)),
            Align2::LEFT_TOP,
            "所以真正「穿越银道面」的是从地球看太阳的方向（太阳银纬过零），地球本身始终在银道面以北。",
            FontId::proportional(11.0),
            SUB,
        );
    }

    /// 太阳银纬随日期变化的曲线：两次过零 = 两次「穿过银道面」
    fn latitude_track(&self, p: &egui::Painter, rect: Rect, lon_sun: f64) {
        p.text(
            rect.left_top(),
            Align2::LEFT_TOP,
            "② 太阳银纬的一年",
            FontId::proportional(13.0),
            FG,
        );
        p.text(
            rect.left_top() + Vec2::new(150.0, 1.0),
            Align2::LEFT_TOP,
            "过零两次 = 从地球看太阳两次穿过银道面",
            FontId::proportional(11.0),
            SUB,
        );
        let plot = Rect::from_min_max(
            Pos2::new(rect.min.x + 34.0, rect.min.y + 22.0),
            Pos2::new(rect.max.x - 8.0, rect.max.y - 16.0),
        );
        if plot.width() < 80.0 || plot.height() < 40.0 {
            return;
        }
        p.rect_filled(plot, 4.0, CARD);
        p.rect_stroke(plot, 4.0, Stroke::new(1.0, LINE), StrokeKind::Inside);

        let x_of = |day: f64| plot.min.x + (day / YEAR_DAYS) as f32 * plot.width();
        let y_of = |b: f64| {
            let t = (b / galactic::PLANE_ANGLE_DEG) as f32; // -1..1
            plot.center().y - t * plot.height() * 0.42
        };

        // 零线（银道面）
        let zero_y = y_of(0.0);
        p.extend(Shape::dashed_line(
            &[Pos2::new(plot.min.x, zero_y), Pos2::new(plot.max.x, zero_y)],
            Stroke::new(1.0, Color32::from_rgba_unmultiplied(150, 178, 238, 120)),
            5.0,
            5.0,
        ));
        p.text(
            Pos2::new(plot.min.x + 4.0, zero_y - 2.0),
            Align2::LEFT_BOTTOM,
            "银道面 b = 0°",
            FontId::proportional(9.5),
            SUB,
        );

        // 曲线
        let pts: Vec<Pos2> = (0..=180)
            .map(|i| {
                let day = 1.0 + f64::from(i) / 180.0 * (YEAR_DAYS - 1.0);
                let lon =
                    galactic::sun_ecl_lon(galactic::jd_of_day_of_year(galactic::DEMO_YEAR, day));
                Pos2::new(x_of(day), y_of(galactic::sun_gal_lat(lon)))
            })
            .collect();
        p.add(Shape::line(pts, Stroke::new(1.8, GAL)));

        // 12 个月刻度：按真实月长定位（2026 非闰年）
        const MONTH_LEN: [u32; 12] = [31, 28, 31, 30, 31, 30, 31, 31, 30, 31, 30, 31];
        let mut start = 1.0_f64;
        for (i, len) in MONTH_LEN.iter().enumerate() {
            let mid = start + f64::from(*len) / 2.0;
            p.text(
                Pos2::new(x_of(mid), plot.max.y + 1.0),
                Align2::CENTER_TOP,
                format!("{}", i + 1),
                FontId::proportional(9.0),
                SUB,
            );
            start += f64::from(*len);
        }

        // 今天的位置
        let b_now = galactic::sun_gal_lat(lon_sun);
        let cur = Pos2::new(x_of(self.day), y_of(b_now));
        p.line_segment(
            [Pos2::new(cur.x, plot.min.y), Pos2::new(cur.x, plot.max.y)],
            Stroke::new(1.0, Color32::from_rgba_unmultiplied(255, 210, 122, 90)),
        );
        p.circle_filled(cur, 3.4, WARM);

        // 两个交点（黄经 90° / 270°）——必须用真实过零日，不能用 lon/360×365。
        // 后者会把标记甩到 4 月 / 10 月，离夏至 / 冬至的真过零差出两个季节。
        for day in galactic::sun_node_days(galactic::DEMO_YEAR) {
            let x = x_of(day);
            p.circle_stroke(
                Pos2::new(x, zero_y),
                4.0,
                Stroke::new(1.4, Color32::from_rgb(255, 240, 200)),
            );
        }

        p.text(
            Pos2::new(plot.max.x - 10.0, plot.min.y + 4.0),
            Align2::RIGHT_TOP,
            format!("{b_now:+.1}°"),
            FontId::proportional(11.5),
            WARM,
        );
    }

    /* ---------------------------- ⑤ 太阳系在银河里 ---------------------------- */

    /// 一条通栏：左侧侧视「太阳上下穿越银盘」，右侧俯视「绕银心公转」。
    fn galactic_motion_panel(&self, p: &egui::Painter, rect: Rect) {
        p.text(
            rect.left_top(),
            Align2::LEFT_TOP,
            "⑤ 太阳系在银河里怎么动（穿越银盘）",
            FontId::proportional(13.5),
            FG,
        );
        p.text(
            rect.left_top() + Vec2::new(296.0, 1.0),
            Align2::LEFT_TOP,
            "纵深大幅夸张 · 与一年内「太阳视方向」过银道面不是同一回事",
            FontId::proportional(10.5),
            SUB,
        );

        let inset_w = 266.0;
        let chart = Rect::from_min_max(
            Pos2::new(rect.min.x + 44.0, rect.min.y + 22.0),
            Pos2::new(rect.max.x - inset_w - 12.0, rect.max.y - 16.0),
        );
        let inset = Rect::from_min_max(
            Pos2::new(chart.max.x + 12.0, rect.min.y + 20.0),
            Pos2::new(rect.max.x, rect.max.y - 2.0),
        );
        if chart.width() < 240.0 || chart.height() < 70.0 {
            return;
        }
        self.draw_disk_crossing(p, chart);
        self.draw_galactic_orbit(p, inset);
    }

    /// 侧视：太阳以约 6000–7000 万年为周期，在银道面上下 ±70–100 pc 之间穿越银盘。
    fn draw_disk_crossing(&self, p: &egui::Painter, rect: Rect) {
        p.rect_filled(rect, 6.0, CARD);
        p.rect_stroke(rect, 6.0, Stroke::new(1.0, LINE), StrokeKind::Inside);
        let plot = rect.shrink(8.0);

        let t_min = -80.0_f64;
        let t_max = 80.0_f64;
        let z_lim = 120.0_f64;
        let x_of = |t: f64| plot.min.x + ((t - t_min) / (t_max - t_min)) as f32 * plot.width();
        let y_of = |z: f64| plot.center().y - (z / z_lim) as f32 * (plot.height() * 0.5);
        let zero_y = y_of(0.0);

        // 银盘薄盘带 + 银道面零线
        let disk = Rect::from_min_max(
            Pos2::new(plot.min.x, y_of(22.0)),
            Pos2::new(plot.max.x, y_of(-22.0)),
        );
        p.rect_filled(disk, 0.0, Color32::from_rgba_unmultiplied(70, 105, 185, 42));
        p.extend(Shape::dashed_line(
            &[Pos2::new(plot.min.x, zero_y), Pos2::new(plot.max.x, zero_y)],
            Stroke::new(1.0, Color32::from_rgba_unmultiplied(150, 178, 238, 150)),
            5.0,
            5.0,
        ));
        p.text(
            Pos2::new(plot.min.x + 4.0, zero_y - 2.0),
            Align2::LEFT_BOTTOM,
            "银道面 z = 0",
            FontId::proportional(9.5),
            SUB,
        );

        // 振幅参考线 ±80 pc
        for z in [-SUN_OSC_AMP_PC, SUN_OSC_AMP_PC] {
            p.extend(Shape::dashed_line(
                &[
                    Pos2::new(plot.min.x, y_of(z)),
                    Pos2::new(plot.max.x, y_of(z)),
                ],
                Stroke::new(0.8, Color32::from_rgba_unmultiplied(150, 178, 238, 60)),
                3.0,
                5.0,
            ));
        }
        p.text(
            Pos2::new(plot.max.x - 4.0, y_of(SUN_OSC_AMP_PC) - 2.0),
            Align2::RIGHT_BOTTOM,
            "+80 pc（振幅 70–100）",
            FontId::proportional(9.5),
            SUB,
        );

        // 太阳上下穿盘的正弦轨迹
        let pts: Vec<Pos2> = (0..=240)
            .map(|i| {
                let t = t_min + f64::from(i) / 240.0 * (t_max - t_min);
                Pos2::new(x_of(t), y_of(sun_z_pc(t)))
            })
            .collect();
        p.add(Shape::line(pts, Stroke::new(1.8, GAL)));

        // 每次穿过银盘的位置
        let offset = last_disk_crossing_myr();
        for k in -4..=4 {
            let t = f64::from(k) * SUN_OSC_PERIOD_MYR * 0.5 - offset;
            if (t_min..=t_max).contains(&t) {
                p.circle_stroke(
                    Pos2::new(x_of(t), zero_y),
                    3.2,
                    Stroke::new(1.2, Color32::from_rgb(255, 240, 200)),
                );
            }
        }

        // 现在的位置
        let now = Pos2::new(x_of(0.0), y_of(galactic::SUN_Z_PC));
        p.extend(Shape::dashed_line(
            &[Pos2::new(now.x, plot.min.y), Pos2::new(now.x, plot.max.y)],
            Stroke::new(1.0, Color32::from_rgba_unmultiplied(255, 210, 122, 110)),
            3.0,
            4.0,
        ));
        p.circle_filled(now, 4.0, WARM);
        p.text(
            now + Vec2::new(6.0, -3.0),
            Align2::LEFT_BOTTOM,
            format!("现在 +{:.1} pc", galactic::SUN_Z_PC),
            FontId::proportional(10.5),
            WARM,
        );

        // 横轴：距今百万年
        for t in [-60, -30, 0, 30, 60] {
            let label = if t == 0 {
                "现在".to_owned()
            } else {
                format!("{t:+} 百万年")
            };
            p.text(
                Pos2::new(x_of(f64::from(t)), plot.max.y + 2.0),
                Align2::CENTER_TOP,
                label,
                FontId::proportional(9.0),
                SUB,
            );
        }
        p.text(
            Pos2::new(plot.max.x - 4.0, plot.min.y + 2.0),
            Align2::RIGHT_TOP,
            format!(
                "约 6000–7000 万年上下一次 · 上次穿盘约 {:.0} 万年前",
                offset * 100.0
            ),
            FontId::proportional(9.5),
            FG,
        );
    }

    /// 俯视：太阳在距银心 8.2 kpc 处绕银心公转，同时叠加上下振荡。
    fn draw_galactic_orbit(&self, p: &egui::Painter, rect: Rect) {
        p.rect_filled(rect, 6.0, CARD);
        p.rect_stroke(rect, 6.0, Stroke::new(1.0, LINE), StrokeKind::Inside);
        p.text(
            Pos2::new(rect.min.x + 10.0, rect.min.y + 6.0),
            Align2::LEFT_TOP,
            "俯视：绕银心公转",
            FontId::proportional(11.0),
            FG,
        );

        let r = ((rect.height() - 32.0) * 0.48)
            .min(((rect.width() - 140.0) * 0.5).max(24.0))
            .clamp(24.0, 60.0);
        let center = Pos2::new(rect.min.x + 12.0 + r, rect.min.y + 22.0 + r);
        for f in [0.45, 0.75, 1.0] {
            p.circle_stroke(
                center,
                r * f,
                Stroke::new(1.0, Color32::from_rgba_unmultiplied(90, 120, 200, 100)),
            );
        }
        p.circle_filled(
            center,
            6.0,
            Color32::from_rgba_unmultiplied(255, 210, 122, 55),
        );
        p.circle_filled(center, 2.5, WARM);
        p.text(
            center + Vec2::new(0.0, 8.0),
            Align2::CENTER_TOP,
            "银心",
            FontId::proportional(9.5),
            SUB,
        );

        // 太阳轨道（约 8.2 kpc / 银盘半径 15 kpc）
        let sr = f64::from(r * 0.55);
        let mut orbit: Vec<Pos2> = (0..=96)
            .map(|i| {
                let a = f64::from(i) / 96.0 * std::f64::consts::TAU;
                Pos2::new(
                    center.x + (sr * a.cos()) as f32,
                    center.y + (sr * a.sin()) as f32,
                )
            })
            .collect();
        if let Some(first) = orbit.first().copied() {
            orbit.push(first);
        }
        p.extend(Shape::dashed_line(&orbit, Stroke::new(1.2, ECL), 4.0, 4.0));

        let ang = -35.0_f64.to_radians();
        let sun = Pos2::new(
            center.x + (sr * ang.cos()) as f32,
            center.y + (sr * ang.sin()) as f32,
        );
        // 运动方向箭头（切向）
        let tangent = Vec2::new(-ang.sin() as f32, ang.cos() as f32);
        let tip = sun + tangent * 14.0;
        p.line_segment([sun, tip], Stroke::new(1.4, EARTH));
        p.line_segment(
            [
                tip,
                tip - tangent * 5.0 + Vec2::new(tangent.y, -tangent.x) * 3.0,
            ],
            Stroke::new(1.4, EARTH),
        );
        p.circle_filled(sun, 3.8, EARTH);
        p.text(
            sun + Vec2::new(-5.0, -5.0),
            Align2::RIGHT_BOTTOM,
            "太阳",
            FontId::proportional(10.0),
            EARTH,
        );

        let tx = center.x + r + 12.0;
        if tx + 110.0 < rect.max.x {
            p.text(
                Pos2::new(tx, rect.min.y + 36.0),
                Align2::LEFT_TOP,
                format!("距银心 {:.1} kpc", galactic::SUN_R_PC / 1000.0),
                FontId::proportional(10.5),
                FG,
            );
            p.text(
                Pos2::new(tx, rect.min.y + 56.0),
                Align2::LEFT_TOP,
                "绕一圈约 2.3 亿年",
                FontId::proportional(10.5),
                FG,
            );
            p.text(
                Pos2::new(tx, rect.min.y + 76.0),
                Align2::LEFT_TOP,
                "同时上下穿银盘",
                FontId::proportional(10.0),
                SUB,
            );
        }
    }

    /* ---------------------------- 右：天球 ---------------------------- */

    fn right_panel(&mut self, ui: &mut egui::Ui, p: &egui::Painter, rect: Rect) {
        // 先把底部四季条的位置留出来，再让天球盘去填剩下的空间：
        // 这样不管窗口多大、DPI 多少，盘面都不会压到下面的缩略图上。
        let strip_h = (rect.height() * 0.38).clamp(150.0, 260.0);
        let sky_rect = Rect::from_min_max(rect.min, Pos2::new(rect.max.x, rect.max.y - strip_h));
        let lon_sun = self.sun_lon();
        let sky = Sky::at(galactic::DEMO_YEAR, self.day, self.hour);

        p.text(
            sky_rect.left_top(),
            Align2::LEFT_TOP,
            "③ 从天顶看夜空（北在上、东在右）",
            FontId::proportional(14.0),
            FG,
        );

        let r = ((sky_rect.height() - 36.0) * 0.5)
            .min(sky_rect.width() * 0.27)
            .clamp(70.0, 400.0);
        let center = Pos2::new(sky_rect.min.x + r + 18.0, sky_rect.min.y + 22.0 + r + 6.0);
        let plot = SkyPlot { center, radius: r };
        draw_sky_disc(p, plot, sky, lon_sun, Detail::Full, &self.dust, true);

        // 右侧文字读数
        let info = Rect::from_min_max(
            Pos2::new(center.x + r + 24.0, sky_rect.min.y + 22.0),
            Pos2::new(rect.max.x, sky_rect.max.y),
        );
        if info.width() > 120.0 {
            self.sky_readouts(ui, p, info, sky, lon_sun);
        }

        // 四季缩略条
        let strip = Rect::from_min_max(Pos2::new(rect.min.x, rect.max.y - strip_h + 6.0), rect.max);
        self.season_strip(ui, p, strip, lon_sun);
    }

    fn sky_readouts(
        &self,
        ui: &mut egui::Ui,
        p: &egui::Painter,
        rect: Rect,
        sky: Sky,
        lon_sun: f64,
    ) {
        let gc = sky.galactic_center();
        let ac = sky.anticenter();
        let sun = sky.ecliptic(lon_sun, 0.0);
        let line = |i: usize| rect.min.y + i as f32 * 34.0;
        let put = |p: &egui::Painter, i: usize, name: &str, value: String, color: Color32| {
            p.text(
                Pos2::new(rect.min.x, line(i)),
                Align2::LEFT_TOP,
                name,
                FontId::proportional(11.0),
                SUB,
            );
            p.text(
                Pos2::new(rect.min.x, line(i) + 12.0),
                Align2::LEFT_TOP,
                value,
                FontId::proportional(15.0),
                color,
            );
        };
        put(
            p,
            0,
            "银心（人马座方向）",
            alt_text(gc),
            if gc.visible() { WARM } else { SUB },
        );
        put(p, 1, "反银心（御夫—金牛）", alt_text(ac), GAL);
        put(
            p,
            2,
            "太阳",
            alt_text(sun),
            if sun.visible() { WARM } else { SUB },
        );

        // 说明：当前这一夜的看点
        let season = galactic::season_index(lon_sun);
        let note_rect = Rect::from_min_max(
            Pos2::new(rect.min.x, line(3) + 4.0),
            Pos2::new(rect.max.x, rect.max.y),
        );
        ui.put(
            note_rect,
            egui::Label::new(
                egui::RichText::new(SEASONS[season].note)
                    .size(11.5)
                    .color(FG),
            )
            .wrap(),
        );
    }

    fn season_strip(&mut self, ui: &mut egui::Ui, p: &egui::Painter, rect: Rect, lon_sun: f64) {
        p.text(
            rect.left_top(),
            Align2::LEFT_TOP,
            "④ 四季对比（同为 21:00）",
            FontId::proportional(13.0),
            FG,
        );
        p.text(
            rect.left_top() + Vec2::new(190.0, 1.0),
            Align2::LEFT_TOP,
            "点任意一幅可以跳过去",
            FontId::proportional(11.0),
            SUB,
        );
        let top = rect.min.y + 20.0;
        let gap = 10.0;
        let cell_w = (rect.width() - gap * 3.0) / 4.0;
        let cell_h = (rect.max.y - top).max(60.0);
        let season_now = galactic::season_index(lon_sun);

        for (i, s) in SEASONS.iter().enumerate() {
            let cell = Rect::from_min_size(
                Pos2::new(rect.min.x + (cell_w + gap) * i as f32, top),
                Vec2::new(cell_w, cell_h),
            );
            let active = i == season_now;
            p.rect_filled(
                cell,
                6.0,
                if active {
                    Color32::from_rgb(20, 27, 42)
                } else {
                    CARD
                },
            );
            p.rect_stroke(
                cell,
                6.0,
                Stroke::new(
                    if active { 1.4 } else { 1.0 },
                    if active { WARM } else { LINE },
                ),
                StrokeKind::Inside,
            );

            let r = (cell_h * 0.5 - 28.0).clamp(24.0, 62.0).min(cell_w * 0.42);
            let center = Pos2::new(cell.center().x, cell.min.y + 24.0 + r);
            let sky = Sky::at(galactic::DEMO_YEAR, s.doy, 21.0);
            let sun =
                galactic::sun_ecl_lon(galactic::jd_of_day_of_year(galactic::DEMO_YEAR, s.doy));
            draw_sky_disc(
                p,
                SkyPlot { center, radius: r },
                sky,
                sun,
                Detail::Thumb,
                &self.dust,
                false,
            );
            p.text(
                Pos2::new(cell.center().x, cell.min.y + 4.0),
                Align2::CENTER_TOP,
                format!("{} · {}", s.name, s.date),
                FontId::proportional(11.0),
                if active { WARM } else { FG },
            );
            let gc = sky.galactic_center();
            p.text(
                Pos2::new(cell.center().x, cell.max.y - 6.0),
                Align2::CENTER_BOTTOM,
                format!("银心 {}", alt_text(gc)),
                FontId::proportional(10.5),
                SUB,
            );

            let resp = ui.interact(
                cell,
                ui.scope_id().with(("galaxy_thumb", s.key)),
                Sense::click(),
            );
            if resp.clicked() {
                self.day = s.doy;
                self.playing = false;
            }
            if resp.hovered() {
                ui.ctx().set_cursor_icon(CursorIcon::PointingHand);
            }
        }
    }

    /// 当前太阳黄经（按所选日期算，0h UT）
    fn sun_lon(&self) -> f64 {
        galactic::sun_ecl_lon(galactic::jd_of_day_of_year(galactic::DEMO_YEAR, self.day))
    }
}

/* ============================ 天球盘 ============================ */

/// 天球盘的画布：中心 = 天顶，半径 = 地平圈。
#[derive(Clone, Copy)]
struct SkyPlot {
    center: Pos2,
    radius: f32,
}

impl SkyPlot {
    /// 地平坐标 → 屏幕坐标；地平线以下返回 None。
    fn pos(&self, h: Horizon) -> Option<Pos2> {
        if h.alt < 0.0 {
            return None;
        }
        let t = ((90.0 - h.alt) / 90.0) as f32;
        let r = t * self.radius;
        let az = (h.az as f32).to_radians();
        Some(Pos2::new(
            self.center.x + r * az.sin(),
            self.center.y - r * az.cos(),
        ))
    }
}

/// 绘制精细度：大图带星尘与黄道，缩略图只留银河带与银心
#[derive(Clone, Copy, PartialEq)]
enum Detail {
    Full,
    Thumb,
}

fn alt_text(h: Horizon) -> String {
    if h.visible() {
        format!("高度 {:.0}° · 方位 {:.0}°", h.alt, h.az)
    } else {
        format!("地平线下 {:.0}°", -h.alt)
    }
}

/// 银河带的分层：银纬偏移 / 线宽 / 透明度（中间最亮最宽，两侧淡出）
const BAND: [(f64, f32, u8); 5] = [
    (-9.0, 1.4, 34),
    (-4.5, 3.2, 62),
    (0.0, 5.6, 96),
    (4.5, 3.2, 62),
    (9.0, 1.4, 34),
];

/// 画一个全天盘：银河带、银心、黄道、太阳、地平圈与方位。
fn draw_sky_disc(
    p: &egui::Painter,
    plot: SkyPlot,
    sky: Sky,
    lon_sun: f64,
    detail: Detail,
    dust: &[Dust],
    labels: bool,
) {
    let c = plot.center;
    let r = plot.radius;
    p.circle_filled(c, r, Color32::from_rgb(4, 7, 14));
    p.circle_stroke(
        c,
        r,
        Stroke::new(1.2, Color32::from_rgba_unmultiplied(120, 150, 210, 150)),
    );

    // 高度圈 30° / 60°
    for alt in [30.0, 60.0] {
        p.circle_stroke(
            c,
            r * ((90.0 - alt) / 90.0) as f32,
            Stroke::new(1.0, Color32::from_rgba_unmultiplied(70, 90, 130, 60)),
        );
    }

    // 银河带：按银纬分层，逐段画，落在地平线下就断开
    let step = if detail == Detail::Full { 1.5 } else { 3.0 };
    let segs = (360.0 / step) as usize;
    let bands: Vec<(f64, f32, u8)> = if detail == Detail::Thumb {
        vec![(-6.0, 2.2, 46), (0.0, 3.6, 84), (6.0, 2.2, 46)]
    } else {
        BAND.to_vec()
    };
    for (b, w, a) in bands {
        let mut run: Vec<Pos2> = Vec::with_capacity(segs + 1);
        for i in 0..=segs {
            let l = i as f64 * step;
            match plot.pos(sky.galactic(l, b)) {
                Some(pos) => run.push(pos),
                None => {
                    flush_run(p, &mut run, w, a);
                }
            }
        }
        flush_run(p, &mut run, w, a);
    }

    // 星尘：只画地平线以上的
    let stride = if detail == Detail::Full { 1 } else { 4 };
    for d in dust.iter().step_by(stride) {
        if let Some(pos) = plot.pos(sky.galactic(d.l, d.b)) {
            p.circle_filled(
                pos,
                if detail == Detail::Full {
                    d.r
                } else {
                    d.r * 0.8
                },
                Color32::from_rgba_unmultiplied(210, 225, 255, d.a),
            );
        }
    }

    // 黄道（太阳一年的视路径）
    if detail == Detail::Full {
        let mut run: Vec<Pos2> = Vec::new();
        for i in 0..=240 {
            let lon = i as f64 * 1.5;
            match plot.pos(sky.ecliptic(lon, 0.0)) {
                Some(pos) => run.push(pos),
                None => {
                    if run.len() > 1 {
                        p.extend(Shape::dashed_line(&run, Stroke::new(1.2, ECL), 4.0, 5.0));
                    }
                    run.clear();
                }
            }
        }
        if run.len() > 1 {
            p.extend(Shape::dashed_line(&run, Stroke::new(1.2, ECL), 4.0, 5.0));
        }
    }

    // 银心
    if let Some(gc) = plot.pos(sky.galactic_center()) {
        p.circle_stroke(gc, 4.5, Stroke::new(1.2, WARM));
        p.circle_filled(gc, 1.6, WARM);
        if labels {
            p.text(
                gc + Vec2::new(7.0, 0.0),
                Align2::LEFT_CENTER,
                "银心",
                FontId::proportional(10.5),
                WARM,
            );
        }
    }

    // 太阳
    let sun = sky.ecliptic(lon_sun, 0.0);
    if let Some(sp) = plot.pos(sun) {
        p.circle_filled(sp, 5.0, Color32::from_rgba_unmultiplied(255, 220, 160, 90));
        p.circle_filled(sp, 2.6, Color32::from_rgb(255, 236, 190));
        if labels {
            p.text(
                sp + Vec2::new(7.0, 0.0),
                Align2::LEFT_CENTER,
                "太阳",
                FontId::proportional(10.5),
                WARM,
            );
        }
    }

    // 方位与地平圈
    if labels {
        for (az, name) in [(0.0_f32, "北"), (90.0, "东"), (180.0, "南"), (270.0, "西")] {
            let a = az.to_radians();
            let pos = Pos2::new(c.x + (r + 9.0) * a.sin(), c.y - (r + 9.0) * a.cos());
            // 贴边时往内收，别被裁掉
            let pos = Pos2::new(
                pos.x.clamp(c.x - r - 14.0, c.x + r + 14.0),
                pos.y.clamp(c.y - r - 14.0, c.y + r + 14.0),
            );
            p.text(
                pos,
                Align2::CENTER_CENTER,
                name,
                FontId::proportional(11.0),
                SUB,
            );
        }
        p.text(
            c + Vec2::new(0.0, 3.0),
            Align2::CENTER_CENTER,
            "天顶",
            FontId::proportional(9.5),
            Color32::from_rgba_unmultiplied(120, 140, 175, 160),
        );
    }
}

fn flush_run(p: &egui::Painter, run: &mut Vec<Pos2>, w: f32, a: u8) {
    if run.len() > 1 {
        p.add(Shape::line(
            std::mem::take(run),
            Stroke::new(w, Color32::from_rgba_unmultiplied(150, 178, 238, a)),
        ));
    } else {
        run.clear();
    }
}

/* ============================ 星尘表 ============================ */

/// 银河带里的装饰星尘：银经均匀、银纬向带中聚集。固定种子，每次启动一致。
fn dust_field() -> Vec<Dust> {
    let mut seed: u32 = 0x1f2e_3d4c;
    let mut rnd = || {
        seed ^= seed << 13;
        seed ^= seed >> 17;
        seed ^= seed << 5;
        seed as f32 / u32::MAX as f32
    };
    let mut out = Vec::with_capacity(720);
    for _ in 0..720 {
        let l = f64::from(rnd()) * 360.0;
        // 三角分布近似高斯，向 b=0 聚集
        let b = f64::from(rnd() + rnd() - 1.0) * 7.5;
        let near = (-(b / 6.0).powi(2)).exp() as f32;
        let a = (40.0 + 130.0 * near * (0.4 + 0.6 * rnd())) as u8;
        let r = 0.55 + 0.9 * rnd();
        out.push(Dust { l, b, a, r });
    }
    out
}

/* ============================ 测试 ============================ */

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn defaults_to_summer_evening() {
        let v = GalaxyView::new();
        assert!(!v.open);
        assert!((v.day() - 172.0).abs() < 1e-9);
        assert!((v.hour() - 21.0).abs() < 1e-9);
        assert!(!v.playing());
        assert_eq!(v.speed(), 1.0, "默认一秒一天");
    }

    #[test]
    fn day_and_hour_are_clamped() {
        let mut v = GalaxyView::new();
        v.set_day(-5.0);
        assert_eq!(v.day(), 1.0);
        v.set_day(9999.0);
        assert_eq!(v.day(), YEAR_DAYS);
        v.set_hour(3.0);
        assert_eq!(v.hour(), 18.0);
        v.set_hour(99.0);
        assert_eq!(v.hour(), 30.0);
    }

    /// 播放一年：日期前进并在年底回卷
    #[test]
    fn play_wraps_around_the_year() {
        let mut v = GalaxyView::new();
        v.set_playing(true);
        v.set_speed(SPEED_MAX);
        v.set_day(364.0);
        v.advance(0.5);
        assert!(v.day() >= 1.0 && v.day() < 5.0, "年底应回卷到下一年开头");
        v.set_day(1.0);
        v.advance(0.1);
        assert!(v.day() > 1.0);
    }

    /// 播放速度可被调节、钳制，并真正影响推进速率
    #[test]
    fn play_speed_is_adjustable_and_drives_advance() {
        let mut v = GalaxyView::new();
        v.set_speed(0.0);
        assert_eq!(v.speed(), SPEED_MIN);
        v.set_speed(999.0);
        assert_eq!(v.speed(), SPEED_MAX);

        v.set_speed(1.0);
        v.set_day(100.0);
        v.set_playing(true);
        v.advance(0.25);
        assert!((v.day() - 100.25).abs() < 1e-9);

        v.set_speed(4.0);
        v.set_day(100.0);
        v.advance(0.25);
        assert!((v.day() - 101.0).abs() < 1e-9);
    }

    /// 对数速度滑块：两端精确、1 天/秒居中、读数随快慢切换单位
    #[test]
    fn speed_slider_is_logarithmic_and_reads_naturally() {
        assert_eq!(SPEED_MIN, 0.2);
        assert_eq!(SPEED_MAX, 5.0);
        assert_eq!(speed_from_slider(speed_to_slider(SPEED_MIN)), SPEED_MIN);
        assert_eq!(speed_from_slider(speed_to_slider(SPEED_MAX)), SPEED_MAX);
        let mid = (speed_to_slider(SPEED_MIN) + speed_to_slider(SPEED_MAX)) * 0.5;
        assert_eq!(speed_from_slider(mid), 1.0, "默认 1 天/秒应在滑块正中");
        assert!(speed_from_slider(mid + 0.1) > speed_from_slider(mid - 0.1));
        assert_eq!(speed_label(1.0), "1 天/秒");
        assert_eq!(speed_label(SPEED_MIN), "5 秒/天");
        assert_eq!(speed_label(SPEED_MAX), "5 天/秒");
        assert_eq!(year_duration_label(1.0), "约 6 分钟走完一年");
    }

    /// 太阳上下穿银盘的周期模型：今天在 +20.8 pc，上次过零约 200–300 万年前
    #[test]
    fn sun_vertical_oscillation_matches_current_height_and_crossings() {
        assert!((sun_z_pc(0.0) - galactic::SUN_Z_PC).abs() < 1e-9);
        assert!(sun_z_pc(-last_disk_crossing_myr()).abs() < 1e-9);
        assert!((2.0..=3.0).contains(&last_disk_crossing_myr()));
        assert!(
            (sun_z_pc(10.0) - sun_z_pc(10.0 + SUN_OSC_PERIOD_MYR)).abs() < 1e-9,
            "按周期重复"
        );
        assert!(
            sun_z_pc(0.0) > 0.0 && sun_z_pc(1.0) > sun_z_pc(0.0),
            "正在向北远离银道面"
        );
    }

    /// 星尘固定种子：两次生成完全一致（否则每帧星尘会闪）
    #[test]
    fn dust_field_is_deterministic() {
        let a = dust_field();
        let b = dust_field();
        assert_eq!(a.len(), b.len());
        for (x, y) in a.iter().zip(b.iter()) {
            assert_eq!(x.a, y.a);
            assert!((x.l - y.l).abs() < 1e-9);
        }
    }
}
