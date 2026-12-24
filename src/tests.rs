//! 无头回归测试：把「点预设 → 相机飞行 → 3D 绘制」整条路径在无界面环境下跑一遍。
//!
//! 目的：复现点击「柯伊伯带」预设后的崩溃，并覆盖各尺度下的绘制边界情况。
//! 运行：`cargo test`

use eframe::egui::{self, Context, FullOutput, Pos2, RawInput, Rect, Vec2};

use crate::app::{EscAction, SolarApp, esc_action};
use crate::camera::{self, Camera};
use crate::draw::{self, Scene};
use crate::linalg::Vec3;
use crate::quality::{self, Governor, Hardware, Mode, Tier};
use crate::render3d;
use crate::world::{World, fmt_dist, fmt_light, group_thousands, nice_step};

const W: f32 = 1280.0;
const H: f32 = 820.0;

fn rect() -> Rect {
    Rect::from_min_size(Pos2::ZERO, Vec2::new(W, H))
}

/// 无头跑一帧完整 UI（画布 + 浮动面板），返回 egui 输出。
fn frame(ctx: &Context, app: &mut SolarApp, t: f64) -> FullOutput {
    let input = RawInput {
        screen_rect: Some(rect()),
        time: Some(t),
        predicted_dt: 1.0 / 60.0,
        ..Default::default()
    };
    ctx.run_ui(input, |ui| {
        app.tick(ui);
    })
}

/// 无头跑一帧，并做 tessellation —— tessellator 的 assert 就在这里暴露。
fn frame_and_tessellate(ctx: &Context, app: &mut SolarApp, t: f64) {
    let mut out = frame(ctx, app, t);
    let shapes = core::mem::take(&mut out.shapes);
    let prims = ctx.tessellate(shapes, out.pixels_per_point);
    out.textures_delta.clear();
    for (i, p) in prims.iter().enumerate() {
        assert!(
            p.clip_rect.is_finite(),
            "第 {i} 个图元 clip_rect 非有限: {:?}",
            p.clip_rect
        );
        if let egui::epaint::Primitive::Mesh(mesh) = &p.primitive {
            for v in &mesh.vertices {
                assert!(
                    v.pos.x.is_finite() && v.pos.y.is_finite(),
                    "第 {i} 个图元顶点非有限: {:?}",
                    v.pos
                );
            }
        }
    }
}

/// 只跑绘制层（不经 UI 面板），快速扫描尺度。
fn draw_only(camera: &Camera, scene: &Scene, world: &World) {
    let ctx = Context::default();
    let r = rect();
    let input = RawInput {
        screen_rect: Some(r),
        ..Default::default()
    };
    let mut out = ctx.run_ui(input, |ui| {
        draw::draw_scene(ui.painter(), camera, scene, world, r, None, None);
        draw::draw_scale_bar(ui.painter(), camera, r, r.max.y - 96.0);
    });
    let shapes = core::mem::take(&mut out.shapes);
    let prims = ctx.tessellate(shapes, out.pixels_per_point);
    out.textures_delta.clear();
    for p in &prims {
        if let egui::epaint::Primitive::Mesh(mesh) = &p.primitive {
            for v in &mesh.vertices {
                assert!(
                    v.pos.x.is_finite() && v.pos.y.is_finite(),
                    "绘制层顶点非有限: {:?}",
                    v.pos
                );
            }
        }
    }
}

/// 与 2D `View::fit_radius` 等价的 px/AU scale，用于 `merged_with_parent` 语义测试。
fn scale_for_radius(radius: f64) -> f64 {
    (rect().height().min(rect().width()) as f64) / 2.0 * 0.85 / radius.max(1e-12)
}

/// 只跑叠加层，收本帧所有可点目标的名字（过滤/标签类用例用）。
///
/// 标记总会进 `hits`，所以"名字在不在"等价于"画面上有没有这个天体"，
/// 不依赖标签有没有避开碰撞。
fn hit_names(camera: &Camera, scene: &Scene, world: &World) -> Vec<String> {
    let ctx = Context::default();
    let r = rect();
    let input = RawInput {
        screen_rect: Some(r),
        ..Default::default()
    };
    let mut names = Vec::new();
    let mut out = ctx.run_ui(input, |ui| {
        names.extend(
            draw::draw_scene(ui.painter(), camera, scene, world, r, None, None)
                .into_iter()
                .map(|h| h.name),
        );
    });
    out.textures_delta.clear();
    names
}

/* ============================ 崩溃复现：柯伊伯带 ============================ */

/// 用户报告：点击「柯伊伯带」预设后程序崩溃。
#[test]
fn kuiper_preset_click_does_not_crash() {
    let ctx = Context::default();
    let mut app = SolarApp::new_headless();
    app.apply_preset("kuiper", rect());
    for i in 0..210 {
        frame_and_tessellate(&ctx, &mut app, i as f64 / 60.0);
    }
}

/// 从任意预设切到柯伊伯带也不得崩（独立 Context 避免 Area 状态泄漏）。
#[test]
fn switch_to_kuiper_from_each_preset() {
    for (key, _, _) in crate::app::PRESETS {
        let ctx = Context::default();
        let mut app = SolarApp::new_headless();
        app.apply_preset(key, rect());
        for i in 0..30 {
            frame_and_tessellate(&ctx, &mut app, i as f64 / 60.0);
        }
        app.apply_preset("kuiper", rect());
        for i in 30..120 {
            frame_and_tessellate(&ctx, &mut app, i as f64 / 60.0);
        }
    }
}

/// 所有预设各自跑一遍完整帧序列（每个预设独立 Context，避免 Area 状态跨实例泄漏）。
#[test]
fn all_presets_do_not_crash() {
    for (key, _, _) in crate::app::PRESETS {
        let ctx = Context::default();
        let mut app = SolarApp::new_headless();
        app.apply_preset(key, rect());
        for i in 0..90 {
            frame_and_tessellate(&ctx, &mut app, i as f64 / 60.0);
        }
    }
}

/* ============================ 全尺度 / 全开关扫描 ============================ */

/// 全尺度扫描（相机距离从最远推到最近）。
#[test]
fn sweep_all_scales_no_crash() {
    let world = World::new();
    let scene = Scene::default();
    let mut steps = 0;
    let mut dist = camera::DIST_MAX;
    while dist >= camera::DIST_MIN {
        let cam = Camera::from_pose(Vec3::ZERO, 2.30, 45.0_f64.to_radians(), dist);
        draw_only(&cam, &scene, &world);
        dist *= 0.5;
        steps += 1;
        assert!(steps < 500, "尺度扫描步数失控");
    }
}

/// 显示开关全组合 × 若干尺度。
#[test]
fn toggle_matrix_no_crash() {
    let world = World::new();
    let dists = [
        camera::DIST_MAX,
        1e6,
        1e3,
        10.0,
        1.0,
        Camera::dist_for_radius(52.0),
        Camera::dist_for_radius(1.6),
        Camera::dist_for_radius(0.0066),
        camera::DIST_MIN * 2.0,
    ];
    for orbits in [false, true] {
        for labels in [false, true] {
            for moons in [false, true] {
                for true_size in [false, true] {
                    for light in [false, true] {
                        for sky in [false, true] {
                            // 过滤两档：全开 vs 收紧（近邻恒星 + 仅宜居带 + 行星级标签）
                            for tight in [false, true] {
                                let scene = Scene {
                                    show_sky: sky,
                                    show_orbits: orbits,
                                    show_labels: labels,
                                    show_moons: moons,
                                    show_exoplanets: true,
                                    show_stars: !tight,
                                    show_probes: !tight,
                                    star_max_ly: if tight { 25.0 } else { f64::INFINITY },
                                    exo_hz_only: tight,
                                    label_pri: if tight { 8 } else { 99 },
                                    show_membrane: true,
                                    true_size,
                                    light_on: light,
                                    light_t: if light { 5.0 } else { 0.0 },
                                    light_follow: false,
                                    light_paused: false,
                                    clean_map: false,
                                };
                                for &d in &dists {
                                    let cam = Camera::from_pose(
                                        Vec3::ZERO,
                                        2.30,
                                        45.0_f64.to_radians(),
                                        d,
                                    );
                                    draw_only(&cam, &scene, &world);
                                }
                            }
                        }
                    }
                }
            }
        }
    }
}

/// 自动跟踪：光圈变大时拉远视角；鼠标拖动退出；再开启重新限制回光圈。
#[test]
fn light_follow_tracks_then_yields_to_drag() {
    let ctx = Context::default();
    let mut app = SolarApp::new_headless();
    frame_events(&ctx, &mut app, 0.0, Vec::new());
    let d_before = app.camera_state().dist;

    // 光圈半径 ~200 AU，远超当前视野 → 跟踪应接管并把相机拉远
    app.set_light_demo(true, true, 100_000.0);
    frame_events(&ctx, &mut app, 1.0 / 60.0, Vec::new());
    let d_track = app.camera_state().dist;
    assert!(
        d_track > d_before,
        "跟踪应拉远相机: {d_before} -> {d_track}"
    );
    assert!(app.light_follow(), "此时应处于跟踪状态");

    // 画布上拖一下 → 用户接管，跟踪退出
    let start = rect().center();
    frame_events(&ctx, &mut app, 2.0 / 60.0, press_at(start));
    frame_events(
        &ctx,
        &mut app,
        3.0 / 60.0,
        vec![egui::Event::PointerMoved(start + Vec2::new(60.0, 0.0))],
    );
    assert!(!app.light_follow(), "鼠标拖动应退出自动跟踪");
    let d_manual = app.camera_state().dist;

    let release = vec![egui::Event::PointerButton {
        pos: start + Vec2::new(60.0, 0.0),
        button: egui::PointerButton::Primary,
        pressed: false,
        modifiers: Default::default(),
    }];
    frame_events(&ctx, &mut app, 4.0 / 60.0, release);
    app.set_light_demo(true, false, 200_000.0); // 光圈继续暴涨
    frame_events(&ctx, &mut app, 5.0 / 60.0, Vec::new());
    assert!(
        (app.camera_state().dist - d_manual).abs() < 1e-6,
        "退出后不该再被光圈牵引"
    );

    // 再点一次（测试钩子模拟按钮重开）→ 重新把光圈限制回屏幕内
    app.set_light_demo(true, true, 200_000.0);
    frame_events(&ctx, &mut app, 6.0 / 60.0, Vec::new());
    assert!(
        app.camera_state().dist > d_manual,
        "重新开启应立即拉远到光圈外"
    );
}

/// 暂停冻结光行时间但保留光膜；继续后从暂停处接着走。
#[test]
fn pause_freezes_light_time_and_resume_continues() {
    let ctx = Context::default();
    let mut app = SolarApp::new_headless();
    app.set_light_demo(true, false, 1000.0);
    frame_events(&ctx, &mut app, 0.0, Vec::new());
    let running = app.light_t();
    assert!(running > 1000.0, "未暂停时光行时间应增长");

    app.set_light_paused(true);
    frame_events(&ctx, &mut app, 0.5, Vec::new());
    let frozen = app.light_t();
    for i in 1..4 {
        frame_events(&ctx, &mut app, 0.5 + i as f64, Vec::new());
    }
    assert!(
        (app.light_t() - frozen).abs() < 1e-9,
        "暂停期间光行时间必须不变: {frozen} -> {}",
        app.light_t()
    );

    app.set_light_paused(false);
    frame_events(&ctx, &mut app, 5.0, Vec::new());
    assert!(
        app.light_t() > frozen,
        "继续后应从暂停处接着增长: {frozen} -> {}",
        app.light_t()
    );
}

/// 面板上的「暂停/继续」按钮可真实点击，文案随状态切换。
#[test]
fn pause_button_toggles_label() {
    let ctx = Context::default();
    let mut app = SolarApp::new_headless();
    frame_events(&ctx, &mut app, 0.0, Vec::new());
    let out = frame_events(&ctx, &mut app, 0.5, Vec::new());
    let btn = out
        .shapes
        .iter()
        .find_map(|s| {
            if let egui::Shape::Text(t) = &s.shape
                && t.galley.text().contains("暂停")
            {
                return Some(t.pos + t.galley.size() * 0.5);
            }
            None
        })
        .expect("控制面板应绘制「暂停」按钮");
    let press = |p: Pos2, down: bool| {
        vec![
            egui::Event::PointerMoved(p),
            egui::Event::PointerButton {
                pos: p,
                button: egui::PointerButton::Primary,
                pressed: down,
                modifiers: Default::default(),
            },
        ]
    };
    frame_events(&ctx, &mut app, 1.0, press(btn, true));
    frame_events(&ctx, &mut app, 1.5, press(btn, false));
    assert!(app.light_paused(), "点「暂停」应进入暂停");

    // 暂停后按钮文案变成「继续」，点它恢复
    let out = frame_events(&ctx, &mut app, 2.0, Vec::new());
    let resume = out
        .shapes
        .iter()
        .find_map(|s| {
            if let egui::Shape::Text(t) = &s.shape
                && t.galley.text().contains("继续")
            {
                return Some(t.pos + t.galley.size() * 0.5);
            }
            None
        })
        .expect("暂停后按钮应显示「继续」");
    frame_events(&ctx, &mut app, 2.5, press(resume, true));
    frame_events(&ctx, &mut app, 3.0, press(resume, false));
    assert!(!app.light_paused(), "点「继续」应恢复播放");
}

/// 「自动跟踪」按钮本身可点击，且面板点击不该被当成画布拖动而立刻退出。
#[test]
fn auto_tracking_button_toggles_without_canvas_drag() {
    let ctx = Context::default();
    let mut app = SolarApp::new_headless();
    frame_events(&ctx, &mut app, 0.0, Vec::new());
    let out = frame_events(&ctx, &mut app, 0.5, Vec::new());
    assert!(!app.light_follow());
    let btn = out
        .shapes
        .iter()
        .find_map(|s| {
            if let egui::Shape::Text(t) = &s.shape
                && t.galley.text().contains("自动跟踪")
            {
                return Some(t.pos + t.galley.size() * 0.5);
            }
            None
        })
        .expect("控制面板应绘制「自动跟踪」按钮文字");

    let press = |p: Pos2, down: bool| {
        vec![
            egui::Event::PointerMoved(p),
            egui::Event::PointerButton {
                pos: p,
                button: egui::PointerButton::Primary,
                pressed: down,
                modifiers: Default::default(),
            },
        ]
    };
    frame_events(&ctx, &mut app, 1.0, press(btn, true));
    frame_events(&ctx, &mut app, 1.5, press(btn, false));
    assert!(
        app.light_follow(),
        "点面板按钮应开启自动跟踪，且不该被画布拖动检测立刻关掉"
    );
}

/// 光速演示：光圈扫过所有尺度。
#[test]
fn light_demo_all_scales_no_crash() {
    let world = World::new();
    let mut scene = Scene {
        light_on: true,
        ..Scene::default()
    };
    let dists = [1e-2, 1.0, 52.0, 1e4, 1e8];
    for &d in &dists {
        for k in 0..40 {
            scene.light_t = k as f64 * 200.0;
            let cam = Camera::from_pose(Vec3::ZERO, 2.30, 45.0_f64.to_radians(), d);
            draw_only(&cam, &scene, &world);
        }
    }
}

/// 光速演示画的是半透明圆盘（6 顶点 + 半径），不是圆环线；且不受黄道膜开关/近景剔除影响。
#[test]
fn light_disk_quad_independent_of_membrane() {
    use crate::world::C_AU_PER_S;
    let world = World::new();
    let cam = Camera::from_pose(Vec3::ZERO, 2.30, 45.0_f64.to_radians(), 52.0);
    let light_t = 3600.0; // 1 小时 → 约 7 AU，落在 52 AU 视野内
    let mut scene = Scene {
        light_on: true,
        light_t,
        ..Default::default()
    };
    // 关掉黄道膜，光速盘仍要在
    scene.show_membrane = false;
    let sd = draw::build_scene(&cam, &scene, &world, rect(), 720.0);
    assert_eq!(
        sd.light_disk_verts.len(),
        6,
        "光速盘应为两个三角形共 6 个顶点"
    );
    assert!(sd.membrane_verts.is_empty(), "黄道膜已关，不该有膜几何");
    assert!(
        (sd.light_r - light_t * C_AU_PER_S).abs() < 1e-9,
        "半径应随光行时间增长"
    );
    for v in &sd.light_disk_verts {
        assert!(
            v.pos.iter().all(|c| c.is_finite()),
            "盘顶点非有限: {:?}",
            v.pos
        );
    }
    // 近景特写（黄道膜被剔除）光速盘照样画；用极早时刻让盘半径落在近景视野内
    let close = Camera::from_pose(Vec3::ZERO, 2.30, 45.0_f64.to_radians(), 5.7e-4);
    let mut close_scene = Scene {
        light_t: 0.01 / C_AU_PER_S, // 盘半径 0.01 AU，与近景视野同量级
        ..scene
    };
    close_scene.show_membrane = true; // 该近景下黄道膜会被剔除，反证盘独立于它
    let sd_close = draw::build_scene(&close, &close_scene, &world, rect(), 720.0);
    assert!(sd_close.membrane_verts.is_empty(), "近景黄道膜应被剔除");
    assert_eq!(sd_close.light_disk_verts.len(), 6, "近景也该画光速盘");
    // 关闭演示则完全无几何
    scene.light_on = false;
    let sd_off = draw::build_scene(&cam, &scene, &world, rect(), 720.0);
    assert!(sd_off.light_disk_verts.is_empty(), "关闭演示不该有盘几何");
    assert_eq!(sd_off.light_r, 0.0);
}

/// 平移到极端位置再绘制（注视点远离原点）。
#[test]
fn extreme_pan_no_crash() {
    let world = World::new();
    let scene = Scene::default();
    let dist = Camera::dist_for_radius(52.0);
    for &(tx, ty, tz) in &[
        (0.0, 0.0, 0.0),
        (1e6, 1e6, 0.0),
        (-1e6, -1e6, 0.0),
        (1e9, 0.0, 0.0),
        (0.0, -1e9, 0.0),
        (1e12, 1e12, 1e6),
    ] {
        let cam = Camera::from_pose(Vec3::new(tx, ty, tz), 2.30, 45.0_f64.to_radians(), dist);
        draw_only(&cam, &scene, &world);
    }
}

/* ============================ 区域带 / 世界数据 ============================ */

/// 区域带在各尺度下不得产生非有限几何。
#[test]
fn zones_at_all_scales() {
    let world = World::new();
    let scene = Scene {
        show_sky: false,
        ..Scene::default()
    };
    let dists = [1e-3, 1.0, 52.0, 1e4, 1e8];
    for &d in &dists {
        let cam = Camera::from_pose(Vec3::ZERO, 0.0, 45.0_f64.to_radians(), d);
        draw_only(&cam, &scene, &world);
    }
}

/// 黄道膜：开启时恰好 6 个顶点（两个三角形）且全为有限值，关闭时无几何。
#[test]
fn membrane_quad_pushed_only_when_enabled() {
    let world = World::new();
    let cam = Camera::from_pose(Vec3::ZERO, 2.30, 45.0_f64.to_radians(), 52.0);
    let mut scene = Scene {
        show_membrane: true,
        ..Default::default()
    };
    let sd = draw::build_scene(&cam, &scene, &world, rect(), 720.0);
    assert_eq!(
        sd.membrane_verts.len(),
        6,
        "黄道膜应为两个三角形共 6 个顶点"
    );
    for v in &sd.membrane_verts {
        assert!(
            v.pos.iter().all(|c| c.is_finite()),
            "膜顶点不得为非有限值: {:?}",
            v.pos
        );
    }
    scene.show_membrane = false;
    let sd2 = draw::build_scene(&cam, &scene, &world, rect(), 720.0);
    assert!(sd2.membrane_verts.is_empty(), "关闭后不应有膜几何");
}

/// 近景特写不画黄道膜：相机贴到天体跟前时，那张 ±2400 AU 的巨幅薄纱只会糊屏。
#[test]
fn membrane_hidden_at_close_range() {
    let world = World::new();
    let scene = Scene {
        show_membrane: true,
        ..Default::default()
    };
    let far = Camera::from_pose(Vec3::ZERO, 2.30, 45.0_f64.to_radians(), 52.0);
    assert_eq!(
        draw::build_scene(&far, &scene, &world, rect(), 720.0)
            .membrane_verts
            .len(),
        6,
        "远景应照常画膜"
    );
    // 地球特写距离（≈13 个地球半径）
    let close = Camera::from_pose(Vec3::ZERO, 2.30, 45.0_f64.to_radians(), 5.7e-4);
    assert!(
        draw::build_scene(&close, &scene, &world, rect(), 720.0)
            .membrane_verts
            .is_empty(),
        "近景不该再画膜"
    );
}

/// 表面样式：地球独一份，岩石/气态按类别分派，太阳保持纯色。
#[test]
fn body_surface_styles_are_mapped() {
    assert_eq!(draw::body_style("earth"), 1.0, "地球应走地球型表面");
    for id in ["mercury", "venus", "mars", "pluto", "ceres", "eris"] {
        assert_eq!(draw::body_style(id), 2.0, "{id} 应走岩石型");
    }
    for id in ["jupiter", "saturn", "uranus", "neptune"] {
        assert_eq!(draw::body_style(id), 3.0, "{id} 应走气态带纹");
    }
    assert_eq!(draw::body_style("sun"), 0.0, "太阳保持纯色+自发光");
    assert_eq!(draw::moon_style("月球"), 2.0, "卫星走岩石型");
}

/// 球体实例带得动样式：有没有图案只改着色，不改位置/半径。
#[test]
fn sphere_instances_carry_style() {
    let mut sd = render3d::SceneData::new(crate::linalg::Mat4::IDENTITY, Vec3::ZERO, 640, 480);
    sd.push_sphere(Vec3::new(1.0, 0.0, 0.0), 0.5, [10, 20, 30], 0.0);
    sd.push_sphere_styled(Vec3::new(2.0, 0.0, 0.0), 0.5, [10, 20, 30], 0.0, 2.0);
    assert_eq!(sd.spheres.len(), 2);
    assert_eq!(sd.spheres[0].style_pad[0], 0.0, "普通球体样式应为 0");
    assert_eq!(sd.spheres[1].style_pad[0], 2.0, "样式应从参数带进去");
    assert_eq!(
        sd.spheres[0].pos_radius[3], sd.spheres[1].pos_radius[3],
        "样式不得影响半径"
    );
    assert_eq!(
        sd.spheres[0].color_emissive, sd.spheres[1].color_emissive,
        "样式不得影响底色"
    );
}

/// 亚像素标记：真实半径越大标记越大（严格单调），且内行星不再是一个像素点。
#[test]
fn true_mark_size_is_monotonic_and_visible() {
    let au_km = crate::world::AU_KM;
    let sun = draw::true_mark_px(695_700.0 / au_km);
    let jupiter = draw::true_mark_px(69_911.0 / au_km);
    let earth = draw::true_mark_px(6_371.0 / au_km);
    let mercury = draw::true_mark_px(2_440.0 / au_km);
    let ceres = draw::true_mark_px(470.0 / au_km);
    assert!(
        sun > jupiter && jupiter > earth && earth > mercury && mercury > ceres,
        "标记尺寸次序不得反转: {sun} {jupiter} {earth} {mercury} {ceres}"
    );
    assert!(earth >= 2.0, "地球标记至少 2px 半径，实际 {earth}");
    assert!(sun <= 3.6, "太阳标记别大过头，实际 {sun}");
}

/// 每颗卫星的母星必须存在。
#[test]
fn moon_parents_exist() {
    let w = World::new();
    for m in &w.moons {
        assert!(
            w.bodies.iter().any(|b| b.id == m.parent),
            "卫星 {} 的母星 {} 不存在",
            m.name,
            m.parent
        );
    }
}

/// 所有天体坐标必须有限。
#[test]
fn all_positions_finite() {
    let w = World::new();
    for b in &w.bodies {
        assert!(
            b.x.is_finite() && b.y.is_finite() && b.z.is_finite(),
            "{}",
            b.name
        );
    }
    for m in &w.moons {
        assert!(
            m.x.is_finite() && m.y.is_finite() && m.z.is_finite(),
            "{}",
            m.name
        );
    }
    for s in &w.stars {
        assert!(
            s.x.is_finite() && s.y.is_finite() && s.z.is_finite(),
            "{}",
            s.name
        );
    }
}

/* ============================ 格式化 ============================ */

#[test]
fn fmt_dist_edge_cases() {
    for v in [0.0, 1e-9, 1e-3, 1.0, 1e3, 1e6, 1e9, f64::NAN, f64::INFINITY] {
        let s = fmt_dist(v);
        assert!(!s.is_empty(), "fmt_dist({v}) 为空");
    }
}

#[test]
fn fmt_light_edge_cases() {
    for v in [0.0, 1e-9, 1.0, 60.0, 3600.0, 86400.0, 1e7, f64::NAN] {
        let s = fmt_light(v);
        assert!(!s.is_empty(), "fmt_light({v}) 为空");
    }
}

#[test]
fn group_thousands_edge_cases() {
    assert_eq!(group_thousands(0), "0");
    assert_eq!(group_thousands(999), "999");
    assert_eq!(group_thousands(1000), "1,000");
    assert_eq!(group_thousands(1234567), "1,234,567");
}

#[test]
fn nice_step_edge_cases() {
    for v in [0.0, 1e-20, 1.0, 1234.5, 1e9, f64::NAN] {
        let s = nice_step(v);
        if v.is_finite() && v > 0.0 {
            assert!(s.is_finite() && s > 0.0, "nice_step({v}) = {s}");
        }
    }
}

/* ============================ 相机 / 预设 ============================ */

