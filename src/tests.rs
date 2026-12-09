//! 无头回归测试：把「点预设 → 视图动画 → 绘制」整条路径在无界面环境下跑一遍。
//!
//! 目的：复现点击「柯伊伯带」预设后的崩溃，并覆盖各尺度下的绘制边界情况。
//! 运行：`cargo test`

use eframe::egui::{self, Context, FullOutput, Pos2, RawInput, Rect, Vec2};

use crate::app::SolarApp;
use crate::draw::{self, Scene, View};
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
/// 同时检查生成的顶点坐标全部有限（NaN / 会让 wgpu 崩溃）。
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
fn draw_only(view: &View, scene: &Scene, world: &World) {
    let ctx = Context::default();
    let r = rect();
    let input = RawInput {
        screen_rect: Some(r),
        ..Default::default()
    };
    let mut out = ctx.run_ui(input, |ui| {
        draw::draw_scene(ui.painter(), view, scene, world, r);
        // 比例尺已经挪到 `tick` 里画（要按面板位置定位），这里补一次，
        // 否则下面这些全尺度扫描就不再覆盖它了。
        draw::draw_scale_bar(ui.painter(), view, r, r.max.y - 96.0);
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

/* ============================ 崩溃复现：柯伊伯带 ============================ */

/// 用户报告：点击「柯伊伯带」预设后程序崩溃。
/// 这里把该预设的完整路径（fly_to → 逐帧 smooth → 绘制 → tessellate）跑一遍。
#[test]
fn kuiper_preset_click_does_not_crash() {
    let ctx = Context::default();
    let mut app = SolarApp::new_headless();
    // 先跑几帧到默认视图
    for i in 0..5 {
        frame_and_tessellate(&ctx, &mut app, i as f64 / 60.0);
    }
    // 模拟点击「柯伊伯带」
    app.apply_preset("kuiper", rect());
    // 飞行动画全过程（含收敛）
    for i in 0..180 {
        frame_and_tessellate(&ctx, &mut app, (i + 5) as f64 / 60.0);
    }
}

/// 8 个预设逐个点一遍，每个跑完整动画。预设清单直接取自 `app::PRESETS`，
/// 新增预设时这里自动覆盖，不用再维护一份名字数组。
#[test]
fn all_presets_do_not_crash() {
    for key in crate::app::PRESETS.iter().map(|(k, _, _)| *k) {
        let ctx = Context::default();
        let mut app = SolarApp::new_headless();
        for i in 0..3 {
            frame_and_tessellate(&ctx, &mut app, i as f64 / 60.0);
        }
        app.apply_preset(key, rect());
        for i in 0..120 {
            frame_and_tessellate(&ctx, &mut app, (i + 3) as f64 / 60.0);
        }
    }
}

/// 从任意预设切到柯伊伯带（覆盖「先前在别的尺度」这一情形）。
#[test]
fn switch_to_kuiper_from_each_preset() {
    for from in crate::app::PRESETS
        .iter()
        .map(|(k, _, _)| *k)
        .filter(|k| *k != "kuiper")
    {
        let ctx = Context::default();
        let mut app = SolarApp::new_headless();
        app.apply_preset(from, rect());
        for i in 0..60 {
            frame_and_tessellate(&ctx, &mut app, i as f64 / 60.0);
        }
        app.apply_preset("kuiper", rect());
        for i in 0..120 {
            frame_and_tessellate(&ctx, &mut app, (i + 60) as f64 / 60.0);
        }
    }
}

/* ============================ 尺度扫描 ============================ */

/// 对数扫描整个缩放区间（1e-7 ~ 3e6 像素/AU），每档都绘制 + tessellate。
/// 这是捕获「某档尺度下数值炸掉」最有效的测试。
#[test]
fn sweep_all_scales_no_crash() {
    let world = World::new();
    let scene = Scene::default();
    let mut view = View::default();
    let mut s = draw::S_MIN;
    let mut steps = 0;
    while s <= draw::S_MAX {
        view.scale = s;
        view.target_scale = s;
        view.cx = 0.0;
        view.cy = 0.0;
        view.target_cx = 0.0;
        view.target_cy = 0.0;
        draw_only(&view, &scene, &world);
        s *= 2.0;
        steps += 1;
        assert!(steps < 400, "尺度扫描步数失控");
    }
}

/// 显示开关全组合 × 若干尺度。
#[test]
fn toggle_matrix_no_crash() {
    let world = World::new();
    let scales = [1e-7, 1e-4, 1e-2, 1.0, 10.0, 52.0, 200.0, 1e5, 3e6];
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
                                true_size,
                                light_on: light,
                                light_t: if light { 5.0 } else { 0.0 },
                            };
                            for &s in &scales {
                                let mut view = View::default();
                                view.scale = s;
                                view.target_scale = s;
                                draw_only(&view, &scene, &world);
                            }
                        }
                    }
                }
            }
        }
    }
}

