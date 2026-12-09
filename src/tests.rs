//! 无头回归测试：把「点预设 → 相机飞行 → 3D 绘制」整条路径在无界面环境下跑一遍。
//!
//! 目的：复现点击「柯伊伯带」预设后的崩溃，并覆盖各尺度下的绘制边界情况。
//! 运行：`cargo test`

use eframe::egui::{self, Context, FullOutput, Pos2, RawInput, Rect, Vec2};

use crate::app::SolarApp;
use crate::camera::{self, Camera};
use crate::draw::{self, Scene};
use crate::linalg::Vec3;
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
        draw::draw_scene(ui.painter(), camera, scene, world, r);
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
                            let scene = Scene {
                                show_sky: sky,
                                show_orbits: orbits,
                                show_labels: labels,
                                show_moons: moons,
                                show_membrane: true,
                                true_size,
                                light_on: light,
                                light_t: if light { 5.0 } else { 0.0 },
                            };
                            for &d in &dists {
                                let cam =
                                    Camera::from_pose(Vec3::ZERO, 2.30, 45.0_f64.to_radians(), d);
                                draw_only(&cam, &scene, &world);
                            }
                        }
                    }
                }
            }
        }
    }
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
                draw::draw_scene(ui.painter(), &cam, &scene, &world, r);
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

/// 点列表里的天体：相机飞到合适位置。
#[test]
fn focus_body_frames_target_and_sun() {
    let mut app = SolarApp::new_headless();
    let r = rect();
    app.focus_body(Vec3::new(5.203, 0.0, 0.0), r, 264.0); // 木星
    let c = app.camera_state();
    assert!(
        c.fly_target.x > 0.0 && c.fly_target.x < 5.203,
        "fly_target.x = {}",
        c.fly_target.x
    );
    assert!(c.fly_dist.is_finite() && c.fly_dist > 0.0);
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
    assert_eq!(w.bodies.len(), 12, "天体数量");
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
    assert!(earth.x.abs() > 0.1, "地球 x 不应为零");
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
        sun_m <= 2.4 && ceres_m >= 0.4,
        "标记范围应落在 0.4~2.4px: {sun_m}, {ceres_m}"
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