/// 柯伊伯带预设的相机距离是有限值且收敛。
#[test]
fn kuiper_target_scale_valid() {
    let mut app = SolarApp::new_headless();
    app.apply_preset("kuiper", rect());
    let c = app.camera_state();
    assert!(
        c.fly_dist.is_finite() && c.fly_dist > 0.0,
        "fly_dist 非正有限"
    );
    let ctx = Context::default();
    for i in 0..180 {
        let mut out = frame(&ctx, &mut app, i as f64 / 60.0);
        out.textures_delta.clear();
    }
    let c = app.camera_state();
    assert!(!c.flying, "飞行未结束");
    assert!(
        (c.dist - c.fly_dist).abs() < 1e-6 * c.fly_dist.max(1.0),
        "动画未收敛: dist={} fly_dist={}",
        c.dist,
        c.fly_dist
    );
}

/// 不同画布比例下预设不得崩。
#[test]
fn kuiper_preset_on_odd_canvas_sizes() {
    let sizes = [
        (320.0, 240.0),
        (640.0, 480.0),
        (920.0, 620.0),
        (1920.0, 1080.0),
        (2560.0, 720.0),
        (600.0, 1400.0),
        (260.0, 900.0),
        (3840.0, 2160.0),
    ];
    for (w, h) in sizes {
        let ctx = Context::default();
        let mut app = SolarApp::new_headless();
        app.apply_preset("kuiper", Rect::from_min_size(Pos2::ZERO, Vec2::new(w, h)));
        for _ in 0..120 {
            let mut out = frame(&ctx, &mut app, 0.0);
            out.textures_delta.clear();
        }
    }
}

/// 超宽/超窄画布下的全尺度扫描。
#[test]
fn sweep_scales_on_varied_rects() {
    let world = World::new();
    let scene = Scene::default();
    let rects = [
        Rect::from_min_size(Pos2::ZERO, Vec2::new(320.0, 240.0)),
        Rect::from_min_size(Pos2::ZERO, Vec2::new(2560.0, 720.0)),
        Rect::from_min_size(Pos2::ZERO, Vec2::new(260.0, 900.0)),
        Rect::from_min_size(Pos2::new(100.0, 50.0), Vec2::new(800.0, 600.0)),
    ];
    for r in rects {
        let ctx = Context::default();
        let mut dist = camera::DIST_MAX;
        let mut steps = 0;
        while dist >= camera::DIST_MIN {
            let cam = Camera::from_pose(Vec3::ZERO, 2.30, 45.0_f64.to_radians(), dist);
            let input = RawInput {
                screen_rect: Some(r),
                ..Default::default()
            };
            let mut out = ctx.run_ui(input, |ui| {
                draw::draw_scene(ui.painter(), &cam, &scene, &world, r, None, None);
            });
            let shapes = core::mem::take(&mut out.shapes);
            let prims = ctx.tessellate(shapes, out.pixels_per_point);
            out.textures_delta.clear();
            for p in &prims {
                if let egui::epaint::Primitive::Mesh(mesh) = &p.primitive {
                    for v in &mesh.vertices {
                        assert!(v.pos.x.is_finite() && v.pos.y.is_finite());
                    }
                }
            }
            dist *= 0.4;
            steps += 1;
            assert!(steps < 200, "变尺寸扫描步数失控");
        }
    }
}

/* ============================ 面板几何回归 ============================ */

/// 面板几何回归：定宽 + 比例尺不被面板遮挡。
#[test]
fn panel_geometry_report() {
    let ctx = Context::default();
    let mut app = SolarApp::new_headless();
    let mut out = frame(&ctx, &mut app, 0.0);
    out.textures_delta.clear();
    let mut out = frame(&ctx, &mut app, 1.0 / 60.0);
    out.textures_delta.clear();

    let r = rect();
    let rects = app.panel_rects();
    assert_eq!(rects.len(), 3, "应有读数/控制/列表三块面板");
    let (readout, controls, list) = (rects[0], rects[1], rects[2]);

    let readout_w = 280.0 + 24.0 + 2.0;
    let list_w = 232.0 + 24.0 + 2.0;
    assert!(
        readout.width() <= readout_w + 1.0,
        "读数面板宽 {}，应定宽 {readout_w}",
        readout.width()
    );
    assert!(
        list.width() <= list_w + 1.0,
        "列表面板宽 {}，应定宽 {list_w}",
        list.width()
    );

    let bar_y = (controls.min.y - 24.0).max(r.min.y + 60.0);
    let bar_anchor = Pos2::new(r.min.x + 16.0, bar_y);
    for (i, p) in rects.iter().enumerate() {
        assert!(
            !p.contains(bar_anchor),
            "panel[{i}] {p:?} 覆盖了比例尺锚点 {bar_anchor:?}"
        );
    }
}

/// 比例尺标签不得重复单位。
#[test]
fn scale_bar_label_no_duplicated_unit() {
    for len in [
        crate::world::LY_AU,
        crate::world::LY_AU * 10.0,
        2_007_000_000.0,
    ] {
        let s = crate::draw::scale_bar_label(len);
        assert_eq!(s.matches("光年").count(), 1, "len={len}: 单位重复 -> {s}");
        assert!(!s.contains('（'), "len={len}: 不应有括号 -> {s}");
    }
    for len in [3162.0_f64, 10_000.0, 30_000.0] {
        let s = crate::draw::scale_bar_label(len);
        assert_eq!(s.matches("光年").count(), 1, "len={len}: 单位重复 -> {s}");
    }
    assert_eq!(crate::draw::scale_bar_label(crate::world::LY_AU), "1 光年");
    assert_eq!(
        crate::draw::scale_bar_label(10_000.0),
        "1 万 AU（0.16 光年）"
    );
    let near = crate::draw::scale_bar_label(crate::world::LY_AU * 0.99);
    assert!(near.contains("万 AU") && near.contains("光年"), "{near}");
    let s = crate::draw::scale_bar_label(30.5);
    assert!(s.starts_with("30.5 AU（光走 "), "{s}");
}

/* ============================ 拖拽与焦点 ============================ */

fn frame_events(ctx: &Context, app: &mut SolarApp, t: f64, events: Vec<egui::Event>) -> FullOutput {
    let input = RawInput {
        screen_rect: Some(rect()),
        time: Some(t),
        predicted_dt: 1.0 / 60.0,
        events,
        ..Default::default()
    };
    let mut out = ctx.run_ui(input, |ui| app.tick(ui));
    out.textures_delta.clear();
    out
}

fn press_at(pos: Pos2) -> Vec<egui::Event> {
    vec![
        egui::Event::PointerMoved(pos),
        egui::Event::PointerButton {
            pos,
            button: egui::PointerButton::Primary,
            pressed: true,
            modifiers: Default::default(),
        },
    ]
}

/// 左键拖拽 = 环绕（yaw/pitch 变化）；方向键 = 平移（target 变化）。
#[test]
fn drag_on_canvas_orbits_and_keys_pan() {
    let ctx = Context::default();
    let mut app = SolarApp::new_headless();
    for i in 0..4 {
        frame_events(&ctx, &mut app, i as f64 / 60.0, Vec::new());
    }
    let start = rect().center();

    // 左键拖拽 → yaw 变化
    frame_events(
        &ctx,
        &mut app,
        4.0 / 60.0,
        vec![egui::Event::PointerMoved(start)],
    );
    let yaw0 = app.camera_state().yaw;
    frame_events(&ctx, &mut app, 5.0 / 60.0, press_at(start));
    frame_events(
        &ctx,
        &mut app,
        6.0 / 60.0,
        vec![egui::Event::PointerMoved(start + Vec2::new(80.0, 0.0))],
    );
    let yaw1 = app.camera_state().yaw;
    assert!(
        (yaw1 - yaw0).abs() > 1e-4,
        "左键拖拽应环绕: yaw {yaw0} -> {yaw1}"
    );

    // 方向键 → target 变化
    let t0 = app.camera_state().target;
    frame_events(
        &ctx,
        &mut app,
        7.0 / 60.0,
        vec![egui::Event::Key {
            key: egui::Key::ArrowLeft,
            physical_key: None,
            pressed: true,
            repeat: false,
            modifiers: Default::default(),
        }],
    );
    let t1 = app.camera_state().target;
    assert!(
        (t1 - t0).length() > 1e-9,
        "方向键应平移: target {t0:?} -> {t1:?}"
    );
}

/// 从面板上按下再拖到画布：不该环绕或平移。
#[test]
fn drag_from_panel_does_not_pan() {
    let ctx = Context::default();
    let mut app = SolarApp::new_headless();
    for i in 0..4 {
        frame_events(&ctx, &mut app, i as f64 / 60.0, Vec::new());
    }
    let panel_pos = app.panel_rects()[0].center();
    frame_events(
        &ctx,
        &mut app,
        4.0 / 60.0,
        vec![egui::Event::PointerMoved(panel_pos)],
    );
    let target0 = app.camera_state().target;
    let yaw0 = app.camera_state().yaw;
    frame_events(&ctx, &mut app, 5.0 / 60.0, press_at(panel_pos));
    frame_events(
        &ctx,
        &mut app,
        6.0 / 60.0,
        vec![egui::Event::PointerMoved(panel_pos + Vec2::new(80.0, 60.0))],
    );
    let target1 = app.camera_state().target;
    let yaw1 = app.camera_state().yaw;
    assert!(
        (target1 - target0).length() < 1e-9,
        "从面板拖动不该平移: {target0:?} -> {target1:?}"
    );
    assert!(
        (yaw1 - yaw0).abs() < 1e-9,
        "从面板拖动不该环绕: {yaw0} -> {yaw1}"
    );
}

/// 点列表里的天体 / 右键星体：相机贴到天体跟前，而不是远远看着一个点。
#[test]
fn focus_body_zooms_onto_the_body() {
    let world = World::new();
    let jupiter = world.body("jupiter");
    let r = rect();
    let mut app = SolarApp::new_headless();
    app.focus_body(jupiter.pos());
    let c = app.camera_state();
    assert!(
        (c.fly_target - jupiter.pos()).length() < 1e-9,
        "注视点应就是天体本身: {:?} vs {:?}",
        c.fly_target,
        jupiter.pos()
    );

    // 距离应让真实半径占半高的 FOCUS_VIEW_FRAC
    let r_true = jupiter.rkm / crate::world::AU_KM;
    let want = r_true / (crate::app::FOCUS_VIEW_FRAC * (camera::FOV_Y * 0.5).tan());
    assert!(
        (c.fly_dist - want).abs() < want * 1e-9,
        "跳转距离 {:.3e} 应等于 {:.3e}",
        c.fly_dist,
        want
    );

    // 换算成角直径：米粒大的点变成半个屏高的球
    let px = render3d::unit_sphere_radius_px(r_true, c.fly_dist, r.height() as f64);
    let want_px = crate::app::FOCUS_VIEW_FRAC * r.height() as f64 * 0.5;
    assert!(
        (px - want_px).abs() < want_px * 0.02,
        "木星半径应占半高 {:.1}px，实际 {px:.1}px",
        want_px
    );
}

/// 小卫星（半径十几公里）也得跳到跟前：允许比滚轮下限更近，但不进表面。
#[test]
fn focus_works_for_tiny_moons() {
    let r = rect();
    let mut app = SolarApp::new_headless();
    // 与 app 同一时刻取卫星（A0.4 后位置按 days 求值，focus_body 按位置认天体）
    let (moon_name, moon_pos, moon_rkm) = {
        let m = app
            .world()
            .moons
            .iter()
            .min_by(|a, b| a.rkm.total_cmp(&b.rkm))
            .expect("应有卫星");
        (m.name, m.pos(), m.rkm)
    };
    app.focus_body(moon_pos);
    let c = app.camera_state();
    assert!(
        c.fly_dist < camera::DIST_MIN,
        "{} 的特写距离 {:.3e} 应比滚轮下限更近",
        moon_name,
        c.fly_dist
    );
    assert!(
        c.fly_dist > moon_rkm / crate::world::AU_KM * 2.0,
        "{} 不该跳进表面内部",
        moon_name
    );
    let px = render3d::unit_sphere_radius_px(
        moon_rkm / crate::world::AU_KM,
        c.fly_dist,
        r.height() as f64,
    );
    assert!(px > 40.0, "{} 应有 {px:.1}px 半径的特写", moon_name);
}

/// 特写距离（含比滚轮下限更近的）也必须能正常出图，不出现 NaN。
#[test]
fn close_up_render_is_finite() {
    let world = World::new();
    let scene = Scene::default();
    for d in [5.7e-4, 1e-5, 1e-6] {
        let cam = Camera::from_pose(Vec3::new(1.0, 0.0, 0.0), 2.30, 45.0_f64.to_radians(), d);
        draw_only(&cam, &scene, &world);
    }
}

/// 跳太阳要停在表面外一点点；跳恒星：有行星的按整个行星系取景，没行星的按 1 R☉，都不能停成一个点。
#[test]
fn focus_keeps_sun_and_stars_big() {
    let world = World::new();
    let mut app = SolarApp::new_headless();
    app.focus_body(Vec3::ZERO);
    let sun_dist = app.camera_state().fly_dist;
    assert!(
        sun_dist > camera::DIST_MIN && sun_dist < 0.2,
        "太阳应贴脸: {sun_dist:.4} AU"
    );

    // 有行星的恒星（stars[0]）按行星系取景：外圈轨道 × 1.35，取景距离按半径等比放大
    let star = world.stars.first().expect("应有恒星");
    let sys_r = world.system_radius_au(star.name);
    assert!(
        sys_r > crate::world::STAR_RADIUS_AU * 10.0,
        "{} 应带行星、取景半径是行星系尺度: {sys_r}",
        star.name
    );
    app.focus_body(star.pos());
    let s = app.camera_state();
    assert!((s.fly_target - star.pos()).length() < 1e-9);
    let want = sun_dist * sys_r / crate::world::STAR_RADIUS_AU;
    assert!(
        (s.fly_dist - want).abs() < want * 0.02,
        "{} 的行星系取景距离 {:.4} 应约 {:.4}",
        star.name,
        s.fly_dist,
        want
    );

    // 没行星的恒星仍按 1 R☉ 画，距离与太阳同量级（1 R☉ 与太阳实际半径差 <1%）
    let bare = world
        .stars
        .iter()
        .find(|s| !world.exoplanets.iter().any(|x| x.parent == s.name))
        .expect("应有无行星的恒星");
    app.focus_body(bare.pos());
    let s = app.camera_state();
    assert!((s.fly_target - bare.pos()).length() < 1e-9);
    assert!(
        (s.fly_dist - sun_dist).abs() < sun_dist * 0.02,
        "恒星跳转距离 {:.4} 应与太阳一致 {:.4}",
        s.fly_dist,
        sun_dist
    );
}

/// 超宽轨道伴侣不能撑爆取景：罗斯 458 / HN Peg 这类单星按恒星特写，
/// 有内圈的用次远轨道；最外圈 ≤ 100 AU 的仍整圈 × 1.35。
#[test]
fn system_radius_tames_ultra_wide_companions() {
    let world = World::new();
    let cap = crate::world::SYSTEM_FRAME_CAP_AU;

    // 单颗超宽伴星（罗斯 458 c ~1100 AU、HN Peg b ~773 AU）→ 恒星特写
    for name in ["罗斯 458", "HN Peg"] {
        let r = world.system_radius_au(name);
        assert!(
            r <= crate::world::STAR_RADIUS_AU * 2.0,
            "{name} 只有一颗超宽伴星，应退回恒星特写，实际 {r}"
        );
    }

    // 正常行星系：特拉比斯特-1 最外圈 0.062 AU × 1.35，仍在 100 AU 上限内
    let trappist = world.system_radius_au("特拉比斯特-1");
    assert!(
        trappist < 1.0,
        "特拉比斯特-1 应按紧凑行星系取景: {trappist}"
    );

    // 宽伴星 + 内圈：用次远轨道，不能被外圈拖到上限
    let with_inner = world
        .exoplanets
        .iter()
        .filter(|p| p.a < 1.0)
        .map(|p| p.parent)
        .find(|parent| {
            world
                .exoplanets
                .iter()
                .any(|q| q.parent == *parent && q.a > crate::world::SYSTEM_FRAME_CAP_AU)
        });
    if let Some(parent) = with_inner {
        let r = world.system_radius_au(parent);
        assert!(r < 10.0, "{parent} 有内圈，取景应落在内圈尺度而非上限: {r}");
    }

    // 兜底：任何恒星的取景半径都不超过上限
    for s in &world.stars {
        let r = world.system_radius_au(s.name);
        assert!(
            r <= cap && r > 0.0,
            "{} 取景半径越界: {r} (cap {cap})",
            s.name
        );
    }
}

/// 搜索跳转放宽恒星范围后，距离要 snap 回预设档（25/50/100/全部），
/// 否则过滤按钮一个都不亮，看起来像失控。
#[test]
fn search_jump_snaps_star_range_to_preset() {
    let ctx = Context::default();
    let mut app = SolarApp::new_headless();
    settle(&ctx, &mut app);
    app.set_star_range(1.0);

    // 天狼星 8.6 光年 → snap 到 25
    for c in "tianlangxing".chars() {
        type_char(&ctx, &mut app, 3.0, &c.to_string());
    }
    assert_eq!(app.search_pick_name(), Some("天狼星"));
    frame_events(
        &ctx,
        &mut app,
        3.5,
        vec![key_event(egui::Key::Enter, false)],
    );
    for i in 0..30 {
        frame_events(&ctx, &mut app, 3.6 + i as f64 / 60.0, Vec::new());
    }
    let ly = app.star_max_ly();
    assert!(
        (ly - 25.0).abs() < 0.5
            || (ly - 50.0).abs() < 0.5
            || (ly - 100.0).abs() < 0.5
            || ly.is_infinite(),
        "应 snap 到预设档，实际 {ly}"
    );
    assert!(ly >= 8.6, "必须能看见天狼星: {ly}");
}

/// 关掉卫星/探测器后搜到它们，跳转要顺手打开开关——跳到一片空比没搜到更费解。
#[test]
fn search_jump_reveals_hidden_moon_and_probe() {
    let ctx = Context::default();
    let mut app = SolarApp::new_headless();
    settle(&ctx, &mut app);
    app.set_show_moons_probes(false, false);

    // 月球
    for c in "yueqiu".chars() {
        type_char(&ctx, &mut app, 3.0, &c.to_string());
    }
    assert_eq!(app.search_pick_name(), Some("月球"));
    frame_events(
        &ctx,
        &mut app,
        3.5,
        vec![key_event(egui::Key::Enter, false)],
    );
    for i in 0..30 {
        frame_events(&ctx, &mut app, 3.6 + i as f64 / 60.0, Vec::new());
    }
    let (moons, _) = app.show_moons_probes();
    assert!(moons, "搜到月球后应自动打开卫星开关");

    // 帕克太阳探测器（探测器）；不用 voyager1——搜索只收字母，数字被丢掉后会撞旅行者 2 号
    app.set_show_moons_probes(false, false);
    for c in "parker".chars() {
        type_char(&ctx, &mut app, 5.0, &c.to_string());
    }
    assert_eq!(app.search_pick_name(), Some("帕克太阳探测器"));
    frame_events(
        &ctx,
        &mut app,
        5.5,
        vec![key_event(egui::Key::Enter, false)],
    );
    for i in 0..30 {
        frame_events(&ctx, &mut app, 5.6 + i as f64 / 60.0, Vec::new());
    }
    let (_, probes) = app.show_moons_probes();
    assert!(probes, "搜到帕克太阳探测器后应自动打开探测器开关");
}

/// 启动运镜：八大行星全景起步，按 `INTRO_SECS` 落到内太阳系视角。
#[test]
fn intro_starts_at_planets_and_lands_on_inner() {
    let planets = Camera::dist_for_radius(crate::app::preset_radius("planets").unwrap());
    let inner = Camera::dist_for_radius(crate::app::preset_radius("inner").unwrap());
    let secs = crate::app::INTRO_SECS;
    // 60fps 下的一帧与总帧数（按常量推导，改时长不用改测试）
    let half = (secs * 30.0) as u32;
    let full = (secs * 60.0).ceil() as u32 + 6;

    let mut app = SolarApp::new_headless();
    let c = app.camera_state();
    assert!(
        (c.dist - planets).abs() < 1e-9,
        "启动应在八大行星视角: {} vs {}",
        c.dist,
        planets
    );
    assert!(c.flying, "启动时应处于运镜中");

    let ctx = Context::default();
    // 半程应仍在路上，且已明显推近
    for i in 0..half {
        frame_and_tessellate(&ctx, &mut app, i as f64 / 60.0);
    }
    let mid = app.camera_state().dist;
    assert!(mid < planets && mid > inner, "半程时应在中途: {mid}");

    // 跑满时长后必须已经到位
    for i in half..full {
        frame_and_tessellate(&ctx, &mut app, i as f64 / 60.0);
    }
    let end = app.camera_state();
    assert!(!end.flying, "运镜应在 {secs} 秒内结束");
    assert!(
        (end.dist - inner).abs() < 1e-9,
        "终点应是内太阳系: {}",
        end.dist
    );
}

/// 点预设要能接管启动运镜，不能等运镜跑完。
#[test]
fn preset_click_overrides_intro() {
    let mut app = SolarApp::new_headless();
    app.apply_preset("kuiper", rect());
    let c = app.camera_state();
    assert!(!c.tweening(), "预设应立刻取消启动运镜");
    assert!((c.fly_dist - Camera::dist_for_radius(52.0)).abs() < 1e-9);
}

/* ============================ 八大行星轨道圆圈 ============================ */

/// 启动即全开：所有显示开关默认打开，唯一默认关的是「光速演示」（它不是图层，是动画）。
#[test]
fn all_display_toggles_start_on() {
    let s = Scene::default();
    assert!(s.show_sky, "星空默认开");
    assert!(s.show_membrane, "黄道膜默认开");
    assert!(s.show_orbits, "轨道默认开");
    assert!(s.show_labels, "标签默认开");
    assert!(s.show_moons, "卫星默认开");
    assert!(s.true_size, "真实大小默认开");
    assert!(!s.light_on && s.light_t == 0.0, "光速演示默认关");
    assert!(!s.light_follow, "自动跟踪默认关");
    assert!(!s.light_paused, "暂停默认关");
}

/// 轨道只有一层：「轨道」开关打开才画，关掉一根都没有；行星、矮行星共用这层。
#[test]
fn orbits_are_one_layer_behind_the_toggle() {
    let world = World::new();
    let r = rect();
    let cam = Camera::from_pose(Vec3::ZERO, 2.30, 45.0_f64.to_radians(), 4.05);
    let base = Scene {
        show_sky: false,
        show_membrane: false,
        ..Scene::default()
    };
    let orbit_lines = |scene: &Scene| {
        draw::build_scene(&cam, scene, &world, r, 1.0)
            .lines
            .iter()
            .filter(|v| (v.color[3] - 0.28).abs() < 1e-6)
            .count()
    };

    let off = Scene {
        show_orbits: false,
        ..base
    };
    let on = Scene {
        show_orbits: true,
        ..base
    };
    assert_eq!(orbit_lines(&off), 0, "关掉开关不该有轨道线");
    let n = world.bodies.iter().filter(|b| b.id != "sun").count();
    assert!(
        orbit_lines(&on) >= n * 2,
        "开灯后应有 {n} 条天体轨道（每条至少 2 个顶点），实际 {}",
        orbit_lines(&on)
    );
}

/// 卫星轨道与行星轨道同一层：同一个「轨道」开关，加上「卫星」开关才画。
#[test]
fn moon_orbits_share_the_same_toggle() {
    let world = World::new();
    let r = rect();
    let jupiter = world.body("jupiter");
    let cam = Camera::from_pose(jupiter.pos(), 2.30, 45.0_f64.to_radians(), 0.01);
    let moon_lines = |scene: &Scene| {
        draw::build_scene(&cam, scene, &world, r, 1.0)
            .lines
            .iter()
            .filter(|v| (v.color[3] - 0.16).abs() < 1e-6)
            .count()
    };
    let base = Scene {
        show_sky: false,
        show_membrane: false,
        show_moons: true,
        show_orbits: true,
        ..Scene::default()
    };
    assert!(moon_lines(&base) > 0, "木星附近应看到卫星轨道");
    let orbits_off = Scene {
        show_orbits: false,
        ..base
    };
    assert_eq!(moon_lines(&orbits_off), 0, "关掉轨道开关，卫星轨道也没了");
    let moons_off = Scene {
        show_moons: false,
        ..base
    };
    assert_eq!(moon_lines(&moons_off), 0, "关掉卫星开关，卫星轨道也没了");
}

/// 恒星距离上限是"画什么"的唯一口径：超过上限的恒星连标记和标签都不该出现，
/// 上限以内的照旧（不然过滤就只是把标签藏起来）。
#[test]
fn star_distance_filter_hides_far_stars() {
    let world = World::new();
    let ly = crate::world::LY_AU;
    let cam = Camera::from_pose(
        Vec3::ZERO,
        2.30,
        45.0_f64.to_radians(),
        Camera::dist_for_radius(45.0 * ly),
    );

    let all = hit_names(&cam, &Scene::default(), &world);
    assert!(
        all.iter().any(|n| n == "天狼星"),
        "默认应画到 8.6 光年的天狼星"
    );
    let near = Scene {
        star_max_ly: 25.0,
        ..Scene::default()
    };
    let names = hit_names(&cam, &near, &world);
    assert!(near.star_visible(&world.stars[0]), "4.2 光年的比邻星应保留");
    let far = world.stars.iter().find(|s| s.d_ly > 1000.0).unwrap();
    assert!(!near.star_visible(far), "上千光年的地标不该进 25 光年档");
    assert!(Scene::default().star_visible(far), "默认档不该滤掉远处地标");
    for s in &world.stars {
        if s.d_ly > 25.0 {
            assert!(
                !names.iter().any(|n| n == s.name),
                "「{}」在 {:.1} 光年外，25 光年视野里不该出现",
                s.name,
                s.d_ly
            );
        }
    }
    assert!(names.iter().any(|n| n == "天狼星"));
    assert!(
        names.len() < all.len(),
        "20 多颗星被滤掉后命中数应下降: {} vs {}",
        names.len(),
        all.len()
    );

    // 关掉恒星总开关：连太阳系外的恒星标记都不画
    let off = Scene {
        show_stars: false,
        ..Scene::default()
    };
    let none = hit_names(&cam, &off, &world);
    for s in &world.stars {
        assert!(
            !none.iter().any(|n| n == s.name),
            "恒星开关关掉后不该出现「{}」",
            s.name
        );
    }
}