/// 光速演示：光圈扫过所有尺度（r 从 0 涨到超出视野）。
#[test]
fn light_demo_all_scales_no_crash() {
    let world = World::new();
    let mut scene = Scene {
        light_on: true,
        ..Scene::default()
    };
    for &s in &[1e-6, 1e-3, 0.1, 52.0, 500.0, 1e5] {
        for k in 0..40 {
            scene.light_t = k as f64 * 200.0; // 光圈半径 = t * C_AU_PER_S * scale
            let mut view = View::default();
            view.scale = s;
            view.target_scale = s;
            draw_only(&view, &scene, &world);
        }
    }
}

/// 平移到极端位置再绘制（中心远离原点）。
#[test]
fn extreme_pan_no_crash() {
    let world = World::new();
    let scene = Scene::default();
    let mut view = View::default();
    view.scale = 52.0;
    view.target_scale = 52.0;
    for &(cx, cy) in &[
        (0.0, 0.0),
        (1e6, 1e6),
        (-1e6, -1e6),
        (1e9, 0.0),
        (0.0, -1e9),
        (1e12, 1e12),
    ] {
        view.cx = cx;
        view.cy = cy;
        view.target_cx = cx;
        view.target_cy = cy;
        draw_only(&view, &scene, &world);
    }
}

/* ============================ 绘制图元边界 ============================ */

/// `draw_ring` 的半径边界：极小 / 极大 / NaN / 无穷 / 负数。
#[test]
fn draw_ring_edge_cases() {
    let ctx = Context::default();
    let input = RawInput {
        screen_rect: Some(rect()),
        ..Default::default()
    };
    let mut out = ctx.run_ui(input, |ui| {
        let painter = ui.painter();
        let c = rect().center();
        let stroke = egui::Stroke::new(1.0, egui::Color32::WHITE);
        for r in [
            0.0,
            0.4,
            0.5,
            0.6,
            1.0,
            100.0,
            60_000.0,
            2e7,
            1e20,
            f64::NAN,
            f64::INFINITY,
            f64::NEG_INFINITY,
            -5.0,
        ] {
            draw::draw_ring(painter, c, r, rect(), stroke);
        }
        // 圆心在画面外
        draw::draw_ring(painter, Pos2::new(-1e6, -1e6), 50.0, rect(), stroke);
        draw::draw_ring(painter, Pos2::new(1e6, 1e6), 50.0, rect(), stroke);
    });
    let shapes = core::mem::take(&mut out.shapes);
    let _ = ctx.tessellate(shapes, out.pixels_per_point);
    out.textures_delta.clear();
}

/// `fill_annulus` 只在 `draw_zones` 里被调用，用真实尺度扫描覆盖。
#[test]
fn zones_at_all_scales() {
    let world = World::new();
    let scene = Scene {
        show_sky: false,
        show_orbits: false,
        show_labels: false,
        show_moons: false,
        true_size: false,
        light_on: false,
        light_t: 0.0,
    };
    let mut s = 1e-7;
    while s <= 3e6 {
        let mut view = View::default();
        view.scale = s;
        view.target_scale = s;
        draw_only(&view, &scene, &world);
        s *= 1.5;
    }
}

