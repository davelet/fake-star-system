//! 应用外壳：3D 轨道相机交互、浮动面板、预设位姿、光速演示。
//!
//! 交互约定：
//! - 左键拖拽 = 环绕（yaw/pitch）
//! - Shift + 拖拽 / 右键拖拽 / 中键拖拽 = 平移
//! - 滚轮 = 以光标为锚点缩放
//! - 方向键平移、+/- 缩放、0 回内太阳系、Esc 退出（web 上改为分级：收起面板 → 退出全屏，见 roadmap B2）
//! - Tab 纯净地图：收起全部面板/提示/坐标系，保留天体与区域标签，只留干净的地图；再按一次恢复

use eframe::egui::{self, Color32, Id, Pos2, Rect, Sense};

use crate::camera::Camera;
use crate::draw::{self, Scene};
use crate::galaxy_view::GalaxyView;
use crate::linalg::Vec3;
use crate::quality::{self, Governor, Hardware, Mode};
use crate::typeahead::{self, Catalog, Jump, TypeSearch};
use crate::world::{C_AU_PER_S, LY_AU, World, fmt_dist, fmt_light, group_thousands};

pub(crate) const FG: Color32 = Color32::from_rgb(232, 237, 247);
pub(crate) const SUB: Color32 = Color32::from_rgb(147, 160, 184);
pub(crate) const WARM: Color32 = Color32::from_rgb(255, 210, 122);

/// 列表行：(名称, 距离文本, 配色, 点击后怎么跳)
type ListItem = (String, String, [u8; 3], Jump);
type ListGroup = (&'static str, Vec<ListItem>);

/// 一帧里搜索用到的导航键（从事件流里消费出来的）
#[derive(Default)]
struct SearchKeys {
    up: bool,
    down: bool,
    commit: bool,
    back: bool,
    cancel: bool,
}

/// 一次 Esc（或「关闭」按钮）该做什么（roadmap B2）。
///
/// 桌面保持 kiosk 语义：直接退出；浏览器不能关掉自己，改成分级——
/// 有面板先收面板（进纯净地图），面板收尽再退出浏览器全屏。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum EscAction {
    /// 退出程序（仅桌面；web 上浏览器不允许脚本关窗）。
    Close,
    /// 收起全部浮动面板，进入纯净地图。
    CollapsePanel,
    /// 退出浏览器全屏（web 专属）。
    ExitFullscreen,
}

/// 纯决策：按「是否 web / 搜索是否开着 / 是否有面板可收」定 Esc 的动作。
///
/// 抽成无 UI 依赖的纯函数，桌面与 wasm 共用同一套分级、便于无头测试；
/// 副作用（发 Close、改 clean_map、调 JS exitFullscreen）留给调用点按目标执行。
/// 搜索态返回 `None`：那一帧的 Esc 已被 `handle_type_search` 消费，这里不重复处理。
pub(crate) fn esc_action(is_web: bool, search_open: bool, panel_open: bool) -> Option<EscAction> {
    if search_open {
        return None;
    }
    if !is_web {
        return Some(EscAction::Close); // 桌面形态不退让
    }
    if panel_open {
        Some(EscAction::CollapsePanel)
    } else {
        Some(EscAction::ExitFullscreen)
    }
}