/// 系外行星：宜居带筛选只留 hz，母星超出距离上限时整颗行星都不画。
#[test]
fn exo_filter_honours_habitable_zone_and_parent_distance() {
    let world = World::new();
    let proxima = world.stars.iter().find(|s| s.name == "比邻星").unwrap();
    let cam = Camera::from_pose(proxima.pos(), 2.30, 45.0_f64.to_radians(), 0.2);
    let b = world
        .exoplanets
        .iter()
        .find(|p| p.name == "比邻星 b")
        .expect("比邻星 b 应在数据里");
    assert!(b.hz, "比邻星 b 应标为宜居带");

    let all = hit_names(&cam, &Scene::default(), &world);
    assert!(all.iter().any(|n| n == "比邻星 b"));

    let hz = Scene {
        exo_hz_only: true,
        ..Scene::default()
    };
    let names = hit_names(&cam, &hz, &world);
    assert!(names.iter().any(|n| n == "比邻星 b"), "宜居带行星应保留");
    for p in world
        .exoplanets
        .iter()
        .filter(|p| p.parent == "比邻星" && !p.hz)
    {
        assert!(
            !names.iter().any(|n| n == p.name),
            "非宜居带的「{}」应被滤掉",
            p.name
        );
    }

    let too_near = Scene {
        star_max_ly: 1.0,
        ..Scene::default()
    };
    let none = hit_names(&cam, &too_near, &world);
    assert!(
        !none.iter().any(|n| n == "比邻星 b"),
        "母星在 1 光年外，行星应跟着一起消失"
    );
}

/// 标签密度只砍文字：`label_pri` 分级招，`show_labels` 是总闸。
#[test]
fn label_density_only_drops_text() {
    let mut scene = Scene::default();
    assert!(scene.label_ok(99) && scene.label_ok(30) && scene.label_ok(0));
    scene.label_pri = 8;
    assert!(scene.label_ok(8), "八大行星必须留名字");
    assert!(!scene.label_ok(12), "冥王星(12)在「行星级」档收起");
    assert!(!scene.label_ok(30), "卫星(30)在「行星级」档收起");
    assert!(!scene.label_ok(25), "次要系外行星(25)收起");
    scene.show_labels = false;
    assert!(!scene.label_ok(0), "总开关关掉后一律不放标签");
}

/// 控制面板加了过滤行之后仍要整块落在画布里，且不压读数面板。
#[test]
fn controls_panel_stays_inside_canvas() {
    let ctx = Context::default();
    let mut app = SolarApp::new_headless();
    frame_events(&ctx, &mut app, 0.0, Vec::new());
    let rects = app.panel_rects();
    let readout = rects[0];
    let controls = rects[1];
    assert!(
        controls.max.y <= rect().max.y - 2.0,
        "控制面板越出底边: {controls:?}"
    );
    assert!(
        controls.min.y >= readout.max.y + 4.0,
        "控制面板压到读数面板: {controls:?} / {readout:?}"
    );
    assert!(controls.min.x >= rect().min.x, "控制面板越出左边");
}

/// 过滤把目标藏起来时，搜索跳转要临时放宽：搜得到就该看得到，
/// 否则回车之后会停在一片什么都没有的星空里。
#[test]
fn search_jump_reveals_target_hidden_by_filter() {
    let ctx = Context::default();
    let mut app = SolarApp::new_headless();
    settle(&ctx, &mut app);
    app.set_star_range(1.0); // 1 光年以内：整张恒星表都被滤掉
    let mut t = 6.0_f64;
    for c in "tianlangxing".chars() {
        t += 0.05;
        type_char(&ctx, &mut app, t, &c.to_string());
    }
    assert_eq!(app.search_pick_name(), Some("天狼星"));
    frame_events(
        &ctx,
        &mut app,
        t + 0.1,
        vec![key_event(egui::Key::Enter, false)],
    );
    for i in 0..240 {
        frame_events(&ctx, &mut app, t + 0.2 + i as f64 / 60.0, Vec::new());
    }
    let names: Vec<String> = app.hits().iter().map(|h| h.name.clone()).collect();
    assert!(
        names.iter().any(|n| n == "天狼星"),
        "跳到被过滤的恒星后应自动放宽，天狼星该重新出现: {names:?}"
    );
}

/// 每颗行星都必须压在自己那条 1px 轨道线上——这正是"轨道和星星连到一起"的验收条件。
///
/// 用平均日距画正圆时火星会偏出约 0.14 AU（内景 ≈40px），这条用例专门盯着它。
#[test]
fn planet_sits_on_its_own_orbit_line() {
    let world = World::new();
    let r = rect();
    let scene = Scene::default(); // 轨道开关默认打开
    assert!(scene.show_orbits, "轨道线默认应可见");
    for (tag, dist) in [("inner", 4.05), ("planets", 77.0)] {
        let cam = Camera::from_pose(Vec3::ZERO, 2.30, 45.0_f64.to_radians(), dist);
        for b in world
            .bodies
            .iter()
            .filter(|b| b.cat == crate::world::Cat::Planet)
        {
            // 屏外巨圆（水星视角下的海王星轨道）本来就不参与拾取，跳过
            let r_px = b.dist / cam.au_per_px(&r);
            if !(8.0..=3000.0).contains(&r_px) {
                continue;
            }
            let Some(p) = cam.project(b.pos(), &r) else {
                continue;
            };
            let hit = draw::orbit_at(&cam, &world, &scene, r, p, 3.0);
            let got = hit.as_ref().map(|h| h.name.as_str());
            assert_eq!(
                got,
                Some(b.name),
                "[{tag}] {} 不在自己的轨道线上（光标处命中 {got:?}）",
                b.name
            );
        }
    }
}

/// 悬停轨道：命中对应天体；开关关掉时不拾取。
#[test]
fn orbit_hover_picks_the_right_body() {
    let world = World::new();
    let r = rect();
    let cam = Camera::from_pose(Vec3::ZERO, 2.30, 45.0_f64.to_radians(), 4.05);
    let scene = Scene::default();
    let earth = world
        .bodies
        .iter()
        .find(|b| (b.dist - 1.0).abs() < 0.02)
        .expect("数据里应有地球");

    // 地球轨道上的点：应命中地球
    let pts = earth.elem.expect("地球应有轨道要素").sample_orbit(720, 0.0);
    // 取离地球当前位置最远的那个椭圆点（对侧），确保点到的不是行星本体
    let far_pt = pts
        .iter()
        .copied()
        .max_by(|a, b| a.distance(earth.pos()).total_cmp(&b.distance(earth.pos())))
        .expect("椭圆应有采样点");
    let on = cam.project(far_pt, &r).expect("地球轨道应在画面内");
    let hit = draw::orbit_at(&cam, &world, &scene, r, on, 7.0).expect("应命中轨道");
    assert_eq!(hit.name, "地球", "命中了 {} 而不是地球", hit.name);
    assert!((hit.rgb[0] as i32 - earth.rgb[0] as i32).abs() <= 2);

    // 稍微偏开 4px 仍算命中（容差内）
    let off = on + Vec2::new(0.0, 4.0);
    assert!(
        draw::orbit_at(&cam, &world, &scene, r, off, 7.0).is_some(),
        "4px 内应仍算贴合"
    );

    // 画布正中（太阳）：行星轨道都在 80px 开外，唯一可能贴近的是帕克轨道——
    // 它的近日点只有 0.046 AU，在这个缩放下距中心约 7~10px，真实物理使然。
    if let Some(hit) = draw::orbit_at(&cam, &world, &scene, r, r.center(), 7.0) {
        assert_eq!(hit.name, "帕克太阳探测器", "太阳中心只应命中帕克近太阳轨道");
    }

    // 开关关掉：线不画，也不该拾取
    let hidden = Scene {
        show_orbits: false,
        ..Scene::default()
    };
    assert!(draw::orbit_at(&cam, &world, &hidden, r, on, 7.0).is_none());
}

/// 帕克轨道线必须真的画出来并能拾取（同事反馈"只画了小球、没画轨道"时看的是旧代码）。
/// 拾取与绘制同源，能拾取即证明轨道线已接入 show_orbits 层。
#[test]
fn parker_orbit_line_is_drawn_and_pickable() {
    let world = World::new();
    let r = rect();
    let cam = Camera::from_pose(Vec3::ZERO, 2.30, 45.0_f64.to_radians(), 4.05);
    let scene = Scene::default();
    let p = world
        .probes
        .iter()
        .find(|p| p.name.contains("帕克"))
        .unwrap();
    let e = p.elem.unwrap();

    // 取轨道上远离太阳的一点（远日点一侧），确保拾到的不是太阳/行星
    let pts = e.sample_orbit(360, 0.0);
    let far = pts
        .iter()
        .copied()
        .max_by(|a, b| a.length().total_cmp(&b.length()))
        .unwrap();
    let scr = cam.project(far, &r).expect("帕克轨道应在画面内");
    let hit = draw::orbit_at(&cam, &world, &scene, r, scr, 7.0).expect("帕克轨道线应可拾取");
    assert_eq!(hit.name, "帕克太阳探测器", "命中了 {}", hit.name);

    // 轨道开关关掉则不可拾取
    let hidden = Scene {
        show_orbits: false,
        ..Scene::default()
    };
    assert!(draw::orbit_at(&cam, &world, &hidden, r, scr, 7.0).is_none());
}

/// 贴脸看探测器时，三角标记要换成机型草图（旅行者/新视野/帕克各一套线稿）。
///
/// 只判"顶点有限"不够：草图是按屏幕像素现算的，参数写错会画出整屏乱线，
/// 所以顺带比一下图元数量——贴脸必须明显比远处多。
#[test]
fn close_up_probe_gets_a_sketch() {
    // 阈值：跳跃落点处够大，常规视角里不出现
    assert!(draw::probe_sketch_px(0.05) >= draw::SKETCH_MIN_PX);
    assert!(draw::probe_sketch_px(4.0) < draw::SKETCH_MIN_PX);
    assert!(draw::probe_sketch_px(1e-9) <= draw::SKETCH_MAX_PX);
    assert_eq!(draw::probe_sketch_px(f64::NAN), 0.0);

    let ctx = Context::default();
    let world = World::new();
    let scene = Scene::default();
    let r = rect();
    let v1 = world
        .probes
        .iter()
        .find(|p| p.name.contains("旅行者 1"))
        .unwrap()
        .pos();

    let shapes_at = |dist: f64| -> usize {
        let cam = Camera::from_pose(v1, 2.30, 25.0_f64.to_radians(), dist);
        let mut out = ctx.run_ui(
            RawInput {
                screen_rect: Some(r),
                ..Default::default()
            },
            |ui| {
                draw::draw_scene(ui.painter(), &cam, &scene, &world, r, None, None);
            },
        );
        out.textures_delta.clear();
        let n = out.shapes.len();
        let prims = ctx.tessellate(out.shapes, out.pixels_per_point);
        for p in &prims {
            if let egui::epaint::Primitive::Mesh(m) = &p.primitive {
                for v in &m.vertices {
                    assert!(
                        v.pos.x.is_finite() && v.pos.y.is_finite(),
                        "草图顶点非有限: {:?}",
                        v.pos
                    );
                }
            }
        }
        n
    };

    let far = shapes_at(20.0);
    let near = shapes_at(0.02);
    assert!(
        near > far + 6,
        "贴脸应多出一整套草图图元：near={near} far={far}"
    );
}

/// 超巨圆（半径两万像素、圆心在屏幕外）也要能悬停：以前被 `6..=3*画布` 的半径筛子丢掉。
#[test]
fn giant_orbit_is_still_hoverable() {
    let world = World::new();
    let r = rect();
    let scene = Scene::default();
    let neptune = world.body("neptune");

    // 选距离让海王星轨道在屏幕上约 20000px（绘制 LOD 内、远大于一屏）
    let target_r_px = 20_000.0;
    let au_px = neptune.dist / target_r_px; // AU/px
    let dist = au_px * f64::from(r.height()) / (2.0 * (camera::FOV_Y * 0.5).tan());
    let cam = Camera::from_pose(neptune.pos(), 2.30, 45.0_f64.to_radians(), dist);

    let r_px = neptune.dist / cam.au_per_px(&r);
    assert!(
        r_px > 3.0 * f64::from(r.width()),
        "用例应落在「远超一屏」的区间，实际 {r_px}px"
    );
    assert!(
        r_px <= 40_000.0,
        "但必须仍在绘制 LOD 内，否则本来就不画：{r_px}px"
    );

    // 海王星压在自己的轨道上，所以画面正中就该命中这条轨道
    let center = cam.project(neptune.pos(), &r).expect("海王星应在画面内");
    let hit =
        draw::orbit_at(&cam, &world, &scene, r, center, 7.0).expect("巨圆穿过光标时必须能命中");
    assert_eq!(hit.name, "海王星", "命中了 {} 而不是海王星", hit.name);
}

/// 亚像素小圆（屏幕上只有几像素）也要能悬停：以前半径小于 6px 一律不拾取。
#[test]
fn tiny_orbit_is_still_hoverable() {
    let world = World::new();
    let r = rect();
    let scene = Scene::default();
    let earth = world.body("earth");
    let moon = world
        .moons
        .iter()
        .find(|m| m.parent == "earth")
        .expect("数据里应有月球");

    // 选距离让月球轨道在屏幕上约 3px（绘制 LOD 下限 1.5px 之上，旧拾取下限 6px 之下）
    let target_r_px = 3.0;
    let au_px = moon.a / target_r_px;
    let dist = au_px * f64::from(r.height()) / (2.0 * (camera::FOV_Y * 0.5).tan());
    let cam = Camera::from_pose(earth.pos(), 2.30, 45.0_f64.to_radians(), dist);

    let r_px = moon.a / cam.au_per_px(&r);
    assert!(
        (1.5..6.0).contains(&r_px),
        "用例应落在亚像素区间，实际 {r_px}px"
    );

    let center = cam.project(earth.pos(), &r).expect("地球应在画面内");
    // 月球轨道半径 ≈ r_px，取正右方那一点（离月球本体最远，避免命中月球标记）
    let probe = center + Vec2::new(r_px as f32, 0.0);
    let hit =
        draw::orbit_at(&cam, &world, &scene, r, probe, 7.0).expect("小圆穿过光标时必须能命中");
    assert_eq!(hit.name, "月球", "命中了 {} 而不是月球轨道", hit.name);
}

/// 太到画不出（`r_px > ORBIT_DRAW_MAX_PX`）的巨圆不得被拾取。
///
/// 绘制端有上下限，拾取端原来只判下限：贴脸特写时地球轨道有十几万像素、
/// 一整条都不画，光标停在空地上却能悬停出「地球轨道」，左键还能跳走。
#[test]
fn undrawable_giant_orbits_are_not_pickable() {
    let world = World::new();
    let r = rect();
    let scene = Scene::default();
    let earth = world.body("earth");
    // 贴脸机位：注视点就在地球上，地球轨道被放大到十几万像素
    let cam = Camera::from_pose(earth.pos(), 2.30, 5.0_f64.to_radians(), 0.0066);
    let r_px = earth.dist / cam.au_per_px(&r);
    assert!(
        r_px > 40_000.0,
        "用例应落在「画不出来」的区间，实际 {r_px}px"
    );

    // 地球就压在自己的轨道上，光标放这儿离椭圆最近——不修的话这里必命中「地球」
    let probe = cam.project(earth.pos(), &r).expect("地球应仍在画面内");
    let hit = draw::orbit_at(&cam, &world, &scene, r, probe, 7.0);
    assert!(
        hit.as_ref().is_none_or(|h| h.name != "地球"),
        "画不出来的巨圆不该被拾取，却命中了「地球轨道」"
    );
}

/// 巨圆高亮：投影与拾取同源、端点裁进裁剪框之后，仍要真的画出线、且顶点有限。
///
/// 这条是护栏而不是复现用例——旧的 `project` 版在同一机位也能画出屏内那一段，
/// 所以它在修复前同样通过；它防的是"换了投影/裁剪以后高亮整段消失或出 NaN"。
#[test]
fn giant_orbit_highlight_shares_the_pick_projection() {
    let world = World::new();
    let r = rect();
    let scene = Scene::default();
    let neptune = world.body("neptune");
    let target_r_px = 20_000.0;
    let au_px = neptune.dist / target_r_px;
    let dist = au_px * f64::from(r.height()) / (2.0 * (camera::FOV_Y * 0.5).tan());
    let cam = Camera::from_pose(neptune.pos(), 2.30, 45.0_f64.to_radians(), dist);

    // 先空手跑一帧，拿到本帧所有可点目标，挑一个"不贴任何天体"的轨道点
    let ctx = Context::default();
    let mut hits = Vec::new();
    let mut out = ctx.run_ui(
        RawInput {
            screen_rect: Some(r),
            ..Default::default()
        },
        |ui| {
            hits = draw::draw_scene(ui.painter(), &cam, &scene, &world, r, None, None);
        },
    );
    out.textures_delta.clear();

    let pts = neptune
        .elem
        .expect("海王星应有六根数")
        .sample_orbit(2048, 0.0);
    let probe = pts
        .iter()
        .filter_map(|w| cam.project(*w, &r))
        .find(|p| {
            r.shrink(24.0).contains(*p)
                && hits
                    .iter()
                    .all(|h| !h.rect.expand(10.0).contains(*p) && h.marker.distance(*p) > 30.0)
        })
        .expect("巨圆上应有落在屏内、且不贴天体的采样点");
    let hit = draw::orbit_at(&cam, &world, &scene, r, probe, 7.0).expect("光标在轨道上应命中");

    // 这个机位下两种投影必须存在分歧（否则用例没测到同源问题）
    let split = hit
        .pts
        .iter()
        .filter(|w| cam.project(**w, &r).is_none() && cam.project_raw(**w, &r).is_some())
        .count();
    assert!(
        split > 0,
        "巨圆上应有 project 丢弃、project_raw 保留的点，实际 {split}"
    );

    let mut out = ctx.run_ui(
        RawInput {
            screen_rect: Some(r),
            ..Default::default()
        },
        |ui| {
            draw::draw_scene(
                ui.painter(),
                &cam,
                &scene,
                &world,
                r,
                Some(probe),
                Some(&hit),
            );
        },
    );
    let shapes = core::mem::take(&mut out.shapes);
    // 高亮的描边宽度 1.6 是本项目独一份，用它认高亮画了几段
    let highlight_pts: usize = shapes
        .iter()
        .filter_map(|s| match &s.shape {
            egui::Shape::Path(path) if (path.stroke.width - 1.6).abs() < 1e-6 => {
                Some(path.points.len())
            }
            _ => None,
        })
        .sum();
    assert!(
        highlight_pts >= 2,
        "巨圆高亮一条都没画出来（points={highlight_pts}）"
    );

    let prims = ctx.tessellate(shapes, out.pixels_per_point);
    out.textures_delta.clear();
    for (i, p) in prims.iter().enumerate() {
        assert!(
            p.clip_rect.is_finite(),
            "第 {i} 个图元 clip_rect 非有限: {:?}",
            p.clip_rect
        );
        if let egui::epaint::Primitive::Mesh(mesh) = &p.primitive {
            for v in &mesh.vertices {
                assert!(
                    v.pos.x.is_finite() && v.pos.y.is_finite(),
                    "高亮顶点非有限: {:?}",
                    v.pos
                );
            }
        }
    }
}

/// 标签按深度淡出：近的满亮，越远越淡，且严格单调。
///
/// 归一化用 `dist_cam / camera.dist`，所以结论对任意缩放下都成立，
/// 不依赖某个预设的具体 AU 数。
#[test]
fn label_fade_shrinks_with_depth() {
    let cam = Camera::from_pose(Vec3::ZERO, 2.30, 45.0_f64.to_radians(), 4.05);
    let near = draw::label_fade(&cam, Vec3::new(0.0, 1.0, 0.0)); // 地球，约 0.5 倍视距
    let mid = draw::label_fade(&cam, Vec3::new(30.0, 0.0, 0.0)); // 海王星，约 8 倍视距
    let far = draw::label_fade(&cam, Vec3::new(268_000.0, 0.0, 0.0)); // 比邻星，约 7 万倍

    assert!((near - 1.0).abs() < 1e-6, "注视平面附近应满亮，实际 {near}");
    assert!(mid < 1.0, "中景该开始淡出，实际 {mid}");
    assert!(mid > far, "中景应比远景亮：mid={mid} far={far}");
    assert!(mid > 0.5, "中景不该糊成一片，实际 {mid}");
    assert!(far <= 0.2, "远景应基本淡出，实际 {far}");
    assert!(
        far >= draw::LABEL_MIN_ALPHA - 1e-6,
        "不应低于下限，实际 {far}"
    );

    // 单调：距离越大，alpha 只降不升
    let mut prev = 1.0_f32;
    let mut d = 0.5_f64;
    while d < 1e7 {
        let a = draw::label_fade(&cam, Vec3::new(0.0, 0.0, d));
        assert!(a <= prev + 1e-6, "d={d} 处 alpha 反弹：{prev} → {a}");
        prev = a;
        d *= 1.7;
    }
}

/// 淡出必须真的落到绘制上：同一个视角里既有满亮的近景标签，也有淡掉的远景标签。
///
/// 只测 `label_fade` 的话，"算了但没传进 `Color32`"这种接线错误照样能过；
/// 只判"存在淡的标签"也不行——1 AU 处的阋神星本来就会淡，测不出恒星那一路。
/// 所以按**绘制顺序**取：恒星副标题（含「光年」）紧挨着它自己的名字。
#[test]
fn distant_labels_are_actually_drawn_fainter() {
    let ctx = Context::default();
    let world = World::new();
    let scene = Scene::default();
    let r = rect();
    // 内太阳系视角：行星在注视平面附近，恒星在几光年外
    let cam = Camera::from_pose(Vec3::ZERO, 2.30, 45.0_f64.to_radians(), 4.05);
    let mut out = ctx.run_ui(
        RawInput {
            screen_rect: Some(r),
            ..Default::default()
        },
        |ui| {
            draw::draw_scene(ui.painter(), &cam, &scene, &world, r, None, None);
        },
    );
    out.textures_delta.clear();

    let labels: Vec<(&str, u8)> = out
        .shapes
        .iter()
        .filter_map(|s| match &s.shape {
            egui::Shape::Text(t) => {
                let a = t.galley.job.sections.first()?.format.color.a();
                Some((t.galley.job.text.trim(), a))
            }
            _ => None,
        })
        .collect();

    let earth = labels
        .iter()
        .find(|(t, _)| *t == "地球")
        .map(|(_, a)| *a)
        .expect("地球的标签没画出来");
    assert_eq!(earth, 255, "1 AU 处的地球标签应满亮");

    let star = labels
        .iter()
        .position(|(t, _)| t.contains("光年"))
        .expect("这颗视角里没有恒星标签，用例失效");
    let (star_name, star_name_a) = labels[star - 1]; // 名字紧挨在副标题前
    let star_sub_a = labels[star].1;
    assert!(
        star_name_a < 120 && star_sub_a < 120,
        "几十光年外的恒星标签应已淡出：{star_name} alpha={star_name_a}，副标题 alpha={star_sub_a}"
    );
    assert!(
        star_name_a < earth,
        "远景 {star_name}({star_name_a}) 不该比近景地球({earth}) 还亮"
    );
}

/// 相机后方的点是"镜像"投到屏内的：除 w 之后 z 挤到 1 附近，
/// 原来的 `z` 判据（`-1..1.5`）一律放行，屏幕中央凭空多出幽灵天体。
#[test]
fn behind_camera_point_is_not_projected() {
    let r = rect();
    let cam = Camera::from_pose(Vec3::ZERO, 2.30, 5.0_f64.to_radians(), 4.05);
    let eye = cam.eye();
    let fwd = (cam.target - eye).normalized();
    for d in [1e-6, 1e-3, 1.0, 100.0] {
        let behind = eye - fwd * d;
        assert!(
            cam.project_raw(behind, &r).is_none(),
            "正后方 {d} AU 仍被投影到屏内"
        );
        assert!(
            cam.project(behind, &r).is_none(),
            "正后方 {d} AU 仍有屏幕坐标"
        );
        let front = eye + fwd * d;
        assert!(cam.project_raw(front, &r).is_some(), "正前方 {d} AU 被误杀");
    }
}

/// 相机后方的天体不得产生任何命中框（标签、标记圈都走同一条投影）。
#[test]
fn behind_camera_bodies_produce_no_hits() {
    let world = World::new();
    let r = rect();
    let scene = Scene::default();
    let cam = Camera::from_pose(Vec3::ZERO, 2.30, 5.0_f64.to_radians(), 0.0066);
    let eye = cam.eye();
    let fwd = (cam.target - eye).normalized();

    let behind: Vec<&str> = world
        .bodies
        .iter()
        .filter(|b| b.id != "sun")
        .filter(|b| (b.pos() - eye).dot(fwd) <= 0.0)
        .map(|b| b.id)
        .collect();
    assert!(
        !behind.is_empty(),
        "机位应把至少一颗天体甩到相机后方，否则用例没有意义"
    );
    for b in world.bodies.iter().filter(|b| behind.contains(&b.id)) {
        assert!(
            cam.project(b.pos(), &r).is_none(),
            "{} 在相机后方，却仍有屏幕坐标",
            b.name
        );
    }

    let ctx = Context::default();
    let input = RawInput {
        screen_rect: Some(r),
        ..Default::default()
    };
    let mut hits = Vec::new();
    let mut out = ctx.run_ui(input, |ui| {
        hits = draw::draw_scene(ui.painter(), &cam, &scene, &world, r, None, None);
    });
    out.textures_delta.clear();
    for h in &hits {
        assert!(
            (h.jump.pos() - eye).dot(fwd) > 0.0,
            "命中框落在了相机后方（世界坐标 {:?}）",
            h.jump.pos()
        );
    }
}