/* ============================ 天体数据完整性 ============================ */

/// 卫星的母星 id 必须真实存在，否则 `world.body()` 会 panic。
#[test]
fn moon_parents_exist() {
    let world = World::new();
    for m in &world.moons {
        // body() 在 id 不存在时 expect panic —— 这里显式断言
        assert!(
            world.bodies.iter().any(|b| b.id == m.parent),
            "卫星 {} 的母星 id {} 不存在",
            m.name,
            m.parent
        );
    }
}

/// 所有天体坐标必须有限，否则屏幕坐标会 NaN。
#[test]
fn all_positions_finite() {
    let world = World::new();
    for b in &world.bodies {
        assert!(b.x.is_finite() && b.y.is_finite(), "{} 坐标非有限", b.name);
        assert!(b.rkm.is_finite() && b.rkm >= 0.0, "{} 半径非法", b.name);
    }
    for m in &world.moons {
        assert!(m.x.is_finite() && m.y.is_finite(), "{} 坐标非有限", m.name);
        assert!(m.a.is_finite() && m.a >= 0.0, "{} 轨道半径非法", m.name);
    }
    for p in &world.probes {
        assert!(p.x.is_finite() && p.y.is_finite(), "{} 坐标非有限", p.name);
    }
    for s in &world.stars {
        assert!(s.x.is_finite() && s.y.is_finite(), "{} 坐标非有限", s.name);
        assert!(s.d_ly.is_finite() && s.d_ly > 0.0, "{} 距离非法", s.name);
    }
}

/* ============================ 格式化函数边界 ============================ */

#[test]
fn fmt_dist_edge_cases() {
    // 不能 panic，输出不能是空
    for v in [
        0.0,
        -1.0,
        1e-12,
        1e-3,
        0.01,
        1.0,
        99.9,
        100.0,
        9999.0,
        1e4,
        1e5,
        1e6,
        1e8,
        63_241.0,
        1e12,
        f64::NAN,
        f64::INFINITY,
        f64::NEG_INFINITY,
    ] {
        let s = fmt_dist(v);
        assert!(!s.is_empty(), "fmt_dist({v}) 返回空串");
    }
    // 非法值给占位符：以前会漏出 "inf 光年" / "-149597871 km"
    for bad in [f64::NAN, f64::INFINITY, f64::NEG_INFINITY, -1.0] {
        assert_eq!(fmt_dist(bad), "—", "fmt_dist({bad})");
    }
    // 边界不能出现「万 AU 分支走不到」这类死代码：1e4 AU 必须是万 AU
    assert_eq!(fmt_dist(1e4), "1 万 AU");
    assert_eq!(fmt_dist(30_000.0), "3 万 AU");
    assert_eq!(fmt_dist(crate::world::LY_AU), "1 光年");
}

#[test]
fn fmt_light_edge_cases() {
    for v in [
        0.0,
        -1.0,
        1e-6,
        1e-4,
        0.5,
        1.0,
        59.0,
        60.0,
        3599.0,
        3600.0,
        86_399.0,
        86_400.0,
        86_400.0 * 365.0,
        86_400.0 * 365.25 * 1e5,
        f64::NAN,
        f64::INFINITY,
    ] {
        let s = fmt_light(v);
        assert!(!s.is_empty(), "fmt_light({v}) 返回空串");
    }
}

#[test]
fn group_thousands_edge_cases() {
    assert_eq!(group_thousands(0), "0");
    assert_eq!(group_thousands(999), "999");
    assert_eq!(group_thousands(1000), "1,000");
    assert_eq!(group_thousands(1_234_567), "1,234,567");
    assert_eq!(group_thousands(u64::MAX), "18,446,744,073,709,551,615");
}