/// 预设视图：(内部 key, 按钮名, 视野半径 AU)
///
/// 唯一的预设清单——按钮、`FAKE_SELFTEST` 自测、测试用例都从它派生。
pub const PRESETS: &[(&str, &str, f64)] = &[
    ("sun", "太阳表面", 0.0066),
    ("inner", "内太阳系", 1.6),
    ("planets", "八大行星", 30.5),
    // 主带：2.06~3.28 AU，留一圈余量（含柯克伍德空隙的可视位置）
    ("belt", "小行星带", 3.6),
    ("kuiper", "柯伊伯带", 52.0),
    ("helio", "日球层 · 旅行者", 180.0),
    ("oort", "奥尔特云", 100_000.0),
    ("stars", "邻近恒星", 45.0 * LY_AU),
    ("far", "银河系地标", 30_000.0 * LY_AU),
    // 本星系群：把银河系、大/小麦哲伦云、仙女座与三角座一起框进来
    ("localgroup", "本星系群", 3.0e6 * LY_AU),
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

/// 跳转到星系时，盘半径占画面半高的比例（0.45 → 相机停在约 4.8 倍盘半径处）。
///
/// 星系是「看结构」而不是「看球」：停得太远旋臂糊成一团光斑，停得太近一头扎进盘里；
/// 这个距离上旋臂、核球、尘带都看得清。
pub const FOCUS_GALAXY_FRAC: f64 = 0.45;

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
    /// 上一帧的太阳系方位牌（太阳系不在画面里时才有）。点击命中同样晚一帧。
    sun_hint: Option<draw::SunHint>,
    list_open: bool,
    light_speed: f64,
    /// 打字搜索的条目表（启动时从 `world` 构建一次）
    catalog: Catalog,
    /// 正在进行的那一局打字搜索；`None` = 没在搜
    search: Option<TypeSearch>,
    /// 搜索被鼠标打断后，吞掉这次点击（含 release 那一帧）
    suppress_click: bool,
    /// 单调时钟（秒）：HUD 闪红与选中环呼吸用
    clock: f64,
    /// 自测模式：环境变量 `FAKE_SELFTEST=<preset>` 时，按帧序自动点击预设并退出。
    selftest: Option<(String, u32)>,
    /// 画质档位状态机（硬件探测 + 帧时自适应 + 手动覆盖）
    governor: Governor,
    /// 「银河四季」演示面板（F2 开关；打开时盖住整个画布）
    galaxy: GalaxyView,
    /// 上一帧悬停卡片的矩形（没弹为 None）。正式构建不读，只给测试断言。
    #[cfg_attr(not(test), allow(dead_code))]
    card_rect: Option<Rect>,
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

/// 从 `CreationContext` 读出能决定档位的机器指标。
///
/// `wgpu_render_state` 里的 adapter 信息比「猜内存/看 CPU 型号」可靠得多：
/// `DeviceType::Cpu` 直接说明这一路是软件渲染，`DiscreteGpu` 则给出独显加分。
/// 屏幕像素数在创建时可能还是 0，首帧由 [`Governor::set_pixels`] 补齐。
fn hardware_from_cc(cc: &eframe::CreationContext<'_>) -> Hardware {
    let parallelism = std::thread::available_parallelism()
        .map(|n| n.get())
        .unwrap_or(0);
    let (software_gpu, discrete_gpu) = cc
        .wgpu_render_state
        .as_ref()
        .map(|rs| {
            let info = rs.adapter.get_info();
            (
                info.device_type == egui_wgpu::wgpu::DeviceType::Cpu,
                info.device_type == egui_wgpu::wgpu::DeviceType::DiscreteGpu,
            )
        })
        // 拿不到 wgpu 状态说明没有可用的 GPU 渲染链，按最保守的档兜底
        .unwrap_or((true, false));
    Hardware {
        parallelism,
        // 创建时窗口尺寸还不可靠，首帧由 Governor::set_pixels 补上
        pixels: 0,
        software_gpu,
        discrete_gpu,
    }
}

impl SolarApp {
    pub fn new(cc: &eframe::CreationContext<'_>) -> Self {
        cc.egui_ctx.set_visuals(egui::Visuals::dark());
        // CJK 子集兜底（roadmap A0.5）：拉丁走默认字体，中文缺字落到子集
        crate::fonts::install(&cc.egui_ctx);
        // 注入 wgpu 常驻资源（管线 / 球体网格 / 离屏目标）
        crate::render3d::install_gpu_state(cc);
        // A1.2：纹理上限自适应需要设备的真实 limits（dpr_cap 由此收紧）
        if let Some(rs) = cc.wgpu_render_state.as_ref() {
            quality::set_max_texture_dim(rs.adapter.limits().max_texture_dimension_2d);
        }
        let mut app = Self::new_headless();
        app.governor = Governor::new(hardware_from_cc(cc));
        quality::set_tier(app.governor.tier());
        app
    }

    /// 不依赖 `eframe::CreationContext` 的构造器，供无头单元测试使用。
    pub fn new_headless() -> Self {
        let mut camera = intro_start_camera();
        // 启动运镜：从八大行星全景推近到内太阳系，画面里只做推镜不改朝向
        start_intro(&mut camera);
        let world = World::new();
        let catalog = Catalog::build(&world);
        Self {
            world,
            camera,
            scene: Scene::default(),
            panel_rects: Vec::new(),
            hits: Vec::new(),
            sun_hint: None,
            list_open: true,
            light_speed: 1e6,
            catalog,
            search: None,
            suppress_click: false,
            clock: 0.0,
            selftest: None,
            governor: Governor::headless(),
            galaxy: GalaxyView::new(),
            card_rect: None,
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

    /// 开关「银河四季」演示（F2 与面板按钮共用这条路径）。
    ///
    /// 打开时顺手收掉打字搜索、退出纯净地图：演示是整屏界面，
    /// 半透明面板叠在上面只会互相打架。
    pub fn toggle_galaxy(&mut self) {
        self.galaxy.toggle();
        self.search = None;
        self.suppress_click = false;
        if self.galaxy.open {
            self.scene.clean_map = false;
        }
    }

    /// 演示面板是否开着（测试与入口共用）
    pub fn galaxy_open(&self) -> bool {
        self.galaxy.open
    }

    /// 演示面板的可变引用（测试里直接摆弄日期/时刻）
    pub fn galaxy_mut(&mut self) -> &mut GalaxyView {
        &mut self.galaxy
    }

    /// 飞到预设位姿：注视太阳，距离由视野半径推导，保留当前观察角。
    pub fn apply_preset(&mut self, key: &str, _rect: Rect) {
        if let Some(radius) = preset_radius(key) {
            let dist = Camera::dist_for_radius(radius);
            self.camera
                .fly_to(Vec3::ZERO, self.camera.yaw, self.camera.pitch, dist);
        }
    }

    /// 聚焦天体：注视点直接落在天体位置上，相机距离按它的**真实半径**反推，
    /// 让天体占画面半高——跳过去就是一张特写，而不是远远看着一个点。
    /// 半径查不到时（点击轨道线之类只给了位置）退回点源距离。
    pub fn focus_body(&mut self, pos: Vec3) {
        let r_au = self.look_radius_au(pos);
        self.focus_at(pos, r_au);
    }

    /// 同上，但半径由调用方直接给——搜索里已经有确切半径，不必再按位置反查。
    pub fn focus_at(&mut self, pos: Vec3, r_au: f64) {
        self.focus_frac(pos, r_au, FOCUS_VIEW_FRAC);
    }

    /// 跳转到星系：按盘半径取景，停得比天体近得多（见 [`FOCUS_GALAXY_FRAC`]）。
    pub fn focus_galaxy(&mut self, pos: Vec3, r_au: f64) {
        self.focus_frac(pos, r_au, FOCUS_GALAXY_FRAC);
    }

    /// 让一个半径 `r_au` 的球占画面半高的 `frac`：相机停在它外面足够远，
    /// 球面明显占屏，又不至于穿进表面。
    fn focus_frac(&mut self, pos: Vec3, r_au: f64, frac: f64) {
        let dist = if r_au > 0.0 {
            (r_au / (frac * (crate::camera::FOV_Y * 0.5).tan())).max(r_au * 2.2)
        } else {
            FOCUS_POINT_DIST
        };
        self.camera
            .fly_to_close(pos, self.camera.yaw, self.camera.pitch, dist);
    }

    /// 打字搜索命中后的跳转：天体/星系飞到跟前，区域/视角回太阳按视野半径定位。
    fn apply_jump(&mut self, jump: Jump) {
        match jump {
            Jump::Body { pos, r_au } => self.focus_at(pos, r_au),
            Jump::Galaxy { pos, r_au } => self.focus_galaxy(pos, r_au),
            Jump::View { r_au } => {
                let dist = Camera::dist_for_radius(r_au);
                self.camera
                    .fly_to(Vec3::ZERO, self.camera.yaw, self.camera.pitch, dist);
            }
        }
    }

    /// 打字搜索：把屏幕上的字母变成一次跳转。
    ///
    /// 返回 true 表示这一帧的鼠标点击已被吞掉（搜索被鼠标点掉，release 那一帧也不响应）。
    fn handle_type_search(&mut self, ui: &egui::Ui) -> bool {
        // 鼠标一动就放弃搜索，并吞掉这次点击：否则「点空白退出搜索」会顺手把注视点搬走
        if self.search.is_some() && ui.input(|i| i.pointer.any_pressed()) {
            self.search = None;
            self.suppress_click = true;
            return true;
        }
        if self.suppress_click {
            if ui.input(|i| !i.pointer.any_down()) {
                self.suppress_click = false;
            }
            return true;
        }
        // 滚轮 = 主动改视野，同样退出搜索（但这次缩放照常生效，不做吞掉）
        if self.search.is_some() && ui.input(|i| i.smooth_scroll_delta().y.abs() > 0.0) {
            self.search = None;
        }

        let (chars, repeats) = ui.input(|i| {
            let mut chars: Vec<char> = Vec::new();
            let mut repeats: Vec<egui::Key> = Vec::new();
            // Ctrl/Alt/Cmd 组合留给快捷键，不当成搜索输入
            if !(i.modifiers.ctrl || i.modifiers.alt || i.modifiers.command) {
                for e in &i.events {
                    match e {
                        egui::Event::Text(t) => {
                            for ch in t.chars() {
                                let c = ch.to_ascii_lowercase();
                                // 英文键位打字，或中文输入法直接上屏（按中文名搜）
                                if c.is_ascii_lowercase() || typeahead::is_han(c) {
                                    chars.push(c);
                                }
                            }
                        }
                        egui::Event::Key {
                            key,
                            pressed: true,
                            repeat: true,
                            ..
                        } => repeats.push(*key),
                        _ => {}
                    }
                }
            }
            (chars, repeats)
        });
        // 长按会连发 Text：重复键对应的字符只保留「首次按下」那一帧
        let chars: Vec<char> = chars
            .into_iter()
            .filter(|c| {
                let name = c.to_ascii_uppercase().to_string();
                !repeats.iter().any(|k| k.name() == name)
            })
            .collect();

        let mut keys = SearchKeys::default();
        if self.search.is_some() {
            ui.input_mut(|i| {
                let none = egui::Modifiers::NONE;
                // 不能短路：左右也要各自消费掉，否则会漏到画布去平移
                let up = i.consume_key(none, egui::Key::ArrowUp);
                let left = i.consume_key(none, egui::Key::ArrowLeft);
                let down = i.consume_key(none, egui::Key::ArrowDown);
                let right = i.consume_key(none, egui::Key::ArrowRight);
                keys.up = up || left;
                keys.down = down || right;
                let enter = i.consume_key(none, egui::Key::Enter);
                let space = i.consume_key(none, egui::Key::Space);
                keys.commit = enter || space;
                keys.back = i.consume_key(none, egui::Key::Backspace);
                keys.cancel = i.consume_key(none, egui::Key::Escape);
                // 搜索期间画面要保持不动：+ / - / 0 也一并吃掉
                for k in [
                    egui::Key::Plus,
                    egui::Key::Equals,
                    egui::Key::Minus,
                    egui::Key::Num0,
                ] {
                    let _ = i.consume_key(none, k);
                }
            });
        }

        // 1) 首字符 / 追加字符
        if let Some(&c) = chars.first() {
            let Self {
                catalog,
                search,
                clock,
                ..
            } = self;
            match search.as_mut() {
                None => {
                    // 将来若加了输入框，有焦点就不该抢字符
                    if ui.ctx().memory(|m| m.focused().is_none())
                        && let Some(mut s) = TypeSearch::open(catalog, c)
                    {
                        // 中文输入法一次上屏多个字（「火星」是一个 Text 事件），后面的别丢
                        for extra in chars.iter().skip(1) {
                            s.push(catalog, *extra, *clock);
                        }
                        *search = Some(s);
                    }
                }
                Some(s) => {
                    for c in &chars {
                        s.push(catalog, *c, *clock);
                    }
                }
            }
        }

        // 2) 导航键
        let mut jump = None;
        let mut reveal: Option<(&'static str, typeahead::Kind)> = None;
        let mut close = false;
        {
            let Self {
                catalog, search, ..
            } = self;
            if let Some(s) = search.as_mut() {
                if keys.cancel {
                    close = true;
                } else if keys.commit {
                    let entry = catalog.entry(s.pick());
                    reveal = Some((entry.name, entry.kind));
                    jump = Some(entry.jump);
                    close = true;
                } else if keys.back {
                    if !s.back(catalog) {
                        close = true;
                    }
                } else if keys.up {
                    s.step(-1);
                } else if keys.down {
                    s.step(1);
                }
            }
        }
        if close {
            self.search = None;
        }
        if let Some((name, kind)) = reveal {
            self.reveal_filtered(name, kind);
        }
        if let Some(j) = jump {
            self.scene.light_follow = false;
            self.apply_jump(j);
        }
        false
    }

    /// 过滤把搜索到的目标藏起来了，就临时放宽到它能看见：
    /// 搜得到却跳到一片空处是最费解的状态。
    ///
    /// 恒星距离放宽时 snap 到上一个预设档（25/50/100/全部），
    /// 免得出现「按钮一个都不亮、列表却写着 ≤ 8.6 光年」的失控感。
    fn reveal_filtered(&mut self, name: &str, kind: typeahead::Kind) {
        match kind {
            typeahead::Kind::Star => {
                if let Some(s) = self.world.stars.iter().find(|s| s.name == name) {
                    self.scene.show_stars = true;
                    if s.d_ly > self.scene.star_max_ly {
                        self.scene.star_max_ly = snap_star_ly(s.d_ly);
                    }
                }
            }
            typeahead::Kind::ExoPlanet => {
                if let Some(p) = self.world.exoplanets.iter().find(|p| p.name == name) {
                    self.scene.show_exoplanets = true;
                    self.scene.exo_hz_only = false;
                    if p.parent_ly > self.scene.star_max_ly {
                        self.scene.star_max_ly = snap_star_ly(p.parent_ly);
                    }
                }
            }
            typeahead::Kind::Probe => self.scene.show_probes = true,
            typeahead::Kind::Moon => self.scene.show_moons = true,
            _ => {}
        }
    }

    /// 天体"看起来有多大"的参考半径（AU）：有真实半径用真实值，
    /// 恒星按 1 R☉ 估（有行星的按整个行星系取景），探测器这类点目标返回 0（退回固定距离）。
    fn look_radius_au(&self, pos: Vec3) -> f64 {
        let at = |p: Vec3| p.distance(pos) < 1e-9;
        if let Some(b) = self.world.bodies.iter().find(|b| at(b.pos())) {
            return b.rkm / crate::world::AU_KM;
        }
        if let Some(m) = self.world.moons.iter().find(|m| at(m.pos())) {
            return m.rkm / crate::world::AU_KM;
        }
        if let Some(x) = self.world.exoplanets.iter().find(|x| at(x.pos())) {
            return x.rkm / crate::world::AU_KM;
        }
        if let Some(s) = self.world.stars.iter().find(|s| at(s.pos())) {
            return self.world.system_radius_au(s.name);
        }
        0.0
    }

    /// 太阳（= 太阳系，坐标系原点）的世界坐标。
    fn sun_pos(&self) -> Vec3 {
        self.world
            .bodies
            .iter()
            .find(|b| b.id == "sun")
            .map_or(Vec3::ZERO, |b| b.pos())
    }

    /// 光标是否落在上一帧的太阳系方位牌上。
    fn over_sun_hint(&self, p: Pos2) -> bool {
        self.sun_hint.is_some_and(|h| h.rect.contains(p))
    }

    /// 点方位牌：绕当前注视点转过去，让太阳系落到牌原先所指方向的 0.6 处——
    /// 注视对象（屏幕中心）和太阳系同时留在画面里，距离不变。
    fn turn_to_sun(&mut self, rect: Rect, hint: draw::SunHint) {
        let aspect = rect.width() as f64 / rect.height().max(1.0) as f64;
        // 屏幕方向 y 向下，归一化坐标 y 向上
        let ndc = egui::vec2(hint.dir.x * 0.6, -hint.dir.y * 0.6);
        if let Some((yaw, pitch)) = self.camera.pose_for_offset(self.sun_pos(), ndc, aspect) {
            let target = self.camera.target;
            let dist = self.camera.dist;
            self.camera.tween_to(target, yaw, pitch, dist, 0.45);
            self.scene.light_follow = false;
        }
    }

    /// 上一帧的太阳系方位牌（测试断言用）。
    #[cfg(test)]
    pub fn sun_hint(&self) -> Option<draw::SunHint> {
        self.sun_hint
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

    /// 暴露世界表供测试断言。时间参数化（A0.4）后位置按 `days` 求值，
    /// 测试必须与 app 用同一时刻，不得再自行 `World::new()` 对拍。
    #[cfg(test)]
    pub fn world(&self) -> &World {
        &self.world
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

    /// 模拟「恒星范围」拨到某一档（正式交互走左下角的过滤按钮）。
    #[cfg(test)]
    pub fn set_star_range(&mut self, ly: f64) {
        self.scene.star_max_ly = ly;
    }

    /// 恒星距离上限（测试断言用）。
    #[cfg(test)]
    pub fn star_max_ly(&self) -> f64 {
        self.scene.star_max_ly
    }

    /// 卫星 / 探测器开关（测试断言用）。
    #[cfg(test)]
    pub fn show_moons_probes(&self) -> (bool, bool) {
        (self.scene.show_moons, self.scene.show_probes)
    }

    /// 关掉卫星 / 探测器（正式交互走显示开关面板）。
    #[cfg(test)]
    pub fn set_show_moons_probes(&mut self, moons: bool, probes: bool) {
        self.scene.show_moons = moons;
        self.scene.show_probes = probes;
    }

    /// 上一帧的可点目标（测试断言用）。
    #[cfg(test)]
    pub fn hits(&self) -> &[draw::HitTarget] {
        &self.hits
    }

    /// 上一帧悬停卡片的矩形（测试断言用；None = 没弹）。
    #[cfg(test)]
    pub fn card_rect(&self) -> Option<Rect> {
        self.card_rect
    }

    /// 暴露面板矩形供测试测量。
    #[cfg(test)]
    pub fn panel_rects(&self) -> &[Rect] {
        &self.panel_rects
    }

    /// 纯净地图模式是否开启（测试断言用）。
    #[cfg(test)]
    pub fn clean_map(&self) -> bool {
        self.scene.clean_map
    }

    /// 搜索是否开着（测试断言用）。
    #[cfg(test)]
    pub fn search_open(&self) -> bool {
        self.search.is_some()
    }

    /// 当前查询串（测试断言用）。
    #[cfg(test)]
    pub fn search_query(&self) -> Option<&str> {
        self.search.as_ref().map(TypeSearch::query)
    }

    /// 当前选中的条目名（测试断言用）。
    #[cfg(test)]
    pub fn search_pick_name(&self) -> Option<&'static str> {
        self.search
            .as_ref()
            .map(|s| self.catalog.entry(s.pick()).name)
    }

    /// 当前结果条数（测试断言用）。
    #[cfg(test)]
    pub fn search_count(&self) -> usize {
        self.search.as_ref().map_or(0, TypeSearch::count)
    }

    /// 当前选中位置（测试断言用）。
    #[cfg(test)]
    pub fn search_sel(&self) -> usize {
        self.search.as_ref().map_or(0, TypeSearch::sel)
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
        // A1.3 首帧收尾：隐藏 loading 覆盖层（web.rs 内部幂等，桌面端不编译）
        #[cfg(target_arch = "wasm32")]
        crate::web::on_first_frame();

        let rect = ui.max_rect();

        // 画质档位：首帧补真实像素数 → 帧时自适应 → 推给渲染层。
        // 数据与搜索目录始终全量，只有每帧组装的绘制量随档位变化。
        let ppp = ui.ctx().pixels_per_point();
        let pixels =
            (f64::from(rect.width()) * f64::from(ppp) * f64::from(rect.height()) * f64::from(ppp))
                .max(0.0) as u64;
        self.governor.set_pixels(pixels);
        let frame_dt = ui.input(|i| i.unstable_dt);
        self.governor.observe(frame_dt);
        quality::set_tier(self.governor.tier());

        // ---------- 纯净地图模式（Tab）----------
        // 单键切换、不认长按连发；进纯净模式时收掉正在进行的搜索，
        // 免得 HUD 被藏起来后搜索还在后台吃按键。
        let toggle_clean = ui.input(|i| {
            i.events.iter().any(|e| {
                matches!(
                    e,
                    egui::Event::Key {
                        key: egui::Key::Tab,
                        pressed: true,
                        repeat: false,
                        ..
                    }
                )
            })
        });
        if toggle_clean {
            self.scene.clean_map = !self.scene.clean_map;
            if self.scene.clean_map {
                self.search = None;
                self.suppress_click = false;
            }
            // egui 把 Tab 当作焦点导航键。不清掉的话，退出纯净模式那一帧面板按钮
            // 会拿到焦点，下一次打字就被 focused().is_none() 挡住、搜索打不开。
            ui.ctx().memory_mut(|m| {
                if let Some(id) = m.focused() {
                    m.surrender_focus(id);
                }
                m.move_focus(egui::FocusDirection::None);
            });
            ui.ctx().request_repaint();
        }
        let clean_map = self.scene.clean_map;

        // ---------- 银河四季演示（F2）----------
        // 字母键被打字搜索占用，演示只能用功能键开关（面板里也有按钮）。
        // 打开时收掉搜索并退出纯净地图——演示自带完整界面，不需要再叠一层半透明面板。
        if ui.input(|i| i.key_pressed(egui::Key::F2)) {
            self.toggle_galaxy();
            ui.ctx().request_repaint();
        }
        let galaxy_open = self.galaxy.open;

        // ---------- 打字搜索 ----------
        // 必须抢在一切输入处理之前：导航键在这里被 consume_key 吃掉，
        // 后面的 key_pressed / 指针判断就读不到它们了。
        // 纯净模式 / 演示面板下不搜索——否则界面被盖住，按键却还在后台改查询串。
        let suppress_click = if clean_map || galaxy_open {
            false
        } else {
            self.handle_type_search(ui)
        };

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
                && !self.galaxy.open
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

        self.clock += f64::from(dt);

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
            && !self.galaxy.open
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
        // 面板上方的光标不算画布悬停（否则轨道名牌会从面板底下冒出来）。
        // 纯净模式连画布命中一起收起：悬停提示、轨道高亮、gizmo/方位牌/天体点击跳转
        // 全部不响应；拖拽环绕、方向键平移、滚轮缩放这类相机操作照常可用。
        let canvas_hover = if clean_map || galaxy_open || self.pointer_over_panel(hover) {
            None
        } else {
            hover
        };

        // 悬停到哪条轨道线：一帧只算一次，绘制高亮和点击跳转共用同一份结果
        // （右下角坐标系上方不算：那里交给 gizmo）
        let giz_rect = draw::gizmo(&self.camera, rect).rect;
        let orbit_hover = canvas_hover
            .filter(|p| {
                !giz_rect.contains(*p)
                    && !self.over_sun_hint(*p)
                    && draw::hit_at(&self.hits, *p).is_none()
            })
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
        // suppress_click：这一下是「用来点掉搜索」的，不该顺带跳转
        if !suppress_click
            && let Some(p) = canvas_hover
            && ui.input(|i| i.pointer.primary_clicked())
        {
            // 点太阳系方位牌 = 绕注视点转向太阳系；这一下不再当成点坐标系 / 轨道
            let mut turned = false;
            if let Some(h) = self.sun_hint.filter(|h| h.rect.contains(p)) {
                self.turn_to_sun(rect, h);
                turned = true;
            }
            let giz = !turned && self.gizmo_jump(rect, p);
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
                self.focus_body(focus);
            }
        }

        // 右键点星体（标签或标记）= 直接跳过去；右键拖拽仍然是平移，egui 自己区分
        if let Some(p) = canvas_hover {
            if draw::hit_at(&self.hits, p).is_some()
                || orbit_hover.is_some()
                || self.over_sun_hint(p)
            {
                // 可跳转的地方给个手型光标
                ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
            }
            if !suppress_click
                && ui.input(|i| i.pointer.secondary_clicked())
                && let Some(jump) = draw::hit_at(&self.hits, p).map(|h| h.jump)
            {
                self.scene.light_follow = false;
                self.apply_jump(jump);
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
        // 太阳系不在画面里：贴边画方位牌。面板矩形取上一帧的（这一帧的面板还没画），
        // 叠加坐标系和比例尺，方位牌别压在它们底下
        let mut obstacles: Vec<Rect> = self.panel_rects.clone();
        obstacles.push(draw::gizmo_rect(rect));
        if let Some(controls) = self.panel_rects.get(1) {
            let bar_y = (controls.min.y - 24.0).max(rect.min.y + 60.0);
            obstacles.push(Rect::from_min_max(
                Pos2::new(rect.min.x, bar_y - 12.0),
                Pos2::new(rect.min.x + 190.0, bar_y + 16.0),
            ));
        }
        // 方位牌也是叠加层，纯净模式下不画，并清掉上一帧的命中区
        self.sun_hint = if clean_map {
            None
        } else {
            draw::draw_sun_hint(
                &painter,
                &self.camera,
                rect,
                self.sun_pos(),
                &obstacles,
                canvas_hover,
            )
        };
        // 搜索里的选中项：屏幕内画呼吸圈，屏幕外画边缘箭头（跳之前先看得见目标）
        if let Some(pick) = self.search.as_ref().map(TypeSearch::pick) {
            typeahead::draw_target(
                &painter,
                &self.camera,
                rect,
                self.catalog.entry(pick),
                self.clock,
            );
        }

        // ---------- 悬停卡片 ----------
        // 悬停到天体标记或它的标签时，贴在旁边弹一张描述卡。纯净地图里不弹，
        // 卡片本身不可交互（鼠标穿得过去），不会挡住下一帧的命中判定。
        self.card_rect = None;
        if !clean_map
            && let Some(p) = canvas_hover
            && let Some(hit) = draw::hit_at(&self.hits, p)
            && let Some(card) = self.world.card(&hit.name)
        {
            // 卡片贴在「标记 + 名牌」的并集框外侧：光标可能落在标记上、也可能落在名牌上，
            // 只按其中一个框定位会把自己这半边的名牌压掉。
            let span = self
                .hits
                .iter()
                .filter(|h| h.name == hit.name)
                .fold(hit.rect, |acc, h| acc.union(h.rect));
            self.card_rect = Some(draw::hover_card(
                ui.ctx(),
                rect,
                hit.marker,
                span,
                &self.panel_rects,
                hit.rgb,
                &card,
            ));
        }
        let _ = ui.interact(rect, ui.scope_id().with("canvas"), Sense::click_and_drag());

        // ---------- 浮动面板 ----------
        let SolarApp {
            world,
            camera,
            scene,
            panel_rects,
            hits: _,
            sun_hint: _,
            list_open,
            light_speed,
            catalog,
            search,
            suppress_click: _,
            clock,
            governor,
            galaxy,
            selftest: _,
            card_rect: _,
        } = self;

        panel_rects.clear();
        let mut preset_clicked: Option<String> = None;
        let mut focus_clicked: Option<Jump> = None;
        let mut close_clicked = false;
        let mut galaxy_clicked = false;

        // 纯净地图：所有浮动面板、比例尺、搜索 HUD 都不画；panel_rects 已清空，
        // 整块画布都算地图，不被面板遮挡。演示面板打开时同理，整屏交给它。
        if !clean_map && !galaxy.open {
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
                            ui.with_layout(
                                egui::Layout::right_to_left(egui::Align::Center),
                                |ui| {
                                    if ui
                                        .small_button(egui::RichText::new("关闭 (Esc)").size(11.0))
                                        .clicked()
                                    {
                                        close_clicked = true;
                                    }
                                },
                            );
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
                                        egui::RichText::new(draw::light_reached(
                                            world,
                                            scene.light_t,
                                        ))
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
            // 从底边往上长：内容会随过滤/标签开关增加，固定 y 偏移早晚会把面板推出画面
            let r = egui::Area::new(Id::unique("controls"))
            .anchor(egui::Align2::LEFT_BOTTOM, egui::vec2(14.0, -12.0))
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
                    // 银河四季：黄道面 / 银道面的夹角与四季夜空里的银河（F2 同效）
                    if ui
                        .add(egui::Button::new(
                            egui::RichText::new("银河四季 (F2)").size(12.0),
                        ))
                        .on_hover_text(
                            "看黄道面与银道面 60.19° 的夹角、太阳一年两次穿过银道面，以及从上海看到的四季银河",
                        )
                        .clicked()
                    {
                        galaxy_clicked = true;
                    }
                    ui.add_space(6.0);
                    ui.label(egui::RichText::new("显示").color(SUB));
                    ui.horizontal_wrapped(|ui| {
                        for (on, label) in [
                            (&mut scene.show_sky, "星空"),
                            (&mut scene.show_membrane, "黄道膜"),
                            (&mut scene.show_orbits, "轨道"),
                            (&mut scene.show_labels, "标签"),
                            (&mut scene.show_moons, "卫星"),
                            (&mut scene.show_exoplanets, "系外行星"),
                            (&mut scene.show_stars, "恒星"),
                            (&mut scene.show_probes, "探测器"),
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
                    // ---- 过滤：决定「画什么」，和上面的开关同一层语义 ----
                    ui.add_space(4.0);
                    ui.horizontal_wrapped(|ui| {
                        ui.label(egui::RichText::new("恒星范围").size(11.0).color(SUB));
                        for (ly, name) in [
                            (f64::INFINITY, "全部"),
                            (100.0, "100 光年"),
                            (50.0, "50 光年"),
                            (25.0, "25 光年"),
                        ] {
                            let on = if ly.is_infinite() {
                                scene.star_max_ly.is_infinite()
                            } else {
                                (scene.star_max_ly - ly).abs() < 0.5
                            };
                            let resp = ui.selectable_label(on, egui::RichText::new(name).size(12.0));
                            if resp
                                .on_hover_text("只画这个距离以内的恒星，系外行星跟着母星一起进退")
                                .clicked()
                            {
                                scene.star_max_ly = ly;
                            }
                        }
                    });
                    ui.horizontal_wrapped(|ui| {
                        ui.label(egui::RichText::new("系外行星").size(11.0).color(SUB));
                        for (hz, name) in [(false, "全部"), (true, "仅宜居带")] {
                            let resp = ui.selectable_label(
                                scene.exo_hz_only == hz,
                                egui::RichText::new(name).size(12.0),
                            );
                            if resp
                                .on_hover_text("宜居带按入射通量 0.25–1.8 倍地球筛选")
                                .clicked()
                            {
                                scene.exo_hz_only = hz;
                            }
                        }
                    });
                    ui.horizontal_wrapped(|ui| {
                        ui.label(egui::RichText::new("标签").size(11.0).color(SUB));
                        for (pri, name, tip) in [
                            (99, "全部", "所有画面上的天体都带名字"),
                            (12, "主要", "收起小行星、卫星、目录星和次要系外行星的名字"),
                            (8, "行星级", "只留行星级（pri ≤ 8）、太阳与星系的名字"),
                        ] {
                            let resp = ui.selectable_label(
                                scene.label_pri == pri,
                                egui::RichText::new(name).size(12.0),
                            );
                            if resp.on_hover_text(tip).clicked() {
                                scene.label_pri = pri;
                            }
                        }
                    });
                    // ---- 画质：只改每帧绘制量，不改目录数据 ----
                    ui.horizontal_wrapped(|ui| {
                        ui.label(egui::RichText::new("画质").size(11.0).color(SUB));
                        for m in Mode::ALL {
                            let tip = if m == Mode::Auto {
                                let hw = governor.hardware();
                                format!(
                                    "按显卡、CPU 与屏幕像素自动定档，再按实际帧时微调\n当前 {} 核 · {:.1} M 像素 · 基准 {}",
                                    hw.parallelism,
                                    hw.pixels as f64 / 1e6,
                                    governor.base().label()
                                )
                            } else {
                                "锁死这一档，不再自动升降".to_string()
                            };
                            let resp = ui.selectable_label(
                                governor.mode() == m,
                                egui::RichText::new(m.label()).size(12.0),
                            );
                            if resp.on_hover_text(tip).clicked() {
                                governor.set_mode(m);
                                quality::set_tier(governor.tier());
                            }
                        }
                        if governor.mode() == Mode::Auto {
                            ui.label(
                                egui::RichText::new(format!("当前 {}", governor.tier().label()))
                                    .size(11.0)
                                    .color(SUB),
                            );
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
                            // 1亿×：3.17 光年/秒。比邻星 1.3 秒、天狼星 2.7 秒扫过，
                            // 45 光年的「邻近恒星」视野 14 秒走完——够看清光在走
                            (1e8, "1亿×"),
                            // 100亿×：317 光年/秒，到银心 2.7 万光年 84 秒
                            (1e10, "100亿×"),
                            // 1万亿×：3.17 万光年/秒，麦哲伦云 5 秒、仙女座 80 秒
                            (1e12, "1万亿×"),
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
                        egui::RichText::new(
                            "拖拽环绕 · Shift/右键平移 · 滚轮缩放 · 直接打字搜索天体 · Tab 纯净地图",
                        )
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
                    {
                        // 列表跟着过滤走：画面上看不到的，这里也不列，免得清单越滚越长
                        let mut parts: Vec<String> = Vec::new();
                        if !scene.show_stars {
                            parts.push("恒星已关".to_string());
                        } else if scene.star_max_ly.is_finite() {
                            parts.push(format!("恒星 ≤ {} 光年", scene.star_max_ly as u32));
                        }
                        if !scene.show_exoplanets {
                            parts.push("系外行星已关".to_string());
                        } else if scene.exo_hz_only {
                            parts.push("系外行星仅宜居带".to_string());
                        }
                        if !scene.show_probes {
                            parts.push("探测器已关".to_string());
                        }
                        if !parts.is_empty() {
                            ui.label(
                                egui::RichText::new(format!("已过滤：{}", parts.join(" · ")))
                                    .size(11.0)
                                    .color(SUB),
                            );
                        }
                    }
                    egui::ScrollArea::vertical()
                        // 给右下角的立体坐标系留出位置
                        .max_height((rect.height() - 300.0).max(200.0))
                        .auto_shrink([false, true])
                        .show(ui, |ui| {
                            let mut groups: Vec<ListGroup> = Vec::new();
                            let km = crate::world::AU_KM;
                            let body_jump = |pos: Vec3, r_km: f64| Jump::Body {
                                pos,
                                r_au: r_km / km,
                            };

                            groups.push((
                                "太阳与行星",
                                world
                                    .bodies
                                    .iter()
                                    .filter(|b| {
                                        matches!(
                                            b.cat,
                                            crate::world::Cat::Star | crate::world::Cat::Planet
                                        )
                                    })
                                    .map(|b| {
                                        (
                                            b.name.to_string(),
                                            fmt_dist(b.dist),
                                            b.rgb,
                                            body_jump(b.pos(), b.rkm),
                                        )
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
                                        (
                                            b.name.to_string(),
                                            fmt_dist(b.dist),
                                            b.rgb,
                                            body_jump(b.pos(), b.rkm),
                                        )
                                    })
                                    .collect(),
                            ));
                            groups.push((
                                "小行星",
                                world
                                    .bodies
                                    .iter()
                                    .filter(|b| b.cat == crate::world::Cat::Asteroid)
                                    .map(|b| {
                                        (
                                            b.name.to_string(),
                                            fmt_dist(b.dist),
                                            b.rgb,
                                            body_jump(b.pos(), b.rkm),
                                        )
                                    })
                                    .collect(),
                            ));
                            groups.push((
                                "大卫星",
                                world
                                    .moons
                                    .iter()
                                    .map(|m| {
                                        (
                                            m.name.to_string(),
                                            fmt_dist(m.a),
                                            m.rgb,
                                            body_jump(m.pos(), m.rkm),
                                        )
                                    })
                                    .collect(),
                            ));
                            groups.push((
                                "探测器",
                                world
                                    .probes
                                    .iter()
                                    .filter(|_| scene.show_probes)
                                    .map(|p| {
                                        (
                                            p.name.to_string(),
                                            fmt_dist(p.dist),
                                            p.rgb,
                                            // 探测器是点目标：跳过去停在固定距离
                                            Jump::Body {
                                                pos: p.pos(),
                                                r_au: 0.0,
                                            },
                                        )
                                    })
                                    .collect(),
                            ));
                            for (title, far) in [("邻近恒星", false), ("更远的地标", true)] {
                                groups.push((
                                    title,
                                    world
                                        .stars
                                        .iter()
                                        .filter(|s| s.far == far && scene.star_visible(s))
                                        .map(|s| {
                                            let n_planets = world
                                                .exoplanets
                                                .iter()
                                                .filter(|x| x.parent == s.name)
                                                .count();
                                            let sub = if n_planets > 0 {
                                                format!("{} · {} 颗行星", fmt_dist(s.dist_au()), n_planets)
                                            } else {
                                                fmt_dist(s.dist_au())
                                            };
                                            (
                                                s.name.to_string(),
                                                sub,
                                                s.rgb,
                                                body_jump(s.pos(), world.system_radius_au(s.name) * km),
                                            )
                                        })
                                        .collect(),
                                ));
                            }
                            // 系外行星：按宜居带与否分组（宜居带是「尤其关注」的那一档）
                            for (title, hz) in [("宜居带行星", true), ("其他系外行星", false)] {
                                groups.push((
                                    title,
                                    world
                                        .exoplanets
                                        .iter()
                                        .filter(|x| x.hz == hz && scene.exo_visible(x))
                                        .map(|x| {
                                            (
                                                x.name.to_string(),
                                                format!("距{} {}", x.parent, fmt_dist(x.a)),
                                                x.rgb,
                                                body_jump(x.pos(), x.rkm),
                                            )
                                        })
                                        .collect(),
                                ));
                            }
                            // 星系：银河系打头（我们自己那张盘），后面是河外星系
                            let mut galaxies_group: Vec<ListItem> = Vec::new();
                            let mw = &world.milky_way;
                            galaxies_group.push((
                                mw.name.to_string(),
                                format!("盘半径 {} 光年", group_thousands(mw.radius_ly().round() as u64)),
                                mw.rgb,
                                Jump::Galaxy {
                                    pos: mw.pos(),
                                    r_au: mw.radius_au(),
                                },
                            ));
                            galaxies_group.extend(world.galaxies.iter().map(|g| {
                                (
                                    g.name.to_string(),
                                    fmt_dist(g.dist_au()),
                                    g.rgb,
                                    Jump::Galaxy {
                                        pos: g.pos(),
                                        r_au: g.radius_au(),
                                    },
                                )
                            }));
                            groups.push(("星系", galaxies_group));

                            for (title, items) in groups {
                                ui.add_space(6.0);
                                ui.label(egui::RichText::new(title).size(11.0).color(SUB));
                                for (name, dist, rgb_c, jump) in items {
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
                                            .on_hover_text(format!(
                                                "{name} · {dist}（点击飞过去）"
                                            ));
                                        if resp.clicked() {
                                            focus_clicked = Some(jump);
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

            // 顶部居中的搜索 HUD：矩形并入面板区，指针落在上面时画布不响应悬停/点击
            if let Some(s) = search.as_ref() {
                let r = typeahead::hud(&ctx, catalog, s, *clock);
                panel_rects.push(r);
            }
        } // end if !clean_map

        // ---------- 银河四季演示面板 ----------
        // 最后画：用 Order::Foreground 的浮动区盖住画布与全部面板。
        // 矩形登记进 panel_rects，下一帧指针落在上面就不算画布，
        // 相机拖拽/滚轮/天体命中全部让路。
        if galaxy.open {
            let r = galaxy.ui(ui, rect);
            panel_rects.push(r);
        }
        if galaxy_clicked {
            galaxy.open = true;
            galaxy.set_playing(false);
            ui.ctx().request_repaint();
        }

        if let Some(key) = preset_clicked {
            self.apply_preset(&key, rect);
        }
        if let Some(jump) = focus_clicked {
            self.scene.light_follow = false;
            self.apply_jump(jump);
        }
        // Esc /「关闭」按钮（roadmap B2）：演示面板开着时，Esc 只关面板——
        // 桌面 kiosk 下「按一下 Esc 直接退出程序」不能把用户困在演示里再退一次。
        if esc && self.galaxy.open {
            self.galaxy.open = false;
            self.galaxy.set_playing(false);
            ui.ctx().request_repaint();
        } else if (esc || close_clicked)
            && let Some(action) = esc_action(
                cfg!(target_arch = "wasm32"),
                self.search.is_some(),
                !clean_map,
            )
        {
            match action {
                EscAction::Close => {
                    ui.ctx().send_viewport_cmd(egui::ViewportCommand::Close);
                }
                EscAction::CollapsePanel => {
                    self.scene.clean_map = true;
                    self.search = None;
                    ui.ctx().request_repaint();
                }
                EscAction::ExitFullscreen => {
                    #[cfg(target_arch = "wasm32")]
                    crate::web::exit_fullscreen();
                }
            }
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

        // 搜索开着时要每帧重画：选中环在呼吸、拒收时会闪红
        if self.scene.light_on || self.camera.flying || self.search.is_some() {
            ui.ctx().request_repaint();
        }
    }
}

pub(crate) fn panel_frame(style: &egui::Style) -> egui::Frame {
    let mut f = egui::Frame::popup(style);
    f.fill = Color32::from_rgba_unmultiplied(14, 18, 28, 228);
    f.stroke = egui::Stroke::new(1.0, Color32::from_rgba_unmultiplied(255, 255, 255, 32));
    f.corner_radius = egui::CornerRadius::same(10);
    f.inner_margin = egui::Margin::same(12);
    f
}

/// 搜索跳转放宽恒星范围时，snap 到上一个预设档（25 / 50 / 100 / 全部）。
/// 按钮行只有这四档；落到中间值会让四个按钮全灭，看起来像失控。
fn snap_star_ly(ly: f64) -> f64 {
    const PRESET_LY: [f64; 3] = [25.0, 50.0, 100.0];
    PRESET_LY
        .iter()
        .copied()
        .find(|p| ly <= *p)
        .unwrap_or(f64::INFINITY)
}