/// 左键点轨道线 → 相机飞到那条轨道上的天体（贴脸特写）。
#[test]
fn click_orbit_jumps_to_that_body() {
    let ctx = Context::default();
    let mut app = SolarApp::new_headless();
    // 先把 2s 启动推镜跑完：相机还在动时量出来的屏幕点，过一帧就偏了
    for i in 0..28 {
        frame_events(&ctx, &mut app, i as f64 * 0.2, Vec::new());
    }
    let cam = app.camera_state();
    assert!(!cam.flying, "启动推镜应已结束");

    let r = rect();
    let scene = Scene::default();
    let panels = app.panel_rects().to_vec();

    // 在地球轨道上找一个屏幕点：不在面板下、不贴着标签/标记，且拾取结果确实是地球轨道。
    // 世界取 app 的（A0.4 后位置按 days 求值，须与拾取同一时刻）。
    let pts = app
        .world()
        .body("earth")
        .elem
        .expect("地球应有六根数")
        .sample_orbit(720, 0.0);
    let probe = pts
        .iter()
        .filter_map(|w| cam.project(*w, &r))
        .find(|p| {
            !panels.iter().any(|q| q.contains(*p))
                && app.hits().iter().all(|h| !h.rect.expand(8.0).contains(*p))
                && draw::orbit_at(
                    &cam,
                    app.world(),
                    &scene,
                    r,
                    *p,
                    crate::app::ORBIT_HOVER_TOL,
                )
                .is_some_and(|h| h.name == "地球")
        })
        .expect("应能在地球轨道上找到一处可点的空位");
    let want = app.world().body("earth").pos();

    let press = |p: Pos2, down: bool| {
        vec![
            egui::Event::PointerMoved(p),
            egui::Event::PointerButton {
                pos: p,
                button: egui::PointerButton::Primary,
                pressed: down,
                modifiers: Default::default(),
            },
        ]
    };
    frame_events(&ctx, &mut app, 6.0, press(probe, true));
    frame_events(&ctx, &mut app, 6.02, press(probe, false));

    let c = app.camera_state();
    assert!(
        (c.fly_target - want).length() < 1e-9,
        "点轨道应跳到地球: fly_target={:?} want={want:?}",
        c.fly_target
    );
    assert!(c.flying, "应处于飞行中");
    assert!(
        c.fly_dist < 0.01,
        "跳到地球应是特写（0.01 AU 内），实际 {:.4} AU",
        c.fly_dist
    );
}

/* ============================ 立体坐标系 ============================ */

/// 三根世界轴的屏幕朝向：单位长、互不相同；俯视时 +Z 朝屏幕上方。
#[test]
fn gizmo_axes_follow_camera_pose() {
    let r = rect();
    let cam = Camera::from_pose(Vec3::ZERO, 2.30, 45.0_f64.to_radians(), 4.05);
    let g = draw::gizmo(&cam, r);

    assert!(g.rect.max.x <= r.max.x + 0.5 && g.rect.max.y <= r.max.y + 0.5);
    for ax in &g.axes {
        assert!(
            (ax.dir.length() - 1.0).abs() < 1e-4,
            "{} 轴方向向量应为单位长: {:?}",
            ax.label,
            ax.dir
        );
    }
    // 45° 俯视：北天极（+Z）应指向屏幕上方（y 为负）
    assert!(
        g.axes[2].dir.y < -0.2,
        "俯视时 +Z 应朝上: {:?}",
        g.axes[2].dir
    );
    // 三个方向两两不重合
    for i in 0..3 {
        for j in (i + 1)..3 {
            assert!(
                (g.axes[i].dir - g.axes[j].dir).length() > 0.2,
                "轴 {} 与 {} 屏幕方向重合",
                g.axes[i].label,
                g.axes[j].label
            );
        }
    }
    assert!(g.scale_au > 0.0 && g.scale_au.is_finite());
}

/// 拾取：轴上的点落在该轴上，圆心是原点，部件外不拾取。
#[test]
fn gizmo_pick_maps_to_world_axes() {
    let r = rect();
    let cam = Camera::from_pose(Vec3::ZERO, 2.30, 45.0_f64.to_radians(), 4.05);
    let g = draw::gizmo(&cam, r);

    for (i, ax) in g.axes.iter().enumerate() {
        let p = g.center + ax.dir * 20.0;
        let w = draw::gizmo_pick(&g, p).unwrap_or_else(|| panic!("{} 轴应可拾取", ax.label));
        // 落在该轴上：其余两维为 0，且距离在本帧格距以内
        let mut comps = [w.x, w.y, w.z];
        comps[i] = 0.0;
        assert!(
            comps.iter().all(|c| c.abs() < 1e-9),
            "{} 轴拾取串轴: {w:?}",
            ax.label
        );
        let mag = [w.x, w.y, w.z][i].abs();
        assert!(
            mag > 0.0 && mag <= g.scale_au * 1.0001,
            "{} 轴量程异常: {mag} vs {}",
            ax.label,
            g.scale_au
        );
    }

    assert_eq!(draw::gizmo_pick(&g, g.center), Some(Vec3::ZERO));
    assert!(draw::gizmo_pick(&g, r.center()).is_none(), "部件外不该拾取");
    let corner = g.rect.min + Vec2::new(12.0, 12.0);
    assert!(
        draw::gizmo_pick(&g, corner).is_none(),
        "离轴远的角落不该拾取"
    );
}

/// 点击坐标系 → 注视点滑到该世界坐标。
#[test]
fn gizmo_click_moves_camera_target() {
    let r = rect();
    let mut app = SolarApp::new_headless();
    let g = draw::gizmo(&app.camera_state(), r);
    let p = g.center + g.axes[1].dir * 30.0; // +Y 轴
    let want = draw::gizmo_pick(&g, p).expect("应命中 +Y 轴");

    assert!(app.gizmo_jump(r, p));
    let ctx = Context::default();
    for i in 0..120 {
        frame_and_tessellate(&ctx, &mut app, i as f64 / 60.0);
    }
    let c = app.camera_state();
    assert!(
        (c.target - want).length() < 1e-9,
        "注视点没到位: {:?} vs {want:?}",
        c.target
    );
    assert!(!c.flying);
}

/* ============================ 星体右键跳转 ============================ */

/// 绘制层交出可点目标：每个画出来的天体至少有一个命中框。
#[test]
fn scene_exposes_hit_targets() {
    let world = World::new();
    let scene = Scene::default();
    let r = rect();
    let cam = Camera::from_pose(Vec3::ZERO, 2.30, 45.0_f64.to_radians(), 4.05);
    let ctx = Context::default();
    let input = RawInput {
        screen_rect: Some(r),
        ..Default::default()
    };
    let mut hits = Vec::new();
    let mut out = ctx.run_ui(input, |ui| {
        hits = draw::draw_scene(ui.painter(), &cam, &scene, &world, r, None, None);
    });
    out.textures_delta.clear();

    let earth = world
        .bodies
        .iter()
        .find(|b| (b.dist - 1.0).abs() < 0.02)
        .expect("应有地球");
    let hit = hits
        .iter()
        .find(|h| h.name == earth.name)
        .unwrap_or_else(|| panic!("{} 应有命中框", earth.name));
    assert!(
        (hit.jump.pos() - earth.pos()).length() < 1e-9,
        "命中框指向的世界坐标应是天体本身"
    );
    assert!(!hits.is_empty());
}

/// 同名目标有标签框和标记框时，取面积更小的那个（标签优先）。
#[test]
fn hit_at_prefers_smaller_box() {
    let mk = |half: f32, pri: i32| draw::HitTarget {
        rect: Rect::from_center_size(egui::pos2(100.0, 100.0), egui::vec2(half * 2.0, half * 2.0)),
        marker: egui::pos2(100.0, 100.0),
        jump: crate::typeahead::Jump::Body {
            pos: Vec3::ZERO,
            r_au: 0.0,
        },
        name: "x".into(),
        rgb: [255, 255, 255],
        pri,
    };
    let hits = [mk(40.0, 1), mk(8.0, 2)];
    let h = draw::hit_at(&hits, egui::pos2(102.0, 101.0)).expect("应命中");
    assert_eq!(h.pri, 2, "应取小框（标签）");
    assert!(draw::hit_at(&hits, egui::pos2(300.0, 300.0)).is_none());
}

/// 右键点标签 → 相机飞到该天体（注视点落在天体与太阳的中点）。
#[test]
fn right_click_label_jumps_to_body() {
    let ctx = Context::default();
    let mut app = SolarApp::new_headless();
    for i in 0..4 {
        frame_events(&ctx, &mut app, i as f64 / 60.0, Vec::new());
    }

    let panels = app.panel_rects().to_vec();
    let (point, world) = {
        let hit = app
            .hits()
            .iter()
            .find(|h| h.name == "地球" && !panels.iter().any(|p| p.contains(h.rect.center())))
            .expect("地球的标签应可点且不在面板下");
        (hit.rect.center(), hit.jump.pos())
    };

    let press = |p: Pos2, down: bool| {
        vec![
            egui::Event::PointerMoved(p),
            egui::Event::PointerButton {
                pos: p,
                button: egui::PointerButton::Secondary,
                pressed: down,
                modifiers: Default::default(),
            },
        ]
    };
    frame_events(&ctx, &mut app, 5.0 / 60.0, press(point, true));
    frame_events(&ctx, &mut app, 6.0 / 60.0, press(point, false));

    let c = app.camera_state();
    let want = world;
    assert!(
        (c.fly_target - want).length() < 1e-9,
        "右键应跳到天体: fly_target={:?} want={want:?}",
        c.fly_target
    );
    assert!(c.flying, "应处于飞行中");
    // 地球半径 6371 km，跳过去应该是特写（几十像素以上的球），不是远处一个点
    assert!(
        c.fly_dist < 0.01,
        "跳到地球应贴到 0.01 AU 以内，实际 {:.4} AU",
        c.fly_dist
    );
}

/// 右键拖拽仍是平移，不触发跳转。
#[test]
fn right_drag_still_pans() {
    let ctx = Context::default();
    let mut app = SolarApp::new_headless();
    for i in 0..4 {
        frame_events(&ctx, &mut app, i as f64 / 60.0, Vec::new());
    }
    let panels = app.panel_rects().to_vec();
    let (point, _) = {
        let hit = app
            .hits()
            .iter()
            .find(|h| h.name == "地球" && !panels.iter().any(|p| p.contains(h.rect.center())))
            .expect("地球的标签应可点");
        (hit.rect.center(), hit.jump.pos())
    };
    let t0 = app.camera_state().target;
    let ft0 = app.camera_state().fly_target;
    frame_events(
        &ctx,
        &mut app,
        5.0 / 60.0,
        vec![
            egui::Event::PointerMoved(point),
            egui::Event::PointerButton {
                pos: point,
                button: egui::PointerButton::Secondary,
                pressed: true,
                modifiers: Default::default(),
            },
        ],
    );
    frame_events(
        &ctx,
        &mut app,
        6.0 / 60.0,
        vec![egui::Event::PointerMoved(point + Vec2::new(60.0, 0.0))],
    );
    frame_events(
        &ctx,
        &mut app,
        7.0 / 60.0,
        vec![egui::Event::PointerButton {
            pos: point + Vec2::new(60.0, 0.0),
            button: egui::PointerButton::Secondary,
            pressed: false,
            modifiers: Default::default(),
        }],
    );
    let c = app.camera_state();
    assert!(
        (c.target - t0).length() > 1e-9,
        "右键拖拽应平移: {:?} -> {:?}",
        t0,
        c.target
    );
    assert!(
        (c.fly_target - ft0).length() < 1e-9,
        "拖拽不该触发跳转（fly_target 应保持不变）: {:?} -> {:?}",
        ft0,
        c.fly_target
    );
    assert!(!c.tweening(), "拖拽不该启动跳转运镜");
}

/// 缩放锚点：缩放后投影仍在光标附近。
#[test]
fn pan_keeps_zoom_anchor() {
    let r = rect();
    let mut cam = Camera::default();
    let cursor = Pos2::new(900.0, 300.0);
    cam.zoom_at(2.0, cursor, &r);
    let after = cam.anchor_on_target_plane(cursor, &r);
    if let Some(a) = cam.project(after, &r) {
        assert!((a - cursor).length() < 20.0, "锚点投影偏了: {a:?}");
    }
}

/* ============================ 预设表 ============================ */

#[test]
fn preset_lookup_matches_table() {
    assert_eq!(crate::app::preset_radius("kuiper"), Some(52.0));
    assert_eq!(
        crate::app::preset_radius("far"),
        Some(30_000.0 * crate::world::LY_AU)
    );
    assert!(crate::app::preset_radius("nope").is_none());
}

/// 自测参数写错时必须炸出来。
#[test]
#[should_panic(expected = "不是已知预设")]
fn selftest_rejects_unknown_preset() {
    let _ = SolarApp::new_headless().with_selftest("kuipr");
}

/* ============================ 远尺度天体剔除 ============================ */

/// 太阳系外不得再画内行星标记——剔除阈值与轨道环一致（2px）。
#[test]
fn inner_planets_culled_beyond_solar_system() {
    let far_radii = [
        100_000.0,
        45.0 * crate::world::LY_AU,
        30_000.0 * crate::world::LY_AU,
    ];
    let orbits = [0.387, 0.723, 1.0, 1.52, 5.2, 9.58, 19.2, 30.07];
    for radius in far_radii {
        let s = scale_for_radius(radius);
        for d in orbits {
            assert!(
                draw::merged_with_parent(d, s),
                "scale_for_radius({radius}) 时 dist={d} AU 应与太阳重合剔除"
            );
        }
        assert!(draw::merged_with_parent(173.0, s), "旅行者 1 号也应剔除");
        assert!(!draw::merged_with_parent(0.0, s), "太阳不得被剔除");
    }
}

/// 太阳系内预设八颗行星都必须可见。
#[test]
fn all_planets_visible_in_solar_system_presets() {
    let orbits = [0.387, 0.723, 1.0, 1.52, 5.2, 9.58, 19.2, 30.07];
    for radius in [1.6, 30.5, 52.0] {
        let s = scale_for_radius(radius);
        for d in orbits {
            assert!(
                !draw::merged_with_parent(d, s),
                "scale_for_radius({radius}) 时 dist={d} AU 不应被剔除"
            );
        }
    }
}

/// 日球层视图：内行星剔除、外行星保留。
#[test]
fn helio_and_moon_merge_behavior() {
    let s = scale_for_radius(180.0);
    for d in [0.387, 0.723, 1.0] {
        assert!(draw::merged_with_parent(d, s), "日球层时 dist={d} 应剔除");
    }
    for d in [1.52, 5.2, 30.07] {
        assert!(!draw::merged_with_parent(d, s), "日球层时 dist={d} 应保留");
    }
    assert!(
        !draw::merged_with_parent(173.0, s),
        "旅行者 1 号在日球层视图应保留"
    );

    let s_inner = scale_for_radius(1.6);
    assert!(
        draw::merged_with_parent(0.002_569_6, s_inner),
        "内太阳系时月球应剔除"
    );
    let s_sun = scale_for_radius(0.0066);
    assert!(
        !draw::merged_with_parent(0.002_569_6, s_sun),
        "太阳表面时月球应保留"
    );
}

/* ============================ 外部数据装载 ============================ */

/// 外部 JSON 装载的天体表必须完整。
#[test]
fn world_tables_from_external_json() {
    let w = World::new();
    assert_eq!(
        w.bodies.len(),
        15,
        "天体数量（太阳 + 8 行星 + 3 矮行星 + 3 小行星）"
    );
    assert!(!w.moons.is_empty(), "卫星表为空");
    assert!(!w.stars.is_empty(), "恒星表为空");
    assert!(!crate::world::zones().is_empty(), "区域带为空");
    assert!(!crate::world::shells().is_empty(), "壳层为空");
    let earth = w.body("earth");
    assert!(
        earth.dist > 0.9 && earth.dist < 1.1,
        "地日距 {}",
        earth.dist
    );
    let moon = w
        .moons
        .iter()
        .find(|m| m.name.contains("月"))
        .expect("有月球");
    assert_eq!(moon.parent, "earth");
    // 别单独查某个坐标分量：地球在公转，x=dist·cos(黄经) 会随日期穿过 0
    //（12 月中旬 ≈0.099）。检验位置向量长度与日心距自洽，才是"位置有效"，
    // 且不受测试运行日期影响。
    let r = (earth.x * earth.x + earth.y * earth.y + earth.z * earth.z).sqrt();
    assert!(
        (r - earth.dist).abs() < 0.1,
        "地球位置向量应与日心距自洽: r={r}, dist={}",
        earth.dist
    );
}

/// 嵌入的 gzip 解压后必须与源文件逐字节一致。
#[test]
fn embedded_world_json_roundtrips_source_file() {
    use flate2::read::GzDecoder;
    use std::io::Read;
    let mut out = Vec::new();
    let mut dec = GzDecoder::new(crate::world::WORLD_JSON_GZ);
    dec.read_to_end(&mut out).expect("解压成功");
    let source = include_str!("../data/world.json");
    assert_eq!(out, source.as_bytes(), "解压结果与 data/world.json 不一致");
}

/* ============================ 背景星空 ============================ */

#[test]
fn sky_starfield_sane_and_deterministic() {
    let sky = crate::sky::Sky::new();
    assert!(sky.stars.len() >= 4000, "星点过少: {}", sky.stars.len());
    let m = crate::sky::MARGIN;
    for (i, s) in sky.stars.iter().enumerate() {
        assert!(
            s.u >= -m - 0.01 && s.u <= 1.0 + m + 0.01,
            "star[{i}] u={} 越界",
            s.u
        );
        assert!(
            s.v >= -m - 0.01 && s.v <= 1.0 + m + 0.01,
            "star[{i}] v={} 越界",
            s.v
        );
        assert!(s.r > 0.0 && s.r < 10.0, "star[{i}] r={}", s.r);
    }
    let sky2 = crate::sky::Sky::new();
    assert_eq!(sky.stars.len(), sky2.stars.len());
    for (a, b) in sky.stars.iter().zip(&sky2.stars) {
        assert_eq!(a.u, b.u);
        assert_eq!(a.v, b.v);
    }
}

#[test]
fn sky_spread_tracks_scale_gently() {
    use crate::sky::sky_spread;
    let lo = sky_spread(crate::draw::S_MIN);
    let hi = sky_spread(crate::draw::S_MAX);
    assert!((0.75..=1.30).contains(&lo), "lo={lo}");
    assert!((0.75..=1.30).contains(&hi), "hi={hi}");
    assert!((hi - lo).abs() >= 0.03, "跨尺度变化过小: {lo} -> {hi}");
    for s in [1e-6, 1e-3, 1.0, 100.0, 1e5] {
        let v = sky_spread(s);
        assert!((0.75..=1.30).contains(&v), "sky_spread({s}) = {v} 越界");
    }
    let inner = sky_spread(crate::draw::S_MAX);
    let outer = sky_spread(crate::draw::S_MIN);
    assert!(inner > outer, "缩得越近星图应越大: {inner} vs {outer}");
    for bad in [f64::NAN, -1.0, 0.0, f64::INFINITY] {
        assert!(sky_spread(bad).is_finite());
    }
}

/// 星空绘制：任意矩形 × 任意 spread 下不得产生非有限几何。
#[test]
fn sky_draws_on_odd_rects() {
    let ctx = Context::default();
    for r in [
        Rect::from_min_size(Pos2::ZERO, Vec2::new(320.0, 240.0)),
        Rect::from_min_size(Pos2::ZERO, Vec2::new(2560.0, 720.0)),
        Rect::from_min_size(Pos2::new(10.0, 20.0), Vec2::new(800.0, 600.0)),
    ] {
        for spread in [0.8f32, 1.0, 1.25, f32::NAN] {
            let mut out = ctx.run_ui(
                RawInput {
                    screen_rect: Some(r),
                    ..Default::default()
                },
                |ui| {
                    crate::sky::SKY.draw(ui.painter(), r, spread);
                },
            );
            let shapes = core::mem::take(&mut out.shapes);
            let prims = ctx.tessellate(shapes, out.pixels_per_point);
            out.textures_delta.clear();
            for p in &prims {
                if let egui::epaint::Primitive::Mesh(mesh) = &p.primitive {
                    for v in &mesh.vertices {
                        assert!(v.pos.x.is_finite() && v.pos.y.is_finite());
                    }
                }
            }
        }
    }
}

/// 真实大小模式的亚像素标记必须保持真实半径大小次序（回归：地球标记曾比太阳还大）。
#[test]
fn true_size_marks_preserve_radius_order() {
    let sun_r = 695_700.0 / crate::world::AU_KM;
    let jupiter_r = 69_911.0 / crate::world::AU_KM;
    let earth_r = 6_371.0 / crate::world::AU_KM;
    let ceres_r = 469.7 / crate::world::AU_KM;
    let sun_m = draw::true_mark_px(sun_r);
    let jup_m = draw::true_mark_px(jupiter_r);
    let earth_m = draw::true_mark_px(earth_r);
    let ceres_m = draw::true_mark_px(ceres_r);
    assert!(sun_m > jup_m, "太阳标记应大于木星: {sun_m} vs {jup_m}");
    assert!(jup_m > earth_m, "木星标记应大于地球: {jup_m} vs {earth_m}");
    assert!(
        earth_m > ceres_m,
        "地球标记应大于谷神星: {earth_m} vs {ceres_m}"
    );
    assert!(
        (1.0..=3.3).contains(&sun_m) && (0.9..=1.8).contains(&ceres_m),
        "标记范围应落在 1.0~3.3px（太阳满标）: {sun_m}, {ceres_m}"
    );
}

/// 真实大小模式 + 内太阳系视野：地球的亚像素标记不得盖过太阳的真实圆面。
#[test]
fn true_size_earth_mark_never_exceeds_sun_disk() {
    let world = World::new();
    let scene = Scene {
        true_size: true,
        ..Default::default()
    };
    // 与启动预设同级：内太阳系（fit ~1.6 AU）
    let cam = Camera::from_pose(Vec3::ZERO, 0.0, 55.0_f64.to_radians(), 1.6);
    let r = rect();
    let height = f64::from(r.height().max(1.0));

    let sun = world.body("sun");
    let sun_r_true = sun.rkm / crate::world::AU_KM;
    let sun_r_px = render3d::unit_sphere_radius_px(sun_r_true, cam.dist, height);
    let sun_visual = if sun_r_px >= 1.0 {
        sun_r_px
    } else {
        f64::from(draw::true_mark_px(sun_r_true))
    };

    let earth = world.body("earth");
    let earth_r_true = earth.rkm / crate::world::AU_KM;
    let earth_r_px = render3d::unit_sphere_radius_px(earth_r_true, cam.dist, height);
    let earth_visual = if earth_r_px >= 1.0 {
        earth_r_px
    } else {
        f64::from(draw::true_mark_px(earth_r_true))
    };

    assert!(
        sun_visual > earth_visual,
        "真实大小模式下次序不得反转: 太阳 {sun_visual:.3}px vs 地球 {earth_visual:.3}px（视角距离 {:.3} AU）",
        cam.dist
    );
    // 场景构建也应遵守同一半径（不因 min_visual 膨胀）
    let sd = draw::build_scene(&cam, &scene, &world, r, 1.0);
    assert!(!sd.spheres.is_empty());
}

/* ============================ 打字搜索（type-to-search） ============================ */

fn key_event(key: egui::Key, repeat: bool) -> egui::Event {
    egui::Event::Key {
        key,
        physical_key: None,
        pressed: true,
        repeat,
        modifiers: Default::default(),
    }
}

/// 敲一个字符（等价于英文键盘按下该键）。
fn type_char(ctx: &Context, app: &mut SolarApp, t: f64, c: &str) {
    frame_events(ctx, app, t, vec![egui::Event::Text(c.to_string())]);
}

/// 空跑若干帧，把 2 秒启动运镜跑完，免得它盖住搜索跳转的断言。
fn settle(ctx: &Context, app: &mut SolarApp) {
    for i in 0..160 {
        frame_events(ctx, app, i as f64 / 60.0, Vec::new());
    }
}

/// 按 m → a 收窄到火星，回车飞过去并贴脸。
#[test]
fn type_search_finds_and_flies_to_mars() {
    let ctx = Context::default();
    let mut app = SolarApp::new_headless();
    settle(&ctx, &mut app);

    type_char(&ctx, &mut app, 3.0, "m");
    assert!(app.search_open(), "按字母应开启搜索");
    assert_eq!(app.search_query(), Some("m"));
    assert!(app.search_count() >= 1, "m 应该有命中");

    type_char(&ctx, &mut app, 3.1, "a");
    assert_eq!(app.search_query(), Some("ma"), "第二个字母应继续收窄");
    assert_eq!(app.search_pick_name(), Some("火星"));

    frame_events(
        &ctx,
        &mut app,
        3.2,
        vec![key_event(egui::Key::Enter, false)],
    );
    assert!(!app.search_open(), "回车后应退出搜索");

    for i in 0..150 {
        frame_events(&ctx, &mut app, 3.3 + i as f64 / 60.0, Vec::new());
    }
    let mars = World::new().body("mars").pos();
    let cam = app.camera_state();
    assert!(
        (cam.target - mars).length() < 1e-3,
        "应飞到火星: {:?} vs {mars:?}",
        cam.target
    );
    assert!(cam.dist < 0.01, "应贴脸特写: dist={}", cam.dist);
}