#[test]
fn nice_step_edge_cases() {
    // 不能 panic；对正常输入应返回 ≥ v 且 ≤ 10v 的「好看」刻度
    for v in [1e-30, 1e-12, 0.5, 1.0, 3.0, 7.0, 99.0, 123.0, 1e6, 1e12] {
        let s = nice_step(v);
        assert!(s.is_finite() && s > 0.0, "nice_step({v}) = {s}");
        assert!((s - v).abs() <= v * 10.0 + 1e-300, "nice_step({v}) = {s}");
    }
    // 非法输入不 panic
    for v in [0.0, -1.0, f64::NAN, f64::INFINITY, f64::NEG_INFINITY] {
        let _ = nice_step(v);
    }
}

/* ============================ 视图变换 ============================ */

#[test]
fn view_zoom_stays_in_range() {
    let mut view = View::default();
    let r = rect();
    for _ in 0..200 {
        view.zoom_at(1.4, r.center(), r);
    }
    assert!(view.target_scale <= draw::S_MAX);
    for _ in 0..400 {
        view.zoom_at(1.0 / 1.4, r.center(), r);
    }
    assert!(view.target_scale >= draw::S_MIN);
}

#[test]
fn view_fit_radius_all_presets() {
    let r = rect();
    for radius in [0.0066, 1.6, 30.5, 52.0, 180.0, 100_000.0, 45.0 * 63_241.0] {
        let s = View::fit_radius(radius, r);
        assert!(
            s.is_finite() && (draw::S_MIN..=draw::S_MAX).contains(&s),
            "fit_radius({radius}) = {s}"
        );
    }
    // radius = 0 不应除零
    let s = View::fit_radius(0.0, r);
    assert!(s.is_finite());
}

/// 柯伊伯带预设的目标缩放是有限值，且落在合法区间。
#[test]
fn kuiper_target_scale_valid() {
    let mut app = SolarApp::new_headless();
    app.apply_preset("kuiper", rect());
    let v = app.view_state();
    assert!(v.target_scale.is_finite(), "target_scale 非有限");
    assert!((draw::S_MIN..=draw::S_MAX).contains(&v.target_scale));
    // 动画 180 帧后应收敛
    let ctx = Context::default();
    for i in 0..180 {
        let mut out = frame(&ctx, &mut app, i as f64 / 60.0);
        out.textures_delta.clear();
    }
    let v = app.view_state();
    assert!(
        (v.scale - v.target_scale).abs() < 1e-6 * v.target_scale.max(1.0),
        "动画未收敛: scale={} target={}",
        v.scale,
        v.target_scale
    );
}

/* ============================ 不同窗口尺寸 ============================ */