/// 搜索里的 Esc 只退出搜索，不能顺手把窗口关了。
#[test]
fn type_search_esc_cancels_without_closing() {
    let ctx = Context::default();
    let mut app = SolarApp::new_headless();
    settle(&ctx, &mut app);

    type_char(&ctx, &mut app, 3.0, "s");
    assert!(app.search_open());

    let out = frame_events(
        &ctx,
        &mut app,
        3.1,
        vec![key_event(egui::Key::Escape, false)],
    );
    assert!(!app.search_open(), "Esc 应退出搜索");
    let closed = out.viewport_output.values().any(|v| {
        v.commands
            .iter()
            .any(|c| matches!(c, egui::ViewportCommand::Close))
    });
    assert!(!closed, "搜索中的 Esc 不能关闭窗口");
}

/// B2：Esc 分级——桌面恒退出（形态不退让），web 上收面板 → 退全屏，搜索态一律不响应。
#[test]
fn b2_esc_tiers_by_platform_and_state() {
    // 桌面：三种面板状态都直接 Close，不能被 web 分级带偏
    assert_eq!(esc_action(false, false, true), Some(EscAction::Close));
    assert_eq!(esc_action(false, false, false), Some(EscAction::Close));
    // web：面板开着先收面板，收尽再退全屏
    assert_eq!(
        esc_action(true, false, true),
        Some(EscAction::CollapsePanel)
    );
    assert_eq!(
        esc_action(true, false, false),
        Some(EscAction::ExitFullscreen)
    );
    // 搜索态：两端都不处理（Esc 已被 handle_type_search 消费）
    assert_eq!(esc_action(false, true, true), None);
    assert_eq!(esc_action(true, true, false), None);
}

/// B2 接线：桌面按 Esc 真的发出 Close —— 走完整「输入 → tick → FullOutput」，
/// 能抓住纯函数测试看不见的错（调用点参数传反、忘了 send_viewport_cmd）。
///
/// 面板在（clean_map=false）与纯净地图（clean_map=true，等价面板已收）两种状态都验：
/// web 的分级不能污染桌面形态。
#[test]
fn b2_desktop_esc_emits_close_in_both_panel_states() {
    for clean_before in [false, true] {
        let ctx = Context::default();
        let mut app = SolarApp::new_headless();
        settle(&ctx, &mut app);
        if clean_before {
            // Tab 进纯净地图：等价于「面板已收尽」
            frame_events(&ctx, &mut app, 3.0, vec![key_event(egui::Key::Tab, false)]);
            assert!(app.clean_map(), "Tab 应进入纯净地图");
        }

        let out = frame_events(
            &ctx,
            &mut app,
            3.1,
            vec![key_event(egui::Key::Escape, false)],
        );
        let closed = out.viewport_output.values().any(|v| {
            v.commands
                .iter()
                .any(|c| matches!(c, egui::ViewportCommand::Close))
        });
        assert!(closed, "桌面 Esc 应发 Close（clean_map={clean_before}）");
    }
}

/// 长按会连发 Text：查询不能被灌成 "mmmm"。
#[test]
fn type_search_ignores_key_repeat() {
    let ctx = Context::default();
    let mut app = SolarApp::new_headless();
    settle(&ctx, &mut app);

    frame_events(
        &ctx,
        &mut app,
        3.0,
        vec![
            egui::Event::Text("m".into()),
            key_event(egui::Key::M, false),
        ],
    );
    assert_eq!(app.search_query(), Some("m"));

    frame_events(
        &ctx,
        &mut app,
        3.05,
        vec![egui::Event::Text("m".into()), key_event(egui::Key::M, true)],
    );
    assert_eq!(app.search_query(), Some("m"), "重复键不该追加字符");
}

/// 会让结果变空的字符被拒收，查询保持可用状态。
#[test]
fn type_search_rejects_dead_letter() {
    use crate::typeahead::Catalog;
    let ctx = Context::default();
    let mut app = SolarApp::new_headless();
    settle(&ctx, &mut app);

    type_char(&ctx, &mut app, 3.0, "q");
    assert_eq!(app.search_query(), Some("q"), "q 应命中地球（diqiu）");
    let before = app.search_count();
    assert!(before >= 1, "q 应有命中");

    // 在 q 后面找一个真的无命中的死键再敲它。
    // （不能写死 qz：扩表后它被『大犬座 7』da quan zuo 的弱匹配占用了。）
    let cat = Catalog::build(&World::new());
    let dead = ('a'..='z')
        .find(|c| cat.search(&format!("q{c}")).is_empty())
        .expect("q 后应存在无命中的死键");
    let dead = dead.to_string();
    type_char(&ctx, &mut app, 3.1, &dead);
    assert_eq!(
        app.search_query(),
        Some("q"),
        "q{dead} 无命中，应拒收第二个字符"
    );
    assert_eq!(app.search_count(), before, "拒收不该改变结果集");
}

/// 方向键换选，且换选时镜头不动。
#[test]
fn type_search_arrow_keys_cycle_without_moving_camera() {
    let ctx = Context::default();
    let mut app = SolarApp::new_headless();
    settle(&ctx, &mut app);

    type_char(&ctx, &mut app, 3.0, "s");
    let n = app.search_count();
    assert!(n >= 2, "单字母 s 应命中多条，实际 {n}");
    let before = app.camera_state().target;

    frame_events(
        &ctx,
        &mut app,
        3.1,
        vec![key_event(egui::Key::ArrowDown, false)],
    );
    assert_eq!(app.search_sel(), 1, "↓ 应换到第二条");
    frame_events(
        &ctx,
        &mut app,
        3.2,
        vec![key_event(egui::Key::ArrowUp, false)],
    );
    assert_eq!(app.search_sel(), 0, "↑ 应换回第一条");

    let after = app.camera_state().target;
    assert!(
        (after - before).length() < 1e-12,
        "换选时镜头不该动: {before:?} -> {after:?}"
    );
}

/// 搜索 HUD 也要能正常三角化（面板没画出来时最容易藏 NaN）。
#[test]
fn type_search_hud_tessellates() {
    let ctx = Context::default();
    let mut app = SolarApp::new_headless();
    settle(&ctx, &mut app);

    let mut out = frame_events(&ctx, &mut app, 3.0, vec![egui::Event::Text("m".into())]);
    assert!(app.search_open());

    // HUD 落在顶部中间：不压左上读数面板，也不越出画布
    let hud = *app.panel_rects().last().expect("应有 HUD 面板");
    assert!(
        hud.min.x > 320.0 && hud.max.x < rect().max.x - 320.0,
        "HUD 应居中且让开两侧面板: {hud:?}"
    );
    assert!(
        hud.min.y >= 0.0 && hud.max.y < rect().height() * 0.3,
        "HUD 应贴在顶部: {hud:?}"
    );

    let shapes = core::mem::take(&mut out.shapes);
    let prims = ctx.tessellate(shapes, out.pixels_per_point);
    for (i, p) in prims.iter().enumerate() {
        assert!(p.clip_rect.is_finite(), "第 {i} 个图元 clip_rect 非有限");
        if let egui::epaint::Primitive::Mesh(mesh) = &p.primitive {
            for v in &mesh.vertices {
                assert!(
                    v.pos.x.is_finite() && v.pos.y.is_finite(),
                    "第 {i} 个图元顶点非有限: {:?}",
                    v.pos
                );
            }
        }
    }
}

/// 单个字母只认词首匹配：`a` 不能因为拼音里到处是 a 就命中整张表。
///
/// 上限放到 12：加入本星系群后，「rpy 音节首」这一档又多出
/// `ai`（人马座矮、玉夫座矮）、`ao`（奥尔特云）与 `andromeda`（仙女座）。
#[test]
fn type_search_single_letter_stays_narrow() {
    use crate::typeahead::Catalog;
    let cat = Catalog::build(&World::new());

    let a = cat.search("a");
    let names: Vec<&str> = a.iter().map(|h| cat.entry(h.idx).name).collect();
    // 上限 24：完整邻近星表 + 系外行星后，词首带 a 的合法条目
    // （alioth/alkaid/arcturus/altair/alpha/andromeda/au mic/ai…）约二十条，
    // 仍是「十几条」量级，绝不该因为拼音里到处是 a 就命中整张表。
    // 伴星编号 `a`（格利泽 15 A 之类）属单字母词，单键查询已不认。
    assert!(
        (2..=24).contains(&a.len()),
        "`a` 命中数应保持在二十条上下: {names:?}"
    );
    assert!(
        names.contains(&"南门二 A/B"),
        "`a` 应命中 Alpha Centauri: {names:?}"
    );
    assert!(
        names.contains(&"仙女座星系"),
        "`a` 应命中 andromeda: {names:?}"
    );
    assert!(
        !names.contains(&"地球"),
        "`a` 不该因为 diqiu 里有个 a 就命中地球: {names:?}"
    );

    // 任何字母都得能开搜（open 靠首个字符判断成败）
    for c in 'a'..='z' {
        let q = c.to_string();
        assert!(!cat.search(&q).is_empty(), "字母 `{c}` 一个都搜不到");
    }
}
/// 同档位内「检索串更短」的优先：`yinhe` 是「银河系」而不是更长的「银河系中心」。
#[test]
fn type_search_prefers_shorter_key_within_tier() {
    use crate::typeahead::Catalog;
    let cat = Catalog::build(&World::new());
    let pick = |q: &str| {
        cat.search(q)
            .first()
            .map(|h| cat.entry(h.idx).name)
            .unwrap_or_else(|| panic!("`{q}` 应有命中"))
    };
    assert_eq!(pick("yinhe"), "银河系");
    assert_eq!(pick("yinhexi"), "银河系");
    // 打全了就该给银心那一条
    assert_eq!(pick("yinhezhongxin"), "银河系中心");
    // 短串优先不能把原本的首选挤掉
    assert_eq!(pick("hx"), "火星");
    assert_eq!(pick("ma"), "火星");
}

/// 拼音首字母 / 全拼 / 英文 / 中文名四条路都要通，且高亮位置落在展示串里。
#[test]
fn type_search_pinyin_layers_and_highlight() {
    use crate::typeahead::{Catalog, Field};
    let cat = Catalog::build(&World::new());

    // 首字母：hx → 火星，高亮落在两个音节的起点 h、x 上
    let hits = cat.search("hx");
    let first = &hits[0];
    assert_eq!(cat.entry(first.idx).name, "火星");
    assert_eq!(first.field, Field::Initials);
    assert_eq!(first.display, "huo xing");
    assert_eq!(first.spans, vec![0, 4]);

    // 三个音节的首字母
    let hwx = &cat.search("hwx")[0];
    assert_eq!(cat.entry(hwx.idx).name, "海王星");
    assert_eq!(hwx.field, Field::Initials);

    // 全拼走「拼音」，英文名走「英文」
    let full = &cat.search("huoxing")[0];
    assert_eq!(cat.entry(full.idx).name, "火星");
    assert_eq!(full.field, Field::Py);
    assert_eq!(full.spans, vec![0, 1, 2, 4, 5, 6, 7]);

    let en = &cat.search("mars")[0];
    assert_eq!(cat.entry(en.idx).name, "火星");
    assert_eq!(en.field, Field::En);

    // 中文名（中文输入法里直接打「火星」）
    let cn = &cat.search("火星")[0];
    assert_eq!(cn.field, Field::Name);
    assert_eq!(cn.spans, vec![0, 1]);

    // 不管哪条路，高亮下标都得落在展示串里
    for q in ["hx", "huo", "mars", "火星", "a", "x", "diqiu"] {
        for h in cat.search(q) {
            let n = h.display.chars().count();
            assert!(!h.spans.is_empty(), "{q} 命中却没有高亮位置");
            assert!(
                h.spans.iter().all(|i| *i < n),
                "{q} 的高亮越界: {:?} / {}",
                h.spans,
                h.display
            );
        }
    }
}
/// 新增的北极星与北斗七星，英文名和拼音都要能直接搜到。
#[test]
fn type_search_finds_polaris_and_big_dipper() {
    use crate::typeahead::Catalog;

    let cat = Catalog::build(&World::new());
    for (q, name) in [
        ("polaris", "北极星"),
        ("beijixing", "北极星"),
        ("dubhe", "天枢"),
        ("merak", "天璇"),
        ("phecda", "天玑"),
        ("megrez", "天权"),
        ("alioth", "玉衡"),
        ("mizar", "开阳"),
        ("alkaid", "瑶光"),
    ] {
        let hits = cat.search(q);
        let top = cat
            .entry(hits.first().unwrap_or_else(|| panic!("搜不到 `{q}`")).idx)
            .name;
        assert_eq!(top, name, "查询 `{q}` 应命中「{name}」");
    }
}
/// 中文输入法直接上屏：一个 Text 事件里的多个汉字都要进查询串。
#[test]
fn type_search_accepts_chinese_name() {
    let ctx = Context::default();
    let mut app = SolarApp::new_headless();
    settle(&ctx, &mut app);

    frame_events(&ctx, &mut app, 3.0, vec![egui::Event::Text("火星".into())]);
    assert!(app.search_open());
    assert_eq!(app.search_query(), Some("火星"));
    assert_eq!(app.search_pick_name(), Some("火星"));

    frame_events(
        &ctx,
        &mut app,
        3.1,
        vec![key_event(egui::Key::Enter, false)],
    );
    assert!(!app.search_open(), "回车应结束搜索");
    assert!(app.camera_state().flying, "回车应触发飞向目标");
}
/// 高亮是否真的画到了正确的字母上：从 egui 的图元里把 HUD 那行取出来看颜色。
///
/// 比肉眼看截图更硬：`hx` 命中「拼音首字母」，HUD 那行应当是 `huo xing`，
/// 其中 h（第 0 个字符）与 x（第 4 个字符）是暖色，其余是弱色。
#[test]
fn type_search_highlight_lands_on_matched_letters() {
    use crate::app::{SUB, WARM};

    let ctx = Context::default();
    let mut app = SolarApp::new_headless();
    settle(&ctx, &mut app);

    let _ = frame_events(&ctx, &mut app, 3.0, vec![egui::Event::Text("hx".into())]);
    assert!(app.search_open());
    // Area 的图元落后一帧才进 shapes，再跑一帧空的把它画出来
    let out = frame_events(&ctx, &mut app, 3.1, vec![]);

    let mut rows = Vec::new();
    collect_text(&out.shapes, &mut rows);
    let row = rows
        .iter()
        .find(|(text, _)| text == "huo xing")
        .unwrap_or_else(|| panic!("HUD 里没有 `huo xing`：{:?}", texts(&rows)));

    assert_eq!(row.1[0], ('h', WARM), "h 应高亮");
    assert_eq!(row.1[4], ('x', WARM), "x 应高亮");
    assert_eq!(row.1[1], ('u', SUB), "u 不该高亮");
    assert_eq!(row.1[2], ('o', SUB), "o 不该高亮");

    // 原因标签也要出现在 HUD 上，且用强调色
    let reason = rows
        .iter()
        .find(|(text, _)| text == "拼音首字母")
        .expect("HUD 应标出「拼音首字母」");
    assert_eq!(reason.1[0].1, WARM, "原因标签应为强调色");
}

/// 本星系群：拼音、英文都能搜到，命中后飞到跟前按长轴半径取景。
#[test]
fn type_search_finds_andromeda_and_frames_it() {
    let ctx = Context::default();
    let mut app = SolarApp::new_headless();
    settle(&ctx, &mut app);

    // 拼音首字母 `xnz`、整串拼音 `xiannv`、英文 `andromeda` 都应落到仙女座星系
    let mut t = 5.0_f64;
    for q in ["xnz", "xiannv", "andromeda"] {
        for c in q.chars() {
            t += 0.1;
            type_char(&ctx, &mut app, t, &c.to_string());
        }
        assert_eq!(app.search_query(), Some(q), "查询串应累积");
        assert_eq!(
            app.search_pick_name(),
            Some("仙女座星系"),
            "`{q}` 的首选应是仙女座星系"
        );
        t += 0.1;
        frame_events(&ctx, &mut app, t, vec![key_event(egui::Key::Escape, false)]);
        assert!(!app.search_open(), "Esc 应退出搜索");
    }

    // 回车跳转：注视点应落在 M31，视距约 4.8 倍盘半径（星系取景比天体近得多，看得清旋臂）
    type_char(&ctx, &mut app, t + 0.1, "x");
    type_char(&ctx, &mut app, t + 0.2, "n");
    type_char(&ctx, &mut app, t + 0.3, "z");
    frame_events(
        &ctx,
        &mut app,
        t + 0.4,
        vec![key_event(egui::Key::Enter, false)],
    );
    assert!(!app.search_open());
    for i in 0..200 {
        frame_events(&ctx, &mut app, t + 0.5 + i as f64 / 60.0, Vec::new());
    }

    let m31 = World::new()
        .galaxies
        .iter()
        .find(|g| g.name == "仙女座星系")
        .copied()
        .unwrap();
    let cam = app.camera_state();
    assert!(
        (cam.target - m31.pos()).length() < 1e5,
        "应飞到仙女座星系: {:?} vs {:?}",
        cam.target,
        m31.pos()
    );
    // 与 `focus_frac` 的星系取景约定一致：盘半径占画面半高 45%，即约 4.8 个盘半径开外
    let want = cam.dist / m31.radius_au();
    assert!(
        (4.5..=5.0).contains(&want),
        "视距应是盘半径的 4.8 倍左右: {want}"
    );
}

/// 银河系：相机在盘内时不画（她只是身后的星带），离开盘面后逐渐显形。
#[test]
fn milky_way_disk_appears_only_after_leaving_it() {
    let w = World::new();
    let n = w.galaxies.len();
    let mw = &w.milky_way;
    let r = mw.radius_au();

    // 太阳系里：只有河外星系
    let inside = draw::visible_galaxies(&w, Vec3::ZERO);
    assert_eq!(inside.len(), n, "盘内不应出现银河系贴片");

    // 距银心 0.8R：淡入中
    let eye = mw.pos() + Vec3::new(1.0, 0.0, 0.0) * (0.8 * r);
    let mid = draw::visible_galaxies(&w, eye);
    assert_eq!(mid.len(), n + 1);
    assert_eq!(mid[n].0.name, "银河系");
    assert!(
        mid[n].1 > 0.1 && mid[n].1 < 0.9,
        "0.8R 处应在淡入：{}",
        mid[n].1
    );

    // 距银心 1.2R：完整显示
    let eye = mw.pos() + Vec3::new(1.0, 0.0, 0.0) * (1.2 * r);
    let out = draw::visible_galaxies(&w, eye);
    assert_eq!(out.len(), n + 1);
    assert!(
        (out[n].1 - 1.0).abs() < 1e-6,
        "1.2R 处应完全显示：{}",
        out[n].1
    );
}

/// 「本星系群」预设下：星系是盘面贴片（每张 6 个顶点、带盘面 uv），不再是球体；
/// 8 个河外成员 + 银河系都在场景里。
#[test]
fn localgroup_scene_draws_galaxy_disks_not_spheres() {
    let world = World::new();
    let r = crate::app::preset_radius("localgroup").expect("应有本星系群预设");
    let cam = Camera::from_pose(Vec3::ZERO, 0.6, 0.5, Camera::dist_for_radius(r));
    let sd = draw::build_scene(&cam, &Scene::default(), &world, rect(), 1.0);

    assert_eq!(sd.galaxies.len() % 6, 0, "每张贴片 6 个顶点");
    let quads = sd.galaxies.len() / 6;
    // 这一步视距（约 760 万光年）下最小的矮星系不到半像素，按设计不画贴片；
    // 但大部分成员 + 银河系必须是以盘面贴片画的
    assert!(
        quads >= world.galaxies.len() - 2,
        "应至少画出 {} 张盘，实际 {quads}",
        world.galaxies.len() - 2
    );
    let mw = world.milky_way.pos();
    // 顶点是贴片的四个角（中心 ± 轴），取每 6 个顶点的质心还原盘心
    let has_milky_way = sd.galaxies.as_chunks::<6>().0.iter().any(|c| {
        let mut p = cam.eye();
        for v in c {
            p = p + Vec3::new(
                f64::from(v.pos[0]),
                f64::from(v.pos[1]),
                f64::from(v.pos[2]),
            ) * (1.0 / 6.0);
        }
        // 相对坐标是 f32：7.6e9 AU 处量化步长约 500 AU，容差取 0.1 个盘半径
        (p - mw).length() < 0.1 * world.milky_way.radius_au()
    });
    assert!(has_milky_way, "盘外看本星系群，银河系应以贴片出现");
    // 贴片顶点：uv 在 ±1 的盘面坐标里，颜色是 RGB + 不透明度
    for v in &sd.galaxies {
        assert!(
            v.uv[0].abs() <= 1.0 && v.uv[1].abs() <= 1.0,
            "uv={:?}",
            v.uv
        );
        assert!(
            v.color[3] > 0.0 && v.color[3] <= 1.0,
            "alpha={}",
            v.color[3]
        );
    }
    // 注：星表里的「银河系中心」本身仍是一个远距点源（球心离银心约 0.6 万 AU），
    // 与星系贴片不冲突，这里不再对球体做排除。
}

/// 光速演示：光到达邻近星系时，读数里必须点名它们。
#[test]
fn light_reaches_nearby_galaxies() {
    let w = World::new();
    let year = 365.25 * 86_400.0;

    // 10 万光年：还没到大麦哲伦云（16 万光年）
    let early = draw::light_reached(&w, 1.0e5 * year);
    assert!(!early.contains("大麦哲伦云"), "early={early}");

    // 20 万光年：麦哲伦云已到，仙女座还没到
    let magellanic = draw::light_reached(&w, 2.0e5 * year);
    assert!(magellanic.contains("大麦哲伦云"), "{magellanic}");
    assert!(!magellanic.contains("仙女座星系"), "{magellanic}");

    // 260 万光年：仙女座这一片全部点亮（取最近 3 个，M32/M31/M110 距离相近）
    let local_group = draw::light_reached(&w, 2.6e6 * year);
    assert!(local_group.contains("仙女座星系"), "{local_group}");
    assert!(!local_group.contains("三角座星系"), "{local_group}");

    // 300 万光年：M33 也到了
    let all = draw::light_reached(&w, 3.0e6 * year);
    assert!(all.contains("三角座星系"), "{all}");
}

/// 「本星系群」预设的视距必须落在相机上限内，否则会被 clamp 到别的取景。
#[test]
fn localgroup_preset_fits_camera_limit() {
    let r = crate::app::preset_radius("localgroup").expect("应有本星系群预设");
    let dist = Camera::dist_for_radius(r);
    assert!(
        dist < camera::DIST_MAX,
        "预设视距 {dist} 应小于上限 {}",
        camera::DIST_MAX
    );
    // 至少要把 273 万光年的 M33 框进视野
    assert!(r > 2.73e6 * crate::world::LY_AU);
}

/// 把一帧里所有文字图元摊平成（整行文本, 每个字符及其颜色）。
fn collect_text(
    shapes: &[egui::epaint::ClippedShape],
    out: &mut Vec<(String, Vec<(char, egui::Color32)>)>,
) {
    for s in shapes {
        collect_shape(&s.shape, out);
    }
}

fn collect_shape(s: &egui::epaint::Shape, out: &mut Vec<(String, Vec<(char, egui::Color32)>)>) {
    match s {
        egui::epaint::Shape::Text(t) => {
            let job = &t.galley.job;
            let mut per_char = Vec::new();
            for (byte, ch) in job.text.char_indices() {
                let color = job
                    .sections
                    .iter()
                    .find(|sec| sec.byte_range.start.0 <= byte && byte < sec.byte_range.end.0)
                    .map_or(egui::Color32::PLACEHOLDER, |sec| sec.format.color);
                per_char.push((ch, color));
            }
            out.push((job.text.clone(), per_char));
        }
        egui::epaint::Shape::Vec(v) => {
            for inner in v {
                collect_shape(inner, out);
            }
        }
        _ => {}
    }
}

fn texts(rows: &[(String, Vec<(char, egui::Color32)>)]) -> Vec<&str> {
    rows.iter().map(|(t, _)| t.as_str()).collect()
}

/* ============================ 纯净地图模式（Tab） ============================ */

/// 一次完整的 Tab 点击：按下 + 抬起。
/// egui 会在 begin_frame 里按自己的 keys_down 集合覆盖 repeat 字段，
/// 所以「连发」要靠「按下后不抬起再按一次」来模拟，而不是传给 key_event 的 repeat 参数。
fn tab_toggle() -> Vec<egui::Event> {
    vec![
        key_event(egui::Key::Tab, false),
        egui::Event::Key {
            key: egui::Key::Tab,
            physical_key: None,
            pressed: false,
            repeat: false,
            modifiers: Default::default(),
        },
    ]
}

/// Tab 开、再 Tab 关；长按连发（repeat）不该反复翻转。
#[test]
fn tab_toggles_clean_map() {
    let ctx = Context::default();
    let mut app = SolarApp::new_headless();
    frame_events(&ctx, &mut app, 0.0, Vec::new());
    assert!(!app.clean_map(), "默认不是纯净模式");

    // 首次按下：切换开
    frame_events(&ctx, &mut app, 0.1, vec![key_event(egui::Key::Tab, false)]);
    assert!(app.clean_map(), "Tab 应开启纯净地图");

    // 不抬起再按一次：egui 判为 repeat，不该切回
    frame_events(&ctx, &mut app, 0.2, vec![key_event(egui::Key::Tab, true)]);
    assert!(app.clean_map(), "长按连发不该切换");

    // 抬起后重新按：切换关
    frame_events(
        &ctx,
        &mut app,
        0.3,
        vec![egui::Event::Key {
            key: egui::Key::Tab,
            physical_key: None,
            pressed: false,
            repeat: false,
            modifiers: Default::default(),
        }],
    );
    frame_events(&ctx, &mut app, 0.4, tab_toggle());
    assert!(!app.clean_map(), "再按 Tab 应恢复");
}

/// 纯净模式：三块面板、比例尺、搜索 HUD 全部不画；地图本体（可点目标）仍在。
#[test]
fn clean_map_hides_panels_but_keeps_scene() {
    let ctx = Context::default();
    let mut app = SolarApp::new_headless();
    // Area 的图元落后一帧才进 shapes：先跑一帧建立面板，再取一帧读它们的文字
    frame_events(&ctx, &mut app, 0.0, Vec::new());
    let before = frame_events(&ctx, &mut app, 0.1, Vec::new());
    let mut rows = Vec::new();
    collect_text(&before.shapes, &mut rows);
    let before_texts = texts(&rows);
    assert!(
        before_texts.iter().any(|t| t.contains("fake star system")),
        "常态应有读数面板：{:?}",
        texts(&rows)
    );
    assert!(
        before_texts.iter().any(|t| t.contains("天体列表")),
        "常态应有天体列表面板"
    );
    assert!(!app.panel_rects().is_empty(), "常态应登记面板矩形");

    frame_events(&ctx, &mut app, 0.2, tab_toggle());
    assert!(app.clean_map());
    frame_events(&ctx, &mut app, 0.3, Vec::new());
    let after = frame_events(&ctx, &mut app, 0.4, Vec::new());
    let mut rows = Vec::new();
    collect_text(&after.shapes, &mut rows);
    let after_texts = texts(&rows);
    assert!(
        !after_texts.iter().any(|t| t.contains("fake star system")),
        "纯净模式不该有读数面板"
    );
    assert!(
        !after_texts.iter().any(|t| t.contains("天体列表")),
        "纯净模式不该有天体列表"
    );
    assert!(
        !after_texts.iter().any(|t| t.contains("跳到")),
        "纯净模式不该有预设按钮"
    );
    assert!(app.panel_rects().is_empty(), "纯净模式不该登记任何面板矩形");
    assert!(!app.hits().is_empty(), "地图本体的可点目标应照常绘制");
}

/// 纯净模式仍保留标签：没名字就认不出天体。label_ok 是绘制/拾取共用的唯一口径。
#[test]
fn clean_map_keeps_labels() {
    let normal = Scene::default();
    let clean = Scene {
        clean_map: true,
        ..Scene::default()
    };
    assert!(normal.label_ok(99), "常态应放全部标签");
    assert!(clean.label_ok(99), "纯净模式仍应放标签，否则认不出天体");
    assert!(clean.label_ok(8));
}

/// 纯净模式：天体名称标签仍在 shapes 里，才能认出地图上的天体。
#[test]
fn clean_map_renders_object_labels() {
    let ctx = Context::default();
    let mut app = SolarApp::new_headless();
    frame_events(&ctx, &mut app, 0.0, Vec::new());
    frame_events(&ctx, &mut app, 0.1, tab_toggle());
    assert!(app.clean_map());
    let out = frame_events(&ctx, &mut app, 0.2, Vec::new());
    let mut rows = Vec::new();
    collect_text(&out.shapes, &mut rows);
    let after_texts = texts(&rows);
    assert!(
        after_texts.iter().any(|t| t.contains("太阳")),
        "纯净模式仍应渲染天体标签（如太阳）：{:?}",
        after_texts
    );
}

/// 纯净模式：打字搜索不启动，方向键平移照常；恢复后搜索重新可用。
#[test]
fn clean_map_keeps_camera_navigation_but_suppresses_search() {
    let ctx = Context::default();
    let mut app = SolarApp::new_headless();
    frame_events(&ctx, &mut app, 0.0, Vec::new());
    frame_events(&ctx, &mut app, 0.1, tab_toggle());
    assert!(app.clean_map());

    type_char(&ctx, &mut app, 0.2, "m");
    assert!(!app.search_open(), "纯净模式不弹搜索 HUD");

    let before = app.camera_state().target;
    frame_events(
        &ctx,
        &mut app,
        0.3,
        vec![key_event(egui::Key::ArrowLeft, false)],
    );
    let after = app.camera_state().target;
    assert!(
        before.distance(after) > 1e-9,
        "纯净模式下方向键仍应平移镜头"
    );

    frame_events(&ctx, &mut app, 0.4, tab_toggle());
    assert!(!app.clean_map());
    type_char(&ctx, &mut app, 0.5, "m");
    assert!(app.search_open(), "恢复后打字搜索应重新可用");
}

/* ============================ GPU：星系贴片着色器 ============================ */

/// 最小 `block_on`：wgpu 的适配器/设备请求不需要真正的唤醒，轮询到就绪即可（带超时，免得 CI 上挂死）。
fn block_on<F: std::future::Future>(fut: F) -> F::Output {
    use std::task::{Context, Poll, Waker};
    use std::time::{Duration, Instant};
    let mut fut = Box::pin(fut);
    let waker = Waker::noop();
    let mut cx = Context::from_waker(waker);
    let deadline = Instant::now() + Duration::from_secs(60);
    loop {
        match fut.as_mut().poll(&mut cx) {
            Poll::Ready(v) => return v,
            Poll::Pending if Instant::now() > deadline => panic!("GPU 请求超时"),
            Poll::Pending => std::thread::park_timeout(Duration::from_millis(5)),
        }
    }
}

/// 无头设备：有适配器就用第一个，没有（CI / 无驱动）返回 `None`，调用方跳过。
fn headless_device() -> Option<(egui_wgpu::wgpu::Device, egui_wgpu::wgpu::Queue)> {
    use egui_wgpu::wgpu;
    let instance = wgpu::Instance::new(wgpu::InstanceDescriptor::new_without_display_handle());
    let mut adapters = block_on(instance.enumerate_adapters(wgpu::Backends::all()));
    let adapter = adapters.pop()?;
    let (device, queue) = block_on(adapter.request_device(&wgpu::DeviceDescriptor {
        label: Some("headless-test"),
        ..Default::default()
    }))
    .ok()?;
    Some((device, queue))
}

/// 预览用相机：在 +X 处看向原点（屏幕右 = +Y，屏幕上 = +Z），离盘 `PREVIEW_DIST`。
const PREVIEW_DIST: f64 = 1.0e9;

/// 一张盘的贴片：长轴沿屏幕右，绕长轴倾斜 `tilt`（0 = 正视），长轴半径在屏幕上占 `r_px` 像素。
fn preview_quad(
    g: &crate::world::Galaxy,
    center: Vec3,
    r_px: f64,
    tilt: f64,
    height_px: f64,
) -> render3d::GalaxyQuad {
    let r = r_px * PREVIEW_DIST * (camera::FOV_Y * 0.5).tan() / (height_px * 0.5);
    render3d::GalaxyQuad {
        center,
        radius_au: r,
        axis_a: Vec3::new(0.0, 1.0, 0.0),
        axis_b: Vec3::new(tilt.sin(), 0.0, tilt.cos()),
        rgb: g.rgb,
        shape: g.shape.id(),
        seed: g.seed,
        bar: g.bar,
        detail: draw::galaxy_detail(r_px),
        alpha: 1.0,
    }
}

fn render_quads(
    gpu: &mut render3d::GpuState,
    device: &egui_wgpu::wgpu::Device,
    queue: &egui_wgpu::wgpu::Queue,
    size: u32,
    quads: &[render3d::GalaxyQuad],
) -> Vec<u8> {
    let cam = Camera::from_pose(Vec3::ZERO, 0.0, 0.0, PREVIEW_DIST);
    let mut sd = render3d::SceneData::new(cam.view_proj_local(1.0), cam.eye(), size, size);
    for q in quads {
        sd.push_galaxy(q);
    }
    let px = gpu
        .render_readback(device, queue, &sd)
        .expect("离屏回读失败");
    assert_eq!(px.len(), (size * size * 4) as usize);
    px
}

/// 读一个像素的亮度（0~1）。
fn lum(px: &[u8], x: usize, y: usize, w: usize) -> f32 {
    let i = (y * w + x) * 4;
    (0.2126 * f32::from(px[i]) + 0.7152 * f32::from(px[i + 1]) + 0.0722 * f32::from(px[i + 2]))
        / 255.0
}

/// 盘面与视线的夹角：`b` 是盘内的短轴单位向量，它在视线方向上的分量就是 `sin(倾角)`。
fn tilt_of(g: &crate::world::Galaxy) -> f64 {
    (g.axis_b.dot(g.pos().normalized())).abs().asin()
}

/// 比「背景 + `d`」亮的像素的外接框：(左, 上, 右, 下)。
fn bright_bbox(px: &[u8], w: usize, bg: f32, d: f32) -> (usize, usize, usize, usize) {
    let (mut l, mut t, mut r, mut b) = (w, w, 0, 0);
    for y in 0..w {
        for x in 0..w {
            if lum(px, x, y, w) > bg + d {
                l = l.min(x);
                r = r.max(x);
                t = t.min(y);
                b = b.max(y);
            }
        }
    }
    (l, t, r, b)
}

fn png_crc32(data: &[u8]) -> u32 {
    let mut c = !0u32;
    for &b in data {
        c ^= u32::from(b);
        for _ in 0..8 {
            c = if c & 1 != 0 {
                0xEDB8_8320 ^ (c >> 1)
            } else {
                c >> 1
            };
        }
    }
    !c
}

/// 极简 PNG 写出（8 位 RGBA，不压缩过滤行），给目视检查预览图用。
fn write_png(path: &std::path::Path, w: u32, h: u32, rgba: &[u8]) -> std::io::Result<()> {
    use std::io::Write;
    fn chunk(out: &mut impl Write, kind: &[u8; 4], body: &[u8]) -> std::io::Result<()> {
        out.write_all(&(body.len() as u32).to_be_bytes())?;
        let mut buf = Vec::with_capacity(body.len() + 8);
        buf.extend_from_slice(kind);
        buf.extend_from_slice(body);
        out.write_all(&buf)?;
        out.write_all(&png_crc32(&buf).to_be_bytes())
    }
    let f = std::fs::File::create(path)?;
    let mut out = std::io::BufWriter::new(f);
    out.write_all(b"\x89PNG\r\n\x1a\n")?;
    let mut ihdr = Vec::new();
    ihdr.extend_from_slice(&w.to_be_bytes());
    ihdr.extend_from_slice(&h.to_be_bytes());
    ihdr.extend_from_slice(&[8, 6, 0, 0, 0]);
    chunk(&mut out, b"IHDR", &ihdr)?;
    let mut raw = Vec::with_capacity((w * h * 4 + h) as usize);
    for row in rgba.chunks_exact((w * 4) as usize) {
        raw.push(0);
        raw.extend_from_slice(row);
    }
    let mut z = flate2::write::ZlibEncoder::new(Vec::new(), flate2::Compression::fast());
    z.write_all(&raw)?;
    chunk(&mut out, b"IDAT", &z.finish()?)?;
    chunk(&mut out, b"IEND", &[])
}

/// 着色器真编译 + 真渲染：旋臂可辨、盘缘是圆的（不是方的）、倾斜后压成真实的视椭圆、
/// 远看缩成小光斑；顺手出一张九宫格预览图 `target/galaxy_preview.png` 供目视检查。
#[test]
fn gpu_galaxy_disks_render() {
    use crate::world::Galaxy;
    let Some((device, queue)) = headless_device() else {
        eprintln!("无可用 GPU 适配器，跳过星系着色器测试");
        return;
    };
    let w = World::new();
    let find = |name: &str| {
        *w.galaxies
            .iter()
            .find(|g| g.name == name)
            .unwrap_or_else(|| panic!("应有 {name}"))
    };
    let m31: Galaxy = find("仙女座星系");
    let mut gpu = render3d::GpuState::new(&device, egui_wgpu::wgpu::TextureFormat::Rgba8UnormSrgb);
    let center = Vec3::ZERO;
    let render = |gpu: &mut render3d::GpuState, quads: &[render3d::GalaxyQuad], size: u32| {
        render_quads(gpu, &device, &queue, size, quads)
    };

    // ---- 正视：旋臂、圆盘缘、亮核 ----
    let face = render(
        &mut gpu,
        &[preview_quad(&m31, center, 100.0, 0.0, 256.0)],
        256,
    );
    let bg = lum(&face, 2, 2, 256);
    let nucleus = lum(&face, 128, 128, 256);
    assert!(nucleus > 0.9, "星系核应过曝，亮度 {nucleus}");
    let (l, t, r, b) = bright_bbox(&face, 256, bg, 0.01);
    assert!(
        (r - l).abs_diff(b - t) < 20,
        "正视的盘应近似为圆：宽 {} 高 {}",
        r - l,
        b - t
    );
    assert!(
        (r - l) > 172 && (r - l) < 204,
        "盘径应接近 2R（软边从 0.86R 起）：{}",
        r - l
    );
    // 贴片的四角（盘面坐标 r≈1.4）必须完全透明：盘是圆的，不是方块
    for (x, y) in [(10, 10), (245, 10), (10, 245), (245, 245)] {
        assert!(lum(&face, x, y, 256) <= bg + 0.005, "({x},{y}) 应仍是背景");
    }
    // 0.5R 圆环：旋臂亮、臂间暗
    let ring: Vec<f32> = (0..720)
        .map(|k| {
            let a = k as f64 * std::f64::consts::TAU / 720.0;
            lum(
                &face,
                (128.0 + 50.0 * a.cos()).round() as usize,
                (128.0 + 50.0 * a.sin()).round() as usize,
                256,
            )
        })
        .collect();
    let lo = ring.iter().copied().fold(1.0f32, f32::min);
    let hi = ring.iter().copied().fold(0.0f32, f32::max);
    let mean = ring.iter().sum::<f32>() / ring.len() as f32;
    eprintln!("正视 0.5R 圆环：lo={lo:.3} hi={hi:.3} mean={mean:.3} bg={bg:.3}");
    assert!(
        hi - lo > 0.8 * mean,
        "旋臂应有明暗起伏：lo={lo} hi={hi} mean={mean}"
    );

    // ---- 倾斜：压成观测到的视椭圆（M31 约 3.17 : 1） ----
    let tilt = tilt_of(&m31);
    let side = render(
        &mut gpu,
        &[preview_quad(&m31, center, 100.0, tilt, 256.0)],
        256,
    );
    let (l, t, r, b) = bright_bbox(&side, 256, bg, 0.01);
    let (bw, bh) = ((r - l) as f64, (b - t) as f64);
    let ratio = bh / bw;
    eprintln!(
        "倾斜 {:.1}°：宽 {bw} 高 {bh} 比 {ratio:.3}（应为 {}）",
        tilt.to_degrees(),
        tilt.cos()
    );
    assert!(
        (ratio - tilt.cos()).abs() < 0.06,
        "视椭圆轴比 {ratio} 应接近 cos(倾角) {}",
        tilt.cos()
    );
    // 倾斜后核球仍亮
    assert!(lum(&side, 128, 128, 256) > 0.9);

    // ---- 远看：只剩一团有核的小光斑，但不再是球体着色 ----
    let far = render(
        &mut gpu,
        &[preview_quad(&m31, center, 5.0, tilt, 256.0)],
        256,
    );
    assert!(
        lum(&far, 128, 128, 256) > bg + 0.05,
        "远处的星系应仍是个亮点"
    );
    let (fl, ft, fr, fb) = bright_bbox(&far, 256, bg, 0.01);
    assert!(
        fr - fl < 24 && fb - ft < 24,
        "远处的星系应缩成小光斑，实际外接框 {fl},{ft}..{fr},{fb}"
    );

    // ---- 银河系从外面看：按真实姿态倾斜（从仙女座方向看） ----
    let mw = w.milky_way;
    let from_m31 = (m31.pos() - mw.pos()).normalized();
    let mw_tilt = mw.normal().dot(from_m31).abs().acos();
    eprintln!("从仙女座方向看银河系：倾角 {:.1}°", mw_tilt.to_degrees());

    // ---- 九宫格预览图 ----
    let cell_px = 256.0;
    let cell_au = cell_px * PREVIEW_DIST * (camera::FOV_Y * 0.5).tan() / (cell_px * 3.0 * 0.5);
    let lmc = find("大麦哲伦云");
    let smc = find("小麦哲伦云");
    let m33 = find("三角座星系");
    let m32 = find("M32");
    let m110 = find("M110");
    let sgr = find("人马座矮椭球星系");
    // (星系, 倾角)；行从上到下、列从左到右
    let grid: [(Galaxy, f64); 9] = [
        (m31, 0.0),
        (m31, tilt),
        (mw, mw_tilt),
        (lmc, 0.0),
        (smc, 0.35),
        (m33, 0.0),
        (m32, 0.0),
        (m110, 0.0),
        (sgr, 0.0),
    ];
    let quads: Vec<render3d::GalaxyQuad> = grid
        .iter()
        .enumerate()
        .map(|(i, (g, tilt))| {
            let (col, row) = (i % 3, i / 3);
            let c = Vec3::new(
                0.0,
                (col as f64 - 1.0) * cell_au,
                (1.0 - row as f64) * cell_au,
            );
            preview_quad(g, c, 96.0, *tilt, cell_px * 3.0)
        })
        .collect();
    let sheet = render(&mut gpu, &quads, 768);
    let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("target")
        .join("galaxy_preview.png");
    write_png(&path, 768, 768, &sheet).expect("写预览图");
    eprintln!("星系预览图：{}", path.display());
}

/// 太阳系在画面里就没有方位牌；不在画面里时圆牌贴在太阳系所指的画布边上，
/// 那一侧被面板挡住时沿边缘让开。
#[test]
fn sun_hint_points_toward_the_solar_system() {
    let ctx = Context::default();
    let r = rect();
    let hint = |target: Vec3, yaw: f64, obstacles: &[Rect]| -> Option<draw::SunHint> {
        let cam = Camera::from_pose(target, yaw, 0.0, 1.0);
        let mut out = None;
        ctx.run_ui(
            RawInput {
                screen_rect: Some(r),
                ..Default::default()
            },
            |ui| {
                out = draw::draw_sun_hint(ui.painter(), &cam, r, Vec3::ZERO, obstacles, None);
            },
        )
        .textures_delta
        .clear();
        out
    };
    // 相机在太阳外侧回望：太阳在画面正中
    assert!(
        hint(Vec3::new(30.0, 0.0, 0.0), 0.0, &[]).is_none(),
        "太阳在画面里时不该有方位牌"
    );

    // 相机绕到侧面：太阳在视线右侧 → 圆牌贴右边
    let h = hint(Vec3::new(30.0, 0.0, 0.0), std::f64::consts::FRAC_PI_2, &[])
        .expect("太阳在画面外，应有方位牌");
    assert!(
        h.dir.x > 0.99 && h.dir.y.abs() < 0.01,
        "应指向右：{:?}",
        h.dir
    );
    let c = h.rect.center();
    assert!(c.x > W - 120.0, "应贴着右边：{c:?}");
    assert!((c.y - H * 0.5).abs() < 2.0, "应在右边正中：{c:?}");
    assert!(
        r.contains_rect(h.rect),
        "方位牌应完整落在画布内：{:?}",
        h.rect
    );

    // 右半边被列表面板占着 → 让到上边或下边，不压在面板上
    let panel = Rect::from_min_size(egui::pos2(W * 0.5, 0.0), egui::vec2(W * 0.5, H));
    let h = hint(
        Vec3::new(30.0, 0.0, 0.0),
        std::f64::consts::FRAC_PI_2,
        &[panel],
    )
    .expect("有面板也应有方位牌");
    assert!(!h.rect.intersects(panel), "不该压在面板上：{:?}", h.rect);
    assert!(
        h.rect.center().y < H * 0.5 - 100.0 || h.rect.center().y > H * 0.5 + 100.0,
        "应让到上边或下边：{:?}",
        h.rect
    );

    // 太阳在相机背后（相机在太阳与注视点之间）：没有屏幕方向可言，仍然给出牌
    let h = hint(Vec3::new(30.0, 0.0, 0.0), std::f64::consts::PI, &[])
        .expect("太阳在背后时也应有方位牌");
    assert!(r.contains_rect(h.rect), "{:?}", h.rect);

    // 太阳在相机前方但出了画面（离注视点 1 AU，视线偏 45°）
    let h = hint(Vec3::new(1.0, 0.0, 0.0), std::f64::consts::FRAC_PI_2, &[])
        .expect("太阳在画面外，应有方位牌");
    assert!(h.dir.x > 0.6, "应指向右下/右上侧：{:?}", h.dir);
}

/// `pose_for_offset`：绕注视点转过去后，另一个点落在指定的屏幕位置上，距离不变。
#[test]
fn pose_for_offset_keeps_both_in_view() {
    let aspect = f64::from(W) / f64::from(H);
    // (注视点, 相机距离)。离太阳 1 AU 的注视点必须用比 1 AU 近的距离：
    // 否则从以它为球心的球面上看，太阳永远在视轴 11° 以内，到不了屏幕边缘
    let cases = [
        (Vec3::new(30.0, 5.0, -2.0), 5.0),
        (Vec3::new(1.0, 0.0, 0.0), 0.5),
        (Vec3::new(1.0e5, -2.0e5, 3.0e4), 5.0),
    ];
    let offsets: [(f64, f64); 4] = [(0.6, 0.0), (-0.5, 0.4), (0.0, -0.6), (0.3, 0.9)];
    for (target, dist) in cases {
        for ndc in offsets {
            let cam = Camera::from_pose(target, 0.7, 0.3, dist);
            let want = egui::vec2(ndc.0 as f32, ndc.1 as f32);
            let (yaw, pitch) = cam
                .pose_for_offset(Vec3::ZERO, want, aspect)
                .unwrap_or_else(|| panic!("{target:?} ndc {ndc:?} 应有解"));
            let turned = Camera::from_pose(target, yaw, pitch, cam.dist);
            assert_eq!(turned.dist, cam.dist, "距离不变");
            let p = turned
                .project_raw(Vec3::ZERO, &rect())
                .expect("转向后太阳应在相机前方");
            let (gx, gy) = (
                (f64::from(p.x) / f64::from(W)) * 2.0 - 1.0,
                1.0 - (f64::from(p.y) / f64::from(H)) * 2.0,
            );
            let err = ((gx - ndc.0).powi(2) + (gy - ndc.1).powi(2)).sqrt();
            assert!(
                err < 0.01,
                "{:?}：太阳应落在 {:?}，实际 ({gx:.3}, {gy:.3})",
                target,
                ndc
            );
        }
    }
    // 注视点就是太阳：没有「转到哪」可言
    let cam = Camera::from_pose(Vec3::ZERO, 0.7, 0.3, 5.0);
    assert!(
        cam.pose_for_offset(Vec3::ZERO, egui::vec2(0.5, 0.0), aspect)
            .is_none()
    );
}

/// 飞到别的恒星后太阳系不在画面里 → 出现方位牌；点它 = 绕注视点转向：
/// 太阳系进画面、注视点和距离都不变、方位牌随之消失。
#[test]
fn clicking_sun_hint_turns_toward_the_solar_system() {
    let ctx = Context::default();
    let mut app = SolarApp::new_headless();
    let world = World::new();
    let proxima = *world
        .stars
        .iter()
        .find(|s| s.name == "比邻星")
        .expect("应有比邻星");
    app.focus_at(proxima.pos(), crate::world::STAR_RADIUS_AU);
    let mut t = 0.0;
    let mut step = |app: &mut SolarApp, mut events: Vec<egui::Event>, n: usize| {
        for _ in 0..n {
            t += 1.0 / 60.0;
            frame_events(&ctx, app, t, std::mem::take(&mut events));
        }
    };
    step(&mut app, Vec::new(), 600);

    // 相机保留原来的观察角，太阳系可能碰巧在画面里：不在画面里时拖一下再找
    let start = rect().center();
    let mut hint = None;
    for _ in 0..6 {
        if let Some(h) = app.sun_hint() {
            hint = Some(h);
            break;
        }
        step(&mut app, vec![egui::Event::PointerMoved(start)], 1);
        step(&mut app, press_at(start), 1);
        step(
            &mut app,
            vec![egui::Event::PointerMoved(start + Vec2::new(260.0, 0.0))],
            2,
        );
        step(
            &mut app,
            vec![egui::Event::PointerButton {
                pos: start + Vec2::new(260.0, 0.0),
                button: egui::PointerButton::Primary,
                pressed: false,
                modifiers: Default::default(),
            }],
            30,
        );
    }
    let hint = hint.expect("在比邻星旁应有太阳系方位牌");
    let cam = app.camera_state();
    let sun_on_screen = |cam: &Camera| {
        cam.project_raw(Vec3::ZERO, &rect())
            .is_some_and(|p| rect().contains(p))
    };
    assert!(!sun_on_screen(&cam), "前提：太阳系不在画面里");

    let p = hint.rect.center();
    step(&mut app, vec![egui::Event::PointerMoved(p)], 1);
    step(&mut app, press_at(p), 1);
    step(
        &mut app,
        vec![egui::Event::PointerButton {
            pos: p,
            button: egui::PointerButton::Primary,
            pressed: false,
            modifiers: Default::default(),
        }],
        90,
    );

    let after = app.camera_state();
    assert!(sun_on_screen(&after), "点方位牌后太阳系应在画面里");
    assert!(after.target.distance(cam.target) < 1e-9, "注视点不变");
    assert!((after.dist / cam.dist - 1.0).abs() < 1e-9, "距离不变");
    // 注视对象仍在屏幕中心
    let c = after
        .project_raw(cam.target, &rect())
        .expect("注视对象应在画面里");
    assert!((c - rect().center()).length() < 1.0, "{c:?}");
    assert!(app.sun_hint().is_none(), "太阳系进了画面，方位牌应消失");
}

/* ============================ 行星环 ============================ */