/// 真实窗口尺寸不是固定的 1280×820。崩溃可能与画布矩形有关，
/// 这里覆盖小窗、超宽、超高、极窄等形状。
#[test]
fn kuiper_preset_on_odd_canvas_sizes() {
    let sizes = [
        (320.0, 240.0),
        (640.0, 480.0),
        (920.0, 620.0),
        (1920.0, 1080.0),
        (2560.0, 720.0),  // 超宽
        (600.0, 1400.0),  // 超高
        (260.0, 900.0),   // 极窄
        (3840.0, 2160.0), // 4K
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

/// 超宽/超窄画布下的全尺度扫描（draw_only 用固定 rect，这里换成可变 rect）。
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
        let mut s = 1e-7;
        while s <= 3e6 {
            let mut view = View::default();
            view.scale = s;
            view.target_scale = s;
            let input = RawInput {
                screen_rect: Some(r),
                ..Default::default()
            };
            let mut out = ctx.run_ui(input, |ui| {
                draw::draw_scene(ui.painter(), &view, &scene, &world, r);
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
            s *= 3.0;
        }
    }
}

/* ============================ 面板几何回归 ============================ */

/// 面板几何回归测试（朋友复核发现的布局问题）：
/// 1) 读数/列表面板必须定宽（min+max），不得撑到 Area 默认宽度 600px
/// 2) 比例尺锚点不得落在任何面板矩形内
#[test]
fn panel_geometry_report() {
    let ctx = Context::default();
    let mut app = SolarApp::new_headless();
    // 跑两帧：首帧布局，次帧稳定
    let mut out = frame(&ctx, &mut app, 0.0);
    out.textures_delta.clear();
    let mut out = frame(&ctx, &mut app, 1.0 / 60.0);
    out.textures_delta.clear();

    let r = rect();
    let rects = app.panel_rects();
    assert_eq!(rects.len(), 3, "应有读数/控制/列表三块面板");
    let (readout, controls, list) = (rects[0], rects[1], rects[2]);
    eprintln!("readout={readout:?} controls={controls:?} list={list:?}");

    // 1) 定宽：外框 = 设计宽度 + 24 内边距 + 2 描边（写成算式，改边距时不误报）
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

    // 2) 比例尺画在控制面板上方 24px，任何面板都不得盖住锚点
    let bar_y = (controls.min.y - 24.0).max(r.min.y + 60.0);
    let bar_anchor = Pos2::new(r.min.x + 16.0, bar_y);
    for (i, p) in rects.iter().enumerate() {
        assert!(
            !p.contains(bar_anchor),
            "panel[{i}] {p:?} 覆盖了比例尺锚点 {bar_anchor:?}"
        );
    }
}

/// 比例尺标签不得重复单位（朋友报告：31.6 光年（32 光年））。
#[test]
fn scale_bar_label_no_duplicated_unit() {
    // ≥1 光年：主单位就是光年，不得再追加括号
    for len in [
        crate::world::LY_AU, // 1 光年
        crate::world::LY_AU * 10.0,
        2_007_000_000.0, // 银河系地标尺度
    ] {
        let s = crate::draw::scale_bar_label(len);
        assert_eq!(s.matches("光年").count(), 1, "len={len}: 单位重复 -> {s}");
        assert!(
            !s.contains('（'),
            "len={len}: 光年主单位不应再有括号 -> {s}"
        );
    }
    // 主单位是 AU / 万 AU：括号里补光年换算，同样只能出现一次「光年」
    for len in [3162.0_f64, 10_000.0, 30_000.0] {
        let s = crate::draw::scale_bar_label(len);
        assert_eq!(s.matches("光年").count(), 1, "len={len}: 单位重复 -> {s}");
    }
    assert_eq!(crate::draw::scale_bar_label(crate::world::LY_AU), "1 光年");
    assert_eq!(
        crate::draw::scale_bar_label(10_000.0),
        "1 万 AU（0.16 光年）"
    );
    // 略小于 1 光年仍走万 AU 主单位，括号里补换算（不是死代码分支）
    let near = crate::draw::scale_bar_label(crate::world::LY_AU * 0.99);
    assert!(near.contains("万 AU") && near.contains("光年"), "{near}");
    // <0.01 光年：括号换成光行时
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

/// 在画布空白处按下再拖 80px：视图要跟着平移
#[test]
fn drag_on_canvas_pans_view() {
    let ctx = Context::default();
    let mut app = SolarApp::new_headless();
    for i in 0..4 {
        frame_events(&ctx, &mut app, i as f64 / 60.0, Vec::new());
    }
    let start = rect().center();
    frame_events(
        &ctx,
        &mut app,
        4.0 / 60.0,
        vec![egui::Event::PointerMoved(start)],
    );
    let cx0 = app.view_state().cx;
    frame_events(&ctx, &mut app, 5.0 / 60.0, press_at(start));
    frame_events(
        &ctx,
        &mut app,
        6.0 / 60.0,
        vec![egui::Event::PointerMoved(start + Vec2::new(80.0, 0.0))],
    );
    let cx1 = app.view_state().cx;
    let expected = 80.0 / app.view_state().scale;
    assert!(
        (cx0 - cx1 - expected).abs() < 1.0,
        "画布拖动应平移 {expected} AU，实际 {}",
        cx0 - cx1
    );
}

/// 从面板上按下再拖到画布：不该平移（旧实现只判断当前 hover 位置）
#[test]
fn drag_from_panel_does_not_pan() {
    let ctx = Context::default();
    let mut app = SolarApp::new_headless();
    for i in 0..4 {
        frame_events(&ctx, &mut app, i as f64 / 60.0, Vec::new());
    }
    // 读数面板矩形内的点
    let panel_pos = app.panel_rects()[0].center();
    frame_events(
        &ctx,
        &mut app,
        4.0 / 60.0,
        vec![egui::Event::PointerMoved(panel_pos)],
    );
    let cx0 = app.view_state().cx;
    frame_events(&ctx, &mut app, 5.0 / 60.0, press_at(panel_pos));
    frame_events(
        &ctx,
        &mut app,
        6.0 / 60.0,
        vec![egui::Event::PointerMoved(panel_pos + Vec2::new(80.0, 60.0))],
    );
    let cx1 = app.view_state().cx;
    assert!(
        (cx0 - cx1).abs() < 1.0,
        "从面板拖动不该平移: {cx0} -> {cx1}"
    );
}

/// 点列表里的天体：目标不能被右侧列表面板压住
#[test]
fn focus_body_avoids_right_panel() {
    let r = rect();
    let mut v = View::default();
    v.note_rect(r);
    let right_inset = 232.0 + 24.0 + 2.0 + 8.0;
    v.focus_body(5.203, 0.0, r, right_inset); // 木星
    let scale = v.target_scale;
    let cx = r.center().x as f64;
    let target_x = cx + (5.203 - v.target_cx) * scale;
    let sun_x = cx + (0.0 - v.target_cx) * scale;
    let panel_left = (r.max.x - right_inset) as f64;
    assert!(
        target_x < panel_left,
        "目标被右侧面板压住: x={target_x}, panel_left={panel_left}"
    );
    assert!(sun_x > 0.0, "太阳被推出左边界: x={sun_x}");
    assert!(target_x > sun_x);
}

/// 缩放锚点在平移后不丢：缩放动画跑完，原光标下的世界点仍停在光标处
#[test]
fn pan_keeps_zoom_anchor() {
    let r = rect();
    let mut v = View::default();
    v.note_rect(r);
    let cursor = Pos2::new(900.0, 300.0);
    v.zoom_at(2.0, cursor, r);
    let wx = v.cx + (cursor.x as f64 - r.center().x as f64) / v.scale;
    v.pan_by(50.0, 0.0); // 同一帧又拖了一下
    for _ in 0..120 {
        v.smooth(1.0 / 60.0);
    }
    let p = v.screen_of(wx + 50.0, 0.0, r);
    assert!(
        (p.x - cursor.x).abs() < 1.0,
        "锚点漂了 {:.1}px（缩放 + 拖拽同帧）",
        p.x - cursor.x
    );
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

/// 自测参数写错时必须炸出来，而不是静默跑完 210 帧（那等于给自己一个假的「通过」）
#[test]
#[should_panic(expected = "不是已知预设")]
fn selftest_rejects_unknown_preset() {
    let _ = SolarApp::new_headless().with_selftest("kuipr");
}

/* ============================ 远尺度天体剔除 ============================ */

/// 太阳系外（奥尔特云 / 邻近恒星 / 银河系地标）不得再画内行星——
/// 之前标记和标签照画，全堆在太阳上。剔除阈值与轨道环一致（2px）。
#[test]
fn inner_planets_culled_beyond_solar_system() {
    let r = rect();
    let far_radii = [
        100_000.0,                      // 奥尔特云
        45.0 * crate::world::LY_AU,     // 邻近恒星
        30_000.0 * crate::world::LY_AU, // 银河系地标
    ];
    // 水星 → 海王星的轨道半长轴（AU）
    let orbits = [0.387, 0.723, 1.0, 1.52, 5.2, 9.58, 19.2, 30.07];
    for radius in far_radii {
        let s = View::fit_radius(radius, r);
        for d in orbits {
            assert!(
                draw::merged_with_parent(d, s),
                "fit_radius({radius}) 时 dist={d} AU 应与太阳重合剔除"
            );
        }
        // 探测器同样剔除（旅行者 1 号 173 AU）
        assert!(draw::merged_with_parent(173.0, s), "旅行者 1 号也应剔除");
        // 太阳本身永不剔除
        assert!(!draw::merged_with_parent(0.0, s), "太阳不得被剔除");
    }
}

/// 太阳系内预设（内太阳系 / 八大行星 / 柯伊伯带）八颗行星都必须可见。
#[test]
fn all_planets_visible_in_solar_system_presets() {
    let r = rect();
    let orbits = [0.387, 0.723, 1.0, 1.52, 5.2, 9.58, 19.2, 30.07];
    for radius in [1.6, 30.5, 52.0] {
        let s = View::fit_radius(radius, r);
        for d in orbits {
            assert!(
                !draw::merged_with_parent(d, s),
                "fit_radius({radius}) 时 dist={d} AU 不应被剔除"
            );
        }
    }
}

/// 日球层视图：内行星（水金地）应剔除，火星及以外保留；
/// 旅行者 1 号保留。卫星在内太阳系视图下与母星重合也应剔除。
#[test]
fn helio_and_moon_merge_behavior() {
    let r = rect();
    let s = View::fit_radius(180.0, r);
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

    // 月球：内太阳系视图（1.6 AU）下轨道 0.0026 AU ≈ 0.6px，剔除；
    // 太阳表面视图（0.0066 AU）下 ≈ 136px，保留。
    let s_inner = View::fit_radius(1.6, r);
    assert!(
        draw::merged_with_parent(0.002_569_6, s_inner),
        "内太阳系时月球应剔除"
    );
    let s_sun = View::fit_radius(0.0066, r);
    assert!(
        !draw::merged_with_parent(0.002_569_6, s_sun),
        "太阳表面时月球应保留"
    );
}

/* ============================ 背景星空 ============================ */

/* ============================ 外部数据装载 ============================ */

/// 外部 JSON 装载的天体表必须完整：数量、关键字段、卫星挂载正确。
#[test]
fn world_tables_from_external_json() {
    let w = World::new();
    assert_eq!(w.bodies.len(), 12, "天体数量");
    assert_eq!(w.moons.len(), 8, "卫星数量");
    assert_eq!(w.probes.len(), 3, "探测器数量");
    assert_eq!(w.stars.len(), 19, "恒星数量");
    assert_eq!(crate::world::zones().len(), 2, "区域带数量");
    assert_eq!(crate::world::shells().len(), 2, "壳层数量");

    // 关键字段抽查
    let earth = w.body("earth");
    assert_eq!(earth.name, "地球");
    assert!((earth.dist - 1.0).abs() < 1e-12);
    assert!((earth.rkm - 6_371.0).abs() < 1e-9);
    assert_eq!(earth.cat, crate::world::Cat::Planet);

    let sun = w.body("sun");
    assert!((sun.rkm - 695_700.0).abs() < 1e-9);
    assert_eq!(sun.cat, crate::world::Cat::Star);

    let pluto = w.body("pluto");
    assert_eq!(pluto.cat, crate::world::Cat::Dwarf);

    // 卫星必须挂在正确的母星旁（月球随地球移动）
    let moon = w.moons.iter().find(|m| m.name == "月球").expect("月球");
    assert_eq!(moon.parent, "earth");
    let d = ((moon.x - earth.x).powi(2) + (moon.y - earth.y).powi(2)).sqrt();
    assert!(
        (d - moon.a).abs() < 1e-9,
        "月球应距地球 a={} AU，实际 {d}",
        moon.a
    );

    // 备注字段
    let v1 = w
        .probes
        .iter()
        .find(|p| p.name == "旅行者 1 号")
        .expect("v1");
    assert_eq!(v1.note, "1 光日");

    // 坐标必须换算过（不能还是 0）
    assert!(earth.x != 0.0 || earth.y != 0.0);
    let proxima = w
        .stars
        .iter()
        .find(|s| s.name == "比邻星")
        .expect("proxima");
    assert!(proxima.x != 0.0 && proxima.y != 0.0);
}

/// 打包链路无损：解压内嵌数据后必须与源文件 data/world.json 逐字节一致。
#[test]
fn embedded_world_json_roundtrips_source_file() {
    use std::io::Read;

    let mut text = String::new();
    flate2::read::GzDecoder::new(crate::world::WORLD_JSON_GZ)
        .read_to_string(&mut text)
        .expect("解压内嵌 world.json.gz");
    let source = include_str!("../data/world.json");
    assert_eq!(text, source, "内嵌压缩数据与 data/world.json 不一致");
}

/// 星空底图：星点属性合法、方向向量为单位向量、固定种子可复现。
#[test]
fn sky_starfield_sane_and_deterministic() {
    let sky = crate::sky::Sky::new();
    assert!(sky.stars.len() >= 4000, "星点过少: {}", sky.stars.len());
    let m = crate::sky::MARGIN;
    for (i, s) in sky.stars.iter().enumerate() {
        assert!(
            (-m..=1.0 + m).contains(&s.u) && (-m..=1.0 + m).contains(&s.v),
            "star[{i}] u/v 越界"
        );
        assert!(
            s.r.is_finite() && s.r > 0.0 && s.r <= 3.5,
            "star[{i}] r 非法: {}",
            s.r
        );
        assert!(s.alpha > 0, "star[{i}] 透明度为 0");
        let len = (s.dir[0] * s.dir[0] + s.dir[1] * s.dir[1] + s.dir[2] * s.dir[2]).sqrt();
        assert!((len - 1.0).abs() < 1e-3, "star[{i}] 方向非单位向量: {len}");
    }
    // 固定种子：两次生成必须完全一致
    let sky2 = crate::sky::Sky::new();
    assert_eq!(sky.stars.len(), sky2.stars.len());
    for (a, b) in sky.stars.iter().zip(&sky2.stars) {
        assert_eq!(a.u, b.u);
        assert_eq!(a.v, b.v);
        assert_eq!(a.r, b.r);
        assert_eq!(a.alpha, b.alpha);
    }
}

/// 星图胀缩系数：随 scale 对数单调、幅度收在轻微区间、非法输入安全回落。
#[test]
fn sky_spread_tracks_scale_gently() {
    use crate::sky::sky_spread;
    // 全量程幅度受控：只"呼吸"，不跳变
    let (lo, hi) = (
        sky_spread(crate::draw::S_MIN),
        sky_spread(crate::draw::S_MAX),
    );
    assert!(lo < hi, "应随 scale 单调递增: {lo} vs {hi}");
    assert!(
        (0.75..=1.3).contains(&lo) && (0.75..=1.3).contains(&hi),
        "胀缩幅度越界: {lo}..{hi}"
    );
    // 对数单调：中间档位夹在两端之间
    for s in [1e-6, 1e-3, 1.0, 1e3, 1e5] {
        let v = sky_spread(s);
        assert!(
            lo <= v && v <= hi && v.is_finite(),
            "sky_spread({s}) = {v} 越界"
        );
    }
    // 从内行星系跳到太阳系外，背景必须有可见变化（≥3%）
    let inner = sky_spread(crate::draw::S_MAX);
    let outer = sky_spread(crate::draw::S_MIN);
    assert!(
        (inner - outer) / outer > 0.03,
        "跨尺度变化过小: inner={inner} outer={outer}"
    );
    // 非法输入不 panic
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