/// 土星环是真半径还是"两圈线"的老样子：内外缘、8 条环带、卡西尼缝的稀薄程度、
/// 环面法线跟着极轴走（相对黄道倾斜 26.73°）。
#[test]
fn saturn_ring_uses_real_band_radii() {
    let w = World::new();
    let saturn = w.body("saturn");
    let ring = saturn.ring.expect("土星应有环");

    // 真实环缘：D 环内缘 66,900 km，F 环外缘 140,210 km
    assert!((ring.r_in_km - 66_900.0).abs() < 1.0, "{}", ring.r_in_km);
    assert!((ring.r_out_km - 140_210.0).abs() < 1.0, "{}", ring.r_out_km);
    // 相对本体（平均半径 58,232 km）：1.149 R ~ 2.407 R
    let r = saturn.rkm;
    assert!((ring.r_in_km / r - 1.149).abs() < 0.002);
    assert!((ring.r_out_km / r - 2.407).abs() < 0.002);
    // 若改用赤道半径 60,268 km，则是 1.11~2.33 R——两条口径都对得上文献
    assert!((ring.r_in_km / 60_268.0 - 1.11).abs() < 0.01);
    assert!((ring.r_out_km / 60_268.0 - 2.33).abs() < 0.01);

    assert_eq!(ring.bands.len(), 8, "D/C/B/卡西尼缝/A 内/A 外/A 缘/F");
    // 环带依次向外、互不重叠
    for pair in ring.bands.windows(2) {
        assert!(
            pair[0].r1_km <= pair[1].r0_km + 1.0,
            "{:?} 与 {:?} 顺序或重叠不对",
            pair[0],
            pair[1]
        );
    }
    // B 环最厚、卡西尼缝最稀薄（两者差一个数量级以上）
    let b_op = ring.bands[2].opacity;
    let gap_op = ring.bands[3].opacity;
    assert!((ring.bands[2].r0_km..=ring.bands[2].r1_km).contains(&108_000.0));
    assert!(b_op > 0.8, "B 环不透明度 {b_op}");
    assert!(gap_op < 0.06, "卡西尼缝不透明度 {gap_op}");
    let max_op = ring.bands.iter().fold(0.0f32, |m, b| m.max(b.opacity));
    assert_eq!(max_op, b_op, "最亮的应是 B 环");
    // 恩克缝：A 环被 [133589, 133914] 切开
    let encke = ring.bands[4].r1_km;
    assert!((encke - 133_589.0).abs() < 1.0);

    // 环面法线 = 土星北极（IAU 极轴 RA 40.589°, Dec 83.537°）。
    // 黄道系下它离北黄极 28.05°：自转轴相对轨道面倾斜 26.73°，而土星轨道本身斜 2.49°。
    let tilt = ring.normal().dot(Vec3::Z).abs().acos().to_degrees();
    assert!((tilt - 28.05).abs() < 0.6, "环面倾角 {tilt}°");

    // 天王星：6 条窄环，且环面几乎躺在黄道面里（自转轴倾角 97.77°）
    let u = w.body("uranus").ring.expect("天王星应有环");
    assert_eq!(u.bands.len(), 6);
    assert!((u.r_in_km - 41_837.0).abs() < 1.0);
    assert!((u.r_out_km - 51_149.0).abs() < 1.0);
    for b in u.bands {
        assert!(b.r1_km - b.r0_km < 80.0, "天王星环都是窄环");
    }
    let u_tilt = u.normal().dot(Vec3::Z).abs().acos().to_degrees();
    assert!((u_tilt - 82.2).abs() < 3.0, "天王星环面倾角 {u_tilt}°");

    // 只有这两颗带环，别的一律 None（岩质行星与矮行星没有）
    for b in &w.bodies {
        let has = matches!(b.id, "saturn" | "uranus");
        assert_eq!(b.ring.is_some(), has, "{} 的环状态不对", b.name);
    }
}

/// 环的顶点数要跟环带数、段数对得上，且半径真的落在真实公里数上（不是 2.25R 的假环）。
#[test]
fn ring_geometry_matches_band_radii() {
    let w = World::new();
    let saturn = w.body("saturn");
    let ring = saturn.ring.expect("土星应有环");
    let cam = Camera::from_pose(saturn.pos(), 0.0, 20.0_f64.to_radians(), 0.02);
    let scene = Scene::default();
    let sd = draw::build_scene(&cam, &scene, &w, rect(), 1.0);
    assert!(!sd.rings.is_empty(), "近看土星应有环带顶点");

    // 顶点到土星中心的距离（AU）→ 公里，应落在真实环带的并集里
    let km = crate::world::AU_KM;
    // 环顶点是**相机相对**坐标，先减掉土星中心在相机系里的位置
    let c = saturn.pos() - cam.eye();
    let center = c.to_f32();
    // 这个视角下天王星的环也在画面里（离土星十来 AU），只看离土星 0.01 AU 内的顶点
    let near: Vec<&render3d::RingVertex> = sd
        .rings
        .iter()
        .filter(|v| {
            Vec3::new(
                f64::from(v.pos[0] - center[0]),
                f64::from(v.pos[1] - center[1]),
                f64::from(v.pos[2] - center[2]),
            )
            .length()
                < 0.01
        })
        .collect();
    let mut hit = 0usize;
    for v in near {
        let d = Vec3::new(
            f64::from(v.pos[0] - center[0]),
            f64::from(v.pos[1] - center[1]),
            f64::from(v.pos[2] - center[2]),
        )
        .length()
            * km;
        let inside = ring
            .bands
            .iter()
            .any(|b| (b.r0_km - 1.0..=b.r1_km + 1.0).contains(&d));
        assert!(inside, "顶点日心距 {d} km 不在任何环带里");
        hit += 1;
    }
    eprintln!("土星环顶点 {} 个，全部落在真实环带内", hit);
    // 8 条环带 × 段数（外缘 40 px 走 64 段档）× 6 顶点
    assert!(
        hit == 8 * 64 * 6 || hit == 8 * 128 * 6,
        "顶点数应为 8 条环带 × 64/128 段 × 6：{hit}"
    );

    // 远看（外缘不到 2 px）整圈丢掉，别在远景里糊一团
    let far = Camera::from_pose(saturn.pos(), 0.0, 20.0_f64.to_radians(), 3.0);
    let sd_far = draw::build_scene(&far, &scene, &w, rect(), 1.0);
    assert!(sd_far.rings.is_empty(), "远景不该还画环带顶点");
}

/* ============================ 小行星带 ============================ */

/// 4 万粒的分布：日距在 2.06~3.28 AU、峰值 2.75、柯克伍德空隙真的稀、
/// 偏心率与倾角量级对得上观测（e 中位 0.14、i 中位 9.5°）。
#[test]
fn asteroid_belt_matches_observed_distribution() {
    let w = World::new();
    let p = crate::world::belt_params();
    assert_eq!(p.count, 40_000);
    assert_eq!(w.belt.len(), 40_000);

    assert!((p.a_min_au - 2.06).abs() < 1e-9);
    assert!((p.a_max_au - 3.28).abs() < 1e-9);
    assert_eq!(p.kirkwood.len(), 5, "主带五条主要共振缝");

    // 每粒都在合理空间里：r ≤ a_max(1+e_max)，|z|/r ≤ sin(i_max)
    let r_max = p.a_max_au * (1.0 + p.e_max);
    let z_max = p.i_max_deg.to_radians().sin();
    for b in &w.belt {
        let r = b.pos.length();
        assert!(r > 1.0 && r < r_max + 0.01, "日心距 {r} 越界");
        assert!((b.pos.z / r).abs() <= z_max + 1e-3, "倾角越界");
        assert!((0.4..=1.0).contains(&b.brightness));
        assert!(b.a_au >= p.a_min_au as f32 - 1e-4 && b.a_au <= p.a_max_au as f32 + 1e-4);
    }

    // 半长轴直方图：峰值在 2.75 附近，两条空隙（2.50、2.96）明显稀疏
    let bin = |lo: f64, hi: f64| {
        w.belt
            .iter()
            .filter(|b| (lo..hi).contains(&f64::from(b.a_au)))
            .count()
    };
    let peak = bin(2.65, 2.85);
    let inner = bin(2.30, 2.45);
    let gap_25 = bin(2.485, 2.520);
    let gap_30 = bin(2.94, 2.98);
    let shoulder = bin(2.55, 2.60);
    eprintln!(
        "半长轴分布：峰区 {peak}，2.55~2.60 {shoulder}，2.30~2.45 {inner}，2.50 缝 {gap_25}，2.96 缝 {gap_30}"
    );
    assert!(peak > shoulder, "峰应在 2.75：{peak} vs {shoulder}");
    assert!(
        gap_25 * 4 < shoulder,
        "2.50 AU 的 3:1 共振缝应至少稀四倍：{gap_25} vs {shoulder}"
    );
    assert!(
        gap_30 * 4 < shoulder,
        "2.96 AU 的 5:2 共振缝应至少稀四倍：{gap_30} vs {shoulder}"
    );
    assert!(inner < peak, "内缘应比峰区稀：{inner} vs {peak}");

    // 三条具名小行星在册，且走的是「小行星」分类
    for (id, name) in [
        ("vesta", "灶神星"),
        ("pallas", "智神星"),
        ("hygiea", "健神星"),
    ] {
        let b = w.body(id);
        assert_eq!(b.name, name);
        assert_eq!(b.cat, crate::world::Cat::Asteroid);
        assert!(b.ring.is_none());
    }
    // 谷神星仍是矮行星（不是小行星分类）
    assert_eq!(w.body("ceres").cat, crate::world::Cat::Dwarf);
}

/// 小行星带在屏幕上是个环带而不是白斑：只在主带角径够大时才下发点，
/// 且点全部落在真实日距范围内。
#[test]
fn asteroid_belt_draws_as_points_at_mid_zoom() {
    let w = World::new();
    let scene = Scene::default();
    // 从黄道上方 4 AU 处看太阳系：主带 2.6 AU 在屏幕上约 100 px
    let cam = Camera::from_pose(Vec3::ZERO, 0.0, 50.0_f64.to_radians(), 4.0);
    let sd = draw::build_scene(&cam, &scene, &w, rect(), 1.0);
    assert!(!sd.belt.is_empty(), "中景应有小行星带点");
    eprintln!("小行星带下发 {} 粒", sd.belt.len());
    assert!(sd.belt.len() >= 30_000, "这个视角不该抽稀");

    // 全部点都在带子里（相机相对坐标加回相机位置后 1.3~4.5 AU）
    for v in &sd.belt {
        let r = Vec3::new(
            f64::from(v.pos_bright[0]),
            f64::from(v.pos_bright[1]),
            f64::from(v.pos_bright[2]),
        ) + cam.eye();
        let r = r.length();
        assert!((1.3..4.5).contains(&r), "点越界：{r} AU");
    }

    // 远看整个太阳系（400 AU 视场）：主带不到 6 px，点全部撤掉
    let far = Camera::from_pose(Vec3::ZERO, 0.0, 50.0_f64.to_radians(), 400.0);
    let sd_far = draw::build_scene(&far, &scene, &w, rect(), 1.0);
    assert!(sd_far.belt.is_empty(), "远景不该画 4 万个点");

    // 近看（1 AU 视场）：仍然有点（带子铺满画面）
    let near = Camera::from_pose(Vec3::ZERO, 0.0, 50.0_f64.to_radians(), 1.0);
    let sd_near = draw::build_scene(&near, &scene, &w, rect(), 1.0);
    assert!(!sd_near.belt.is_empty());
}

/// 真编译 + 真渲染环带着色器：正对环面看，B 环最亮、卡西尼缝几乎透明、
/// 环外是干净背景——三条一起才能排掉「画了个实心圆盘」的错法。
#[test]
fn gpu_saturn_ring_renders_band_structure() {
    let Some((device, queue)) = headless_device() else {
        eprintln!("无可用 GPU 适配器，跳过环带着色器测试");
        return;
    };
    let w = World::new();
    let saturn = w.body("saturn");
    let ring = saturn.ring.expect("土星应有环");
    let km = crate::world::AU_KM;

    // 相机放在环面法线方向上：看到的是一个正圆环，径向剖面才好读
    let n = ring.normal();
    let cam = Camera::from_pose(saturn.pos(), n.y.atan2(n.x), n.z.asin(), 0.004);
    let side = 256.0f32;
    let r = Rect::from_min_size(Pos2::ZERO, Vec2::new(side, side));
    let scene = Scene {
        show_sky: false,
        show_orbits: false,
        show_moons: false,
        show_membrane: false,
        ..Default::default()
    };
    let sd = draw::build_scene(&cam, &scene, &w, r, 1.0);
    assert!(!sd.rings.is_empty(), "正对环面应下发了环带顶点");

    let mut gpu = render3d::GpuState::new(&device, egui_wgpu::wgpu::TextureFormat::Rgba8UnormSrgb);
    let px = gpu
        .render_readback(&device, &queue, &sd)
        .expect("离屏回读失败");
    let wpx = sd.width_px as usize;
    assert_eq!(px.len(), wpx * wpx * 4);
    let bg = lum(&px, 2, 2, wpx);

    // 半径(km) → 屏幕像素：投影环面上的一点，取整到像素
    let at = |r_km: f64| -> (usize, usize) {
        let p = saturn.pos() + ring.axis_a() * (r_km / km);
        let s = cam.project_raw(p, &r).expect("环上一点应在画面里");
        (
            s.x.round().clamp(0.0, side - 1.0) as usize,
            s.y.round().clamp(0.0, side - 1.0) as usize,
        )
    };
    let b_ring = lum(&px, at(104_000.0).0, at(104_000.0).1, wpx); // B 环中部
    let (gx, gy) = at(119_875.0); // 卡西尼缝正中
    let gap = lum(&px, gx, gy, wpx);
    let (ax, ay) = at(128_000.0); // A 环
    let a_ring = lum(&px, ax, ay, wpx);
    let (ox, oy) = at(150_000.0); // 环外（F 环之外）
    let outside = lum(&px, ox, oy, wpx);
    eprintln!("B={b_ring:.3} 卡西尼缝={gap:.3} A={a_ring:.3} 环外={outside:.3} bg={bg:.3}");

    // 这个几何下阳光几乎擦着环面（cos_i ≈ 0.1），整圈都偏暗，所以看**相对**反差：
    assert!(
        b_ring > gap * 1.10,
        "B 环应明显亮过卡西尼缝：{b_ring} vs {gap}"
    );
    assert!(
        a_ring > gap * 1.05,
        "A 环也应亮过卡西尼缝：{a_ring} vs {gap}"
    );
    // C 环（不透明度 0.10）比 B 环暗
    let (cx0, cy0) = at(80_000.0);
    let c_ring = lum(&px, cx0, cy0, wpx);
    assert!(c_ring < b_ring, "C 环应比 B 环暗：{c_ring} vs {b_ring}");
    assert!(
        (outside - bg).abs() < 0.02,
        "环外应是干净背景：{outside} vs {bg}"
    );

    // 环带在屏幕上确实是个圆：沿四个方向同半径取点，亮度应接近（±0.06）
    let (cx, cy) = at(104_000.0);
    let (ccx, ccy) = {
        let s = cam.project_raw(saturn.pos(), &r).expect("土星应在画面里");
        (s.x, s.y)
    };
    let rad = ((cx as f32 - ccx).hypot(cy as f32 - ccy)).max(1.0);
    for k in 0..8 {
        let ang = k as f32 * std::f32::consts::TAU / 8.0;
        let (x, y) = (
            (ccx + rad * ang.cos()).round() as usize,
            (ccy + rad * ang.sin()).round() as usize,
        );
        let v = lum(&px, x, y, wpx);
        assert!(
            (v - b_ring).abs() < 0.10,
            "{k} 方向 {v} 与 B 环 {b_ring} 差太多——环不是圆的？"
        );
    }

    // 目视检查用的预览图：视线与环面成 27°（土星环的经典视角）
    let view_dir =
        (n * 63f64.to_radians().cos() + ring.axis_a() * 63f64.to_radians().sin()).normalized();
    let side = 512.0f32;
    let r2 = Rect::from_min_size(Pos2::ZERO, Vec2::new(side, side));
    let look = Camera::from_pose(
        saturn.pos(),
        view_dir.y.atan2(view_dir.x),
        view_dir.z.asin(),
        0.006,
    );
    let sd2 = draw::build_scene(&look, &scene, &w, r2, 1.0);
    let sheet = gpu
        .render_readback(&device, &queue, &sd2)
        .expect("离屏回读失败");
    let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("target")
        .join("saturn_ring_preview.png");
    write_png(&path, 512, 512, &sheet).expect("写预览图");
    eprintln!("土星环预览图：{}", path.display());
}

/// 真编译 + 真渲染小行星带点管线：点画出来了、不是糊满整屏，相机背后的点不炸。
#[test]
fn gpu_asteroid_belt_renders_points() {
    let Some((device, queue)) = headless_device() else {
        eprintln!("无可用 GPU 适配器，跳过小行星带着色器测试");
        return;
    };
    let w = World::new();
    let scene = Scene {
        show_sky: false,
        show_orbits: false,
        show_moons: false,
        show_membrane: false,
        ..Default::default()
    };
    // 从黄道面内 3.5 AU 处看主带：带子在屏幕上是条斜著的弧
    let cam = Camera::from_pose(Vec3::ZERO, 0.0, 12.0_f64.to_radians(), 3.5);
    let side = 256.0f32;
    let r = Rect::from_min_size(Pos2::ZERO, Vec2::new(side, side));
    let sd = draw::build_scene(&cam, &scene, &w, r, 1.0);
    assert!(!sd.belt.is_empty(), "应有小行星带点");
    let mut gpu = render3d::GpuState::new(&device, egui_wgpu::wgpu::TextureFormat::Rgba8UnormSrgb);
    let px = gpu
        .render_readback(&device, &queue, &sd)
        .expect("离屏回读失败");
    let wpx = sd.width_px as usize;
    let bg = lum(&px, 2, 2, wpx);
    let mut lit = 0usize;
    for y in 0..wpx {
        for x in 0..wpx {
            if lum(&px, x, y, wpx) > bg + 0.01 {
                lit += 1;
            }
        }
    }
    let frac = lit as f64 / (wpx * wpx) as f64;
    eprintln!("小行星带点亮像素 {lit}（{:.1}%）", frac * 100.0);
    assert!(lit > 200, "应该真的画出点来：{lit}");
    assert!(frac < 0.75, "不该糊满整屏：{:.1}%", frac * 100.0);

    // 相机背后的点：不炸、不画
    let behind = Camera::from_pose(Vec3::new(200.0, 0.0, 0.0), 0.0, 0.0, 2.0);
    let sd_b = draw::build_scene(&behind, &scene, &w, r, 1.0);
    let _ = gpu.render_readback(&device, &queue, &sd_b);

    // 目视检查用的预览图：小行星带预设的取景（视野半径 3.6 AU，俯视 25°）
    let side = 512.0f32;
    let r2 = Rect::from_min_size(Pos2::ZERO, Vec2::new(side, side));
    let look = Camera::from_pose(
        Vec3::ZERO,
        0.0,
        25.0_f64.to_radians(),
        Camera::dist_for_radius(3.6),
    );
    let sd2 = draw::build_scene(&look, &scene, &w, r2, 1.0);
    let sheet = gpu
        .render_readback(&device, &queue, &sd2)
        .expect("离屏回读失败");
    let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("target")
        .join("belt_preview.png");
    write_png(&path, 512, 512, &sheet).expect("写预览图");
    eprintln!("小行星带预览图：{}", path.display());
}

/* ==================== 画质档位（硬件探测 / 自适应 / 手动覆盖） ==================== */

fn hw(parallelism: usize, pixels: u64, software_gpu: bool, discrete_gpu: bool) -> Hardware {
    Hardware {
        parallelism,
        pixels,
        software_gpu,
        discrete_gpu,
    }
}

#[test]
fn quality_detect_tier_from_hardware() {
    assert_eq!(
        quality::detect_tier(&hw(8, 2_073_600, true, false)),
        Tier::Low,
        "软件渲染一律最低档"
    );
    assert_eq!(
        quality::detect_tier(&hw(4, 8_294_400, false, false)),
        Tier::Low,
        "4 核集显带 4K 应降到底"
    );
    assert_eq!(
        quality::detect_tier(&hw(4, 2_073_600, false, false)),
        Tier::Medium,
        "4 核集显 1080p 走均衡"
    );
    assert_eq!(
        quality::detect_tier(&hw(8, 2_073_600, false, true)),
        Tier::High,
        "8 核独显 1080p 走精细"
    );
    assert_eq!(
        quality::detect_tier(&hw(16, 3_686_400, false, true)),
        Tier::High
    );
    assert!(
        quality::detect_tier(&hw(2, 8_294_400, false, false))
            <= quality::detect_tier(&hw(16, 2_073_600, false, true)),
        "档位须随配置单调"
    );
}

#[test]
fn quality_params_degrade_monotonically() {
    for (low, high) in [(Tier::Low, Tier::Medium), (Tier::Medium, Tier::High)] {
        let a = quality::params(low);
        let b = quality::params(high);
        assert!(a.sky_stride >= b.sky_stride);
        assert!(a.belt_stride >= b.belt_stride);
        assert!(a.orbit_step_px >= b.orbit_step_px);
        assert!(a.orbit_max_segs <= b.orbit_max_segs);
        assert!(a.render_scale <= b.render_scale);
    }
    assert_eq!(quality::params(Tier::Low), quality::LOW);
    assert_eq!(quality::params(Tier::Medium), quality::MEDIUM);
    assert_eq!(quality::params(Tier::High), quality::HIGH);
    // 精细档必须等于改动前的全量行为，否则无头回归测试的基线就变了
    assert_eq!(quality::HIGH.sky_stride, 1);
    assert_eq!(quality::HIGH.belt_stride, 1);
    assert_eq!(quality::HIGH.orbit_step_px, 3.0);
    assert_eq!(quality::HIGH.orbit_max_segs, 360);
    assert_eq!(quality::HIGH.render_scale, 1.0);
    assert_eq!(quality::settings(), quality::HIGH, "无头默认走精细档");
}

#[test]
fn quality_governor_pixel_fix_and_manual_lock() {
    let mut g = Governor::new(hw(4, 0, false, false));
    assert_eq!(g.mode(), Mode::Auto);
    // 创建时还不知道窗口尺寸，首帧补上 4K 像素后重定档
    g.set_pixels(8_294_400);
    assert_eq!(g.base(), Tier::Low);
    assert_eq!(g.tier(), Tier::Low);
    assert_eq!(g.hardware().pixels, 8_294_400);

    g.set_mode(Mode::High);
    assert_eq!(g.tier(), Tier::High);
    for _ in 0..80 {
        assert!(g.observe(0.05).is_none(), "手动档不该被自适应改动");
    }
    assert_eq!(g.tier(), Tier::High, "手动锁档要稳");

    g.set_mode(Mode::Auto);
    assert_eq!(g.tier(), g.base(), "切回自动要回到硬件基准");
}

#[test]
fn quality_governor_adapts_to_frame_time() {
    let mut g = Governor::new(hw(16, 2_073_600, false, true));
    assert_eq!(g.base(), Tier::High);

    // 连续 45ms 慢帧：满一个 30 帧窗口后再累积 8 帧才降，避免单帧抖动
    let down = (0..60).find_map(|_| g.observe(0.045));
    assert_eq!(down, Some(Tier::Medium), "持续慢帧应自动降档");

    // 空闲间隔（egui 不重绘时的长 dt）不算慢帧
    assert!(g.observe(0.5).is_none());
    assert!(g.observe(0.0).is_none());
    assert_eq!(g.tier(), Tier::Medium);

    // 回升比降档慢得多，且不超过硬件基准
    let up = (0..400).find_map(|_| g.observe(0.010));
    assert_eq!(up, Some(Tier::High));
    for _ in 0..200 {
        assert!(g.observe(0.010).is_none(), "到基准后不再试探更高档");
    }
    assert_eq!(g.tier(), Tier::High);
}

/// 30 Hz 上限设备稳定跑 33.3 ms 是 vsync 而不是卡顿，不该被一路降到流畅。
#[test]
fn quality_governor_ignores_30hz_vsync() {
    let mut g = Governor::new(hw(16, 2_073_600, false, true));
    assert_eq!(g.base(), Tier::High);
    for _ in 0..400 {
        assert!(g.observe(1.0 / 30.0).is_none(), "30 Hz 稳定帧不是慢帧");
    }
    assert_eq!(g.tier(), Tier::High, "锁 30 fps 不该触发降档");

    // 但真的慢到 25 fps 以下仍要降档，阈值不能放宽成「什么都不做」
    let down = (0..60).find_map(|_| g.observe(0.050));
    assert_eq!(down, Some(Tier::Medium), "50 ms 仍应降档");
}

/* ---- 画质档：渲染层抽稀的行为回归（不碰全局 TIER，可并行） ---- */

/// 装饰星、belt、轨道折线按档位步长抽稀，但目录 / 搜索 / 计数每档完全一致。
#[test]
fn quality_build_scene_thins_only_draw_data() {
    use crate::typeahead::Catalog;

    let world = World::new();
    let r = rect();
    let cam = Camera::from_pose(Vec3::ZERO, 2.30, 45.0_f64.to_radians(), 52.0);
    let scene = Scene::default();
    let low = draw::build_scene_with(quality::LOW, &cam, &scene, &world, r, 1.0);
    let high = draw::build_scene_with(quality::HIGH, &cam, &scene, &world, r, 1.0);

    // 天体球两档相同，spheres 的差值就是被抽掉的天球装饰星（step_by(sky_stride)）
    let sky = crate::sky::SKY.stars.len();
    let stepped = |s: usize| sky.div_ceil(s);
    assert_eq!(
        high.spheres.len() - low.spheres.len(),
        stepped(quality::HIGH.sky_stride) - stepped(quality::LOW.sky_stride),
        "装饰星要按 sky_stride 抽稀"
    );

    // belt 档位步长乘在「按视尺度算出的 step」上
    assert!(high.belt.len() > low.belt.len(), "该视角小行星带应可见");
    let ratio = high.belt.len() as f64 / low.belt.len() as f64;
    let want = quality::LOW.belt_stride as f64 / quality::HIGH.belt_stride as f64;
    assert!(
        (ratio - want).abs() < 0.1,
        "belt 抽稀比例 {ratio} 应≈{want}"
    );

    // 轨道折线：行星 / 探测器 / 卫星 / 系外行星四路都吃档位参数
    assert!(high.lines.len() > low.lines.len(), "轨道段数应随档位下降");

    // 离屏 target：A1.2 地板钳制后 @1x 三档 render_scale_eff 都是 1.0
    // （第 8 节口径：钳制不是禁令，@1x 失去降分辨率收益、stride/段数抽稀仍生效），
    // 屏幕上的小行星点径因此三档一致 = BELT_POINT_PX。
    assert_eq!(
        quality::render_scale_eff(quality::LOW.render_scale, 1.0),
        1.0
    );
    assert_eq!(low.px_scale, 1.0);
    assert_eq!(high.px_scale, 1.0);
    let screen_point_px = |sd: &render3d::SceneData, ppp: f32| {
        // 屏幕物理像素 = 逻辑 × ppp；blit 把离屏放大 (ppp·r.width()/width_px) 倍
        render3d::BELT_POINT_PX * sd.px_scale * (ppp * r.width() / sd.width_px as f32)
    };
    assert!((screen_point_px(&low, 1.0) - screen_point_px(&high, 1.0)).abs() < 0.01);
    assert!((screen_point_px(&high, 1.0) - render3d::BELT_POINT_PX).abs() < 0.01);

    // 高 DPI（ppp=2）：地板 1/dpr_eff 变小、倍率照常生效——
    // Low 得 0.65（总倍率 2×0.65=1.3，即第 8 节的 4K@2x 示例），High 得 1.0。
    let low2 = draw::build_scene_with(quality::LOW, &cam, &scene, &world, r, 2.0);
    let high2 = draw::build_scene_with(quality::HIGH, &cam, &scene, &world, r, 2.0);
    assert_eq!(low2.px_scale, quality::LOW.render_scale);
    assert_eq!(high2.px_scale, quality::HIGH.render_scale);
    assert!(
        (f64::from(low2.width_px)
            - f64::from(r.width()) * 2.0 * f64::from(quality::LOW.render_scale))
        .abs()
            < 2.0,
        "目标像素 = 逻辑 × dpr_eff × render_scale_eff"
    );
    assert!((screen_point_px(&low2, 2.0) - screen_point_px(&high2, 2.0)).abs() < 0.01);
    assert!(
        (screen_point_px(&high2, 2.0) - render3d::BELT_POINT_PX).abs() < 0.01,
        "高 DPI 下三档屏幕点径仍一致 = BELT_POINT_PX"
    );

    // README 的核心承诺：搜索 / 列表 / 计数与档位无关
    let snapshot = |p: quality::Params| {
        let _ = draw::build_scene_with(p, &cam, &scene, &world, r, 1.0);
        let w = World::new();
        let cat = Catalog::build(&w);
        let hits = ["tai", "yinhe", "m", "q"].map(|q| {
            cat.search(q)
                .iter()
                .map(|h| (h.idx, h.field, h.display.clone(), h.spans.clone()))
                .collect::<Vec<_>>()
        });
        (
            w.bodies.len(),
            w.moons.len(),
            w.exoplanets.len(),
            w.stars.len(),
            hits,
        )
    };
    assert_eq!(snapshot(quality::LOW), snapshot(quality::HIGH));
    assert_eq!(snapshot(quality::LOW), snapshot(quality::MEDIUM));
    assert_eq!(quality::settings(), quality::HIGH, "测试不该改全局档位");
}

/// 木星近景的折线大头是卫星轨道，档位在这里必须真的起作用。
#[test]
fn quality_moon_orbits_respect_tier() {
    let world = World::new();
    let r = rect();
    let jupiter = world.body("jupiter");
    let cam = Camera::from_pose(jupiter.pos(), 2.30, 45.0_f64.to_radians(), 0.01);
    let scene = Scene {
        show_sky: false,
        show_membrane: false,
        show_moons: true,
        show_orbits: true,
        ..Scene::default()
    };
    let low = draw::build_scene_with(quality::LOW, &cam, &scene, &world, r, 1.0);
    let high = draw::build_scene_with(quality::HIGH, &cam, &scene, &world, r, 1.0);
    assert!(
        high.lines.len() > low.lines.len(),
        "卫星轨道段数应随档位下降"
    );
    assert!(
        high.lines.len() >= low.lines.len() * 2,
        "卫星轨道是近景折线大头，应有明显抽稀：High {} / Low {}",
        high.lines.len(),
        low.lines.len()
    );
}

/* ---- A1.2 纹理上限自适应：dpr_cap 与 render_scale_eff ---- */

/// 验收①：未撞纹理上限的手机 1080p@3x 仍取 `min(3, dpr_cap) = 3`，
/// 不被 cap 序列误钳到 2。
#[test]
fn dpr_cap_leaves_high_dpr_alone_when_it_fits() {
    // 手机 1080p@3x：逻辑 360×800（CSS dp），dpr=3
    let cap = quality::dpr_cap(360.0, 800.0, 3.0, 1.0, 8192);
    assert_eq!(cap, f32::INFINITY, "撑得住就不设上限");
    let dpr_eff = 3.0_f32.min(cap);
    assert_eq!(dpr_eff, 3.0, "min(3, dpr_cap) 必须仍是 3");

    // Low 档倍率照常生效：render_scale_eff=0.65，总倍率 3×0.65=1.95（第 8 节示例）
    let rs_eff = quality::render_scale_eff(quality::LOW.render_scale, dpr_eff);
    assert!((rs_eff - 0.65).abs() < 1e-6);
    assert!((f64::from(dpr_eff) * f64::from(rs_eff) - 1.95).abs() < 1e-6);
}

/// 验收②：3840×2160@2x 打开不报错、画面完整。
/// 4K@2x 目标像素恰为 3840×2160，常见上限 8192 / 4096 都撑得住 → 全分辨率；
/// 5K@2x（逻辑 2560×1440 → 5120×2880）撞 4096 时收紧到 1.5，仍完整渲染。
#[test]
fn dpr_cap_4k_at_2x_renders_complete() {
    let world = World::new();
    let cam = Camera::from_pose(Vec3::ZERO, 2.30, 45.0_f64.to_radians(), 52.0);
    let scene = Scene::default();
    // 4K@2x：逻辑 1920×1080
    let r = Rect::from_min_size(Pos2::ZERO, Vec2::new(1920.0, 1080.0));

    // 8192 与 4096 上限都不撞（3840 ≤ 4096）→ 不设上限，全分辨率画面完整
    for max_tex in [8192, 4096] {
        let cap = quality::dpr_cap(1920.0, 1080.0, 2.0, 1.0, max_tex);
        assert_eq!(cap, f32::INFINITY, "4K@2x 在 {max_tex} 上限下不应收紧");
        let sd = draw::build_scene_with(quality::HIGH, &cam, &scene, &world, r, 2.0);
        assert_eq!(sd.width_px, 3840);
        assert_eq!(sd.height_px, 2160, "画面完整：全分辨率渲染");
    }

    // 5K@2x（iMac：逻辑 2560×1440 → 5120×2880）撞 4096 → 收紧到 1.5（3840×2160）
    let cap = quality::dpr_cap(2560.0, 1440.0, 2.0, 1.0, 4096);
    assert_eq!(cap, 1.5);
    let r5k = Rect::from_min_size(Pos2::ZERO, Vec2::new(2560.0, 1440.0));
    quality::set_max_texture_dim(4096);
    let sd = draw::build_scene_with(quality::HIGH, &cam, &scene, &world, r5k, 2.0);
    quality::set_max_texture_dim(8192);
    assert!(
        sd.width_px <= 4096 && sd.height_px <= 4096,
        "收紧后必须不超纹理上限：{}×{}",
        sd.width_px,
        sd.height_px
    );
    assert!(
        sd.width_px > 0 && sd.height_px > 0,
        "画面完整，不许退化成空目标"
    );
}

/// 收紧序列 2 → 1.5 → 1 的每一档都被验证；都撑不住时兜底 1.0。
#[test]
fn dpr_cap_tightens_in_2_1_5_1_order() {
    // 逻辑 3000×2000（超大窗口）× dpr=3 × rs=1.0
    // max=6200：2 档（6000×4000）撑得住 → 取 2
    let cap = quality::dpr_cap(3000.0, 2000.0, 3.0, 1.0, 6200);
    assert_eq!(cap, 2.0, "3000×2000×2=6000×4000 ≤ 6200");

    // max=5000：2 撞（6000>5000）、1.5（4500×3000）撑住 → 1.5
    let cap = quality::dpr_cap(3000.0, 2000.0, 3.0, 1.0, 5000);
    assert_eq!(cap, 1.5, "3000×2000×1.5=4500×3000 ≤ 5000");

    // max=4000：1.5 也撞（4500>4000）→ 兜底 1.0
    let cap = quality::dpr_cap(3000.0, 2000.0, 3.0, 1.0, 4000);
    assert_eq!(cap, 1.0);
}

/// 地板约束是钳制不是禁令：@1x 钳到 1.0；高 DPI 时 `1/dpr_eff` 地板变小、倍率生效。
#[test]
fn render_scale_eff_floor_is_clamp_not_ban() {
    // @1x：地板=1.0，Low/Medium 全钳到 1.0
    assert_eq!(quality::render_scale_eff(0.65, 1.0), 1.0);
    assert_eq!(quality::render_scale_eff(0.85, 1.0), 1.0);
    assert_eq!(quality::render_scale_eff(1.0, 1.0), 1.0);
    // 4K@2x Low：地板 0.5 < 0.65 → 倍率照常（总 2×0.65=1.3）
    assert_eq!(quality::render_scale_eff(0.65, 2.0), 0.65);
    // 1080p@3x Low：地板 1/3 < 0.65 → 0.65（总 3×0.65=1.95）
    assert_eq!(quality::render_scale_eff(0.65, 3.0), 0.65);
    // dpr 很高、render_scale 极小时钳到地板：目标像素恰为逻辑尺寸
    assert!((quality::render_scale_eff(0.1, 4.0) - 0.25).abs() < 1e-6);
    // 上界永远 1.0
    assert_eq!(quality::render_scale_eff(1.5, 1.0), 1.0);
}

/// A0.8 spike：`copy_texture_to_buffer` + `map_async` 异步回读跑通一次，
/// 且全程不阻塞——回调由非阻塞 `PollType::Poll` 轮询驱动（wasm 上由浏览器
/// 事件循环驱动，本测试证明「主线程不等待映射完成」的用法成立）。
#[test]
fn gpu_async_readback_nonblocking() {
    let Some((device, queue)) = headless_device() else {
        eprintln!("无可用 GPU 适配器，跳过异步回读测试");
        return;
    };
    let w = World::new();
    let scene = Scene::default();
    let cam = Camera::from_pose(Vec3::ZERO, 0.0, 0.0, Camera::dist_for_radius(3.6));
    let side = 128.0f32;
    let r = Rect::from_min_size(Pos2::ZERO, Vec2::new(side, side));
    let sd = draw::build_scene(&cam, &scene, &w, r, 1.0);
    let mut gpu = render3d::GpuState::new(&device, egui_wgpu::wgpu::TextureFormat::Rgba8UnormSrgb);

    let (tx, rx) = std::sync::mpsc::channel();
    gpu.render_readback_async(&device, &queue, &sd, move |px| {
        let _ = tx.send(px);
    });

    // 非阻塞轮询：每轮 poll 只是「问一下 GPU 好了没」，绝不 wait——
    // 这正是 wasm 主线程上浏览器事件循环替我们做的事。
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(30);
    let px = loop {
        device.poll(egui_wgpu::wgpu::PollType::Poll).ok();
        match rx.try_recv() {
            Ok(px) => break px,
            Err(std::sync::mpsc::TryRecvError::Empty) => {
                assert!(
                    std::time::Instant::now() < deadline,
                    "异步回读 30s 未回调（map_async 挂了）"
                );
                std::thread::sleep(std::time::Duration::from_millis(2));
            }
            Err(std::sync::mpsc::TryRecvError::Disconnected) => panic!("回调丢失"),
        }
    }
    .expect("异步回读应回传像素");

    let wpx = sd.width_px as usize;
    assert_eq!(px.len(), wpx * wpx * 4, "回传尺寸应为紧密 RGBA8");
    // 与同步版对拍：同一场景两次读取应逐像素一致
    let sync_px = gpu
        .render_readback(&device, &queue, &sd)
        .expect("同步回读失败");
    assert_eq!(px, sync_px, "异步回读与同步回读应逐像素一致");
}

/* ============================ 悬停卡片 ============================ */

/// 人工卡片的名字必须真的在世界表里：错一个字就会静默变成「查不到」。
#[test]
fn curated_cards_reference_real_objects() {
    let world = World::new();
    let known: Vec<&str> = world
        .bodies
        .iter()
        .map(|b| b.name)
        .chain(world.moons.iter().map(|m| m.name))
        .chain(world.probes.iter().map(|p| p.name))
        .chain(world.stars.iter().map(|s| s.name))
        .chain(world.exoplanets.iter().map(|p| p.name))
        .chain(world.galaxies.iter().map(|g| g.name))
        .chain(std::iter::once(world.milky_way.name))
        .collect();
    let mut bad = Vec::new();
    for (name, card) in crate::world::curated_cards() {
        if !known.contains(&name) {
            bad.push(name);
        }
        assert!(!card.kind.is_empty(), "{name}: 卡片缺类型");
        assert!(!card.facts.is_empty(), "{name}: 卡片缺参数");
        assert!(!card.summary.is_empty(), "{name}: 卡片缺一句话说明");
    }
    assert!(bad.is_empty(), "卡片名在世界表里找不到: {bad:?}");
}

/// 太阳/行星/矮行星/卫星/探测器必须都能点开卡片。
#[test]
fn every_solar_system_member_has_a_card() {
    let world = World::new();
    let mut missing = Vec::new();
    for name in world
        .bodies
        .iter()
        .map(|b| b.name)
        .chain(world.moons.iter().map(|m| m.name))
        .chain(world.probes.iter().map(|p| p.name))
    {
        if world.card(name).is_none() {
            missing.push(name);
        }
    }
    assert!(missing.is_empty(), "这些天体没有卡片: {missing:?}");
}

/// 太阳卡片要回答用户的问题：大小、结构、内外温度、1 AU 是几倍直径。
#[test]
fn sun_card_reports_size_structure_and_temperature() {
    let world = World::new();
    let card = world.card("太阳").expect("太阳必须有卡片");
    let text = card
        .facts
        .iter()
        .map(|(k, v)| format!("{k} {v}"))
        .collect::<Vec<_>>()
        .join(" ");
    for want in ["半径", "质量", "结构", "核心", "光球", "日冕"] {
        assert!(text.contains(want), "太阳卡片缺「{want}」: {text}");
    }
    // 1 AU ÷ 太阳直径 = 149,597,870.7 / 1,391,400 ≈ 107.5
    let (_, au) = card
        .facts
        .iter()
        .find(|(k, _)| k == "1 AU")
        .expect("应有 1 AU 标尺");
    assert!(
        au.contains("107.5"),
        "1 AU 标尺应为 107.5 个太阳直径，实际 {au}"
    );
    assert!(
        card.summary.contains("聚变"),
        "说明应提到核聚变: {}",
        card.summary
    );
}

/// 没写人工描述的目录天体（红矮星、系外行星）按真实数据自动出卡。
#[test]
fn auto_card_falls_back_to_real_data() {
    let world = World::new();
    let star = world
        .stars
        .iter()
        .find(|s| crate::world::curated_card(s.name).is_none())
        .expect("应有未撰写描述的恒星");
    let card = world.card(star.name).expect("未撰写的恒星也应自动出卡");
    assert!(
        card.facts.iter().any(|(k, _)| k == "距离"),
        "{:?}",
        card.facts
    );

    let exo = world
        .exoplanets
        .iter()
        .find(|x| crate::world::curated_card(x.name).is_none())
        .expect("应有未撰写描述的系外行星");
    let card = world.card(exo.name).expect("系外行星应自动出卡");
    for want in ["母星", "公转", "宜居带"] {
        assert!(
            card.facts.iter().any(|(k, _)| k == want),
            "{want} 缺失: {:?}",
            card.facts
        );
    }
}

/// 悬停太阳：卡片弹出、留在画布内、不压住光标；移开后收起。
#[test]
fn hovering_the_sun_opens_its_card() {
    let ctx = Context::default();
    let mut app = SolarApp::new_headless();
    // 第一帧先建立命中表（立即模式下悬停用的是当帧命中，但先跑一帧让面板布局稳定）
    frame_events(&ctx, &mut app, 0.0, Vec::new());
    let center = rect().center();
    frame_events(
        &ctx,
        &mut app,
        1.0 / 60.0,
        vec![egui::Event::PointerMoved(center)],
    );
    let r = app.card_rect().expect("悬停太阳应弹出卡片");
    assert!(rect().contains_rect(r), "卡片应留在画布内: {r:?}");
    assert!(
        !r.contains(center),
        "卡片不应压住光标（否则会自我闪断）: {r:?}"
    );

    // 移开 → 收起。挑一个既不在面板上、也没有任何命中框的空白点
    // （星空里到处是暗星的标签，随便指定坐标很容易正好悬停到另一颗星上）。
    let away = empty_canvas_point(&app).expect("应能找到一个空白点");
    frame_events(
        &ctx,
        &mut app,
        2.0 / 60.0,
        vec![egui::Event::PointerMoved(away)],
    );
    assert!(app.card_rect().is_none(), "移开后卡片应收起（{away:?}）");
}

/// 画布上既不被面板遮挡、也没落进任何命中框的点。
fn empty_canvas_point(app: &SolarApp) -> Option<Pos2> {
    let r = rect();
    for yi in 1..24 {
        for xi in 1..36 {
            let p = Pos2::new(
                r.min.x + r.width() * xi as f32 / 36.0,
                r.min.y + r.height() * yi as f32 / 24.0,
            );
            if app.panel_rects().iter().any(|pr| pr.contains(p)) {
                continue;
            }
            if app.hits().iter().any(|h| h.rect.contains(p)) {
                continue;
            }
            return Some(p);
        }
    }
    None
}

/// 纯净地图（Tab）里不弹卡片：那里只留干净的地图。
#[test]
fn clean_map_hides_hover_card() {
    let ctx = Context::default();
    let mut app = SolarApp::new_headless();
    frame_events(&ctx, &mut app, 0.0, Vec::new());
    frame_events(
        &ctx,
        &mut app,
        1.0 / 60.0,
        vec![egui::Event::Key {
            key: egui::Key::Tab,
            physical_key: None,
            pressed: true,
            repeat: false,
            modifiers: egui::Modifiers::NONE,
        }],
    );
    assert!(app.clean_map(), "Tab 应进入纯净地图");
    frame_events(
        &ctx,
        &mut app,
        2.0 / 60.0,
        vec![egui::Event::PointerMoved(rect().center())],
    );
    assert!(app.card_rect().is_none(), "纯净地图里不应弹卡片");
}

/// 每张卡片都要能在画布四个角落排得下：不越界、不产生非有限顶点。
#[test]
fn every_card_renders_inside_canvas() {
    let world = World::new();
    let mut names: Vec<String> = world
        .bodies
        .iter()
        .map(|b| b.name.to_string())
        .chain(world.moons.iter().map(|m| m.name.to_string()))
        .chain(world.probes.iter().map(|p| p.name.to_string()))
        .chain(crate::world::curated_cards().map(|(n, _)| n.to_string()))
        .collect();
    names.sort();
    names.dedup();

    let ctx = Context::default();
    let corners = [
        Pos2::new(16.0, 16.0),
        Pos2::new(W - 16.0, 16.0),
        Pos2::new(16.0, H - 16.0),
        Pos2::new(W - 16.0, H - 16.0),
    ];
    for name in names {
        let card = world.card(&name).unwrap_or_else(|| panic!("{name} 无卡片"));
        for marker in corners {
            let input = RawInput {
                screen_rect: Some(rect()),
                ..Default::default()
            };
            let mut out = ctx.run_ui(input, |ui| {
                let r = draw::hover_card(
                    ui.ctx(),
                    rect(),
                    marker,
                    Rect::from_center_size(marker, Vec2::splat(30.0)),
                    &[],
                    [255, 210, 122],
                    &card,
                );
                assert!(rect().contains_rect(r), "{name} 的卡片越界: {r:?}");
                assert!(r.height() < rect().height(), "{name} 的卡片高过画布: {r:?}");
            });
            let shapes = std::mem::take(&mut out.shapes);
            let prims = ctx.tessellate(shapes, out.pixels_per_point);
            out.textures_delta.clear();
            for p in &prims {
                if let egui::epaint::Primitive::Mesh(mesh) = &p.primitive {
                    for v in &mesh.vertices {
                        assert!(
                            v.pos.x.is_finite() && v.pos.y.is_finite(),
                            "{name}: 卡片顶点非有限"
                        );
                    }
                }
            }
        }
    }
}

/* ============================ 银河四季演示（黄道 × 银道） ============================ */

/// 把一帧的图元全部送进 tessellator，并断言没有非有限坐标。
fn assert_frame_finite(ctx: &Context, mut out: FullOutput, what: &str) {
    let shapes = core::mem::take(&mut out.shapes);
    let prims = ctx.tessellate(shapes, out.pixels_per_point);
    for (i, p) in prims.iter().enumerate() {
        assert!(p.clip_rect.is_finite(), "{what}: 第 {i} 个图元 clip 非有限");
        if let egui::epaint::Primitive::Mesh(mesh) = &p.primitive {
            for v in &mesh.vertices {
                assert!(
                    v.pos.x.is_finite() && v.pos.y.is_finite(),
                    "{what}: 第 {i} 个图元顶点非有限 {:?}",
                    v.pos
                );
            }
        }
    }
    out.textures_delta.clear();
}

/// F2 打开演示：整屏交给面板，连续跑帧不崩、图元全部有限。
#[test]
fn galaxy_demo_opens_with_f2_and_renders() {
    let ctx = Context::default();
    let mut app = SolarApp::new_headless();
    settle(&ctx, &mut app);
    frame_events(&ctx, &mut app, 3.0, vec![key_event(egui::Key::F2, false)]);
    assert!(app.galaxy_open(), "F2 应打开银河四季演示");

    for i in 0..12 {
        let out = frame_events(&ctx, &mut app, 3.1 + i as f64 / 60.0, Vec::new());
        assert_frame_finite(&ctx, out, "演示面板");
    }
}

/// 演示打开时打字不应开搜索（整屏被面板盖住，搜索 HUD 反而会露出半截）。
#[test]
fn galaxy_demo_blocks_type_search() {
    let ctx = Context::default();
    let mut app = SolarApp::new_headless();
    settle(&ctx, &mut app);
    app.toggle_galaxy();
    assert!(app.galaxy_open());
    type_char(&ctx, &mut app, 3.0, "m");
    assert!(!app.search_open(), "演示打开时不应进入打字搜索");
}

/// Esc 只关演示面板，不能顺手把 kiosk 程序退掉。
#[test]
fn galaxy_demo_esc_closes_panel_not_app() {
    let ctx = Context::default();
    let mut app = SolarApp::new_headless();
    settle(&ctx, &mut app);
    app.toggle_galaxy();
    frame_events(&ctx, &mut app, 3.0, Vec::new());

    let out = frame_events(
        &ctx,
        &mut app,
        3.1,
        vec![key_event(egui::Key::Escape, false)],
    );
    assert!(!app.galaxy_open(), "Esc 应关掉演示面板");
    let closing = out.viewport_output.values().any(|v| {
        v.commands
            .iter()
            .any(|c| matches!(c, egui::ViewportCommand::Close))
    });
    assert!(!closing, "Esc 在演示里只关面板，不应退出程序");
}

/// 一年两端与时刻两端：几何都成立（银道面与地平线正交处最容易出 NaN）。
#[test]
fn galaxy_demo_extreme_dates_and_hours_are_finite() {
    let ctx = Context::default();
    let mut app = SolarApp::new_headless();
    app.toggle_galaxy();
    for (day, hour) in [
        (1.0, 18.0),
        (79.0, 21.0),
        (172.0, 23.9),
        (266.0, 30.0),
        (355.0, 24.0),
        (365.0, 19.0),
    ] {
        app.galaxy_mut().set_day(day);
        app.galaxy_mut().set_hour(hour);
        let out = frame_events(&ctx, &mut app, day / 365.0 * 10.0, Vec::new());
        assert_frame_finite(&ctx, out, &format!("第 {day} 天 {hour} 点"));
    }
}

/// 窗口被压到很小：只画一句提示，不画挤成一团的图，也不能崩。
#[test]
fn galaxy_demo_small_window_is_safe() {
    let ctx = Context::default();
    let mut app = SolarApp::new_headless();
    app.toggle_galaxy();
    let input = RawInput {
        screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(560.0, 400.0))),
        time: Some(0.5),
        predicted_dt: 1.0 / 60.0,
        ..Default::default()
    };
    let out = ctx.run_ui(input, |ui| app.tick(ui));
    assert_frame_finite(&ctx, out, "小窗口");
}

/// 中等偏矮的浏览器窗口（高度低于桌面默认值）：面板能过尺寸 guard，但左图偏矮，
/// 北银极箭头的上下夹取界不能倒置（v1.0.0 wasm 实跑 panic: min > max, min=124, max=105）。
#[test]
fn galaxy_demo_short_browser_window_is_safe() {
    let ctx = Context::default();
    let mut app = SolarApp::new_headless();
    app.toggle_galaxy();
    for (w, h) in [(1280.0, 700.0), (1280.0, 680.0), (1024.0, 640.0)] {
        let input = RawInput {
            screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(w, h))),
            time: Some(0.5),
            predicted_dt: 1.0 / 60.0,
            ..Default::default()
        };
        let out = ctx.run_ui(input, |ui| app.tick(ui));
        assert_frame_finite(&ctx, out, &format!("{w}×{h}"));
    }
}
