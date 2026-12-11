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
                                light_follow: false,
                                light_paused: false,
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
    app.focus_body(jupiter.pos(), r, 264.0);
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
    let world = World::new();
    let moon = world
        .moons
        .iter()
        .min_by(|a, b| a.rkm.total_cmp(&b.rkm))
        .expect("应有卫星");
    let r = rect();
    let mut app = SolarApp::new_headless();
    app.focus_body(moon.pos(), r, 0.0);
    let c = app.camera_state();
    assert!(
        c.fly_dist < camera::DIST_MIN,
        "{} 的特写距离 {:.3e} 应比滚轮下限更近",
        moon.name,
        c.fly_dist
    );
    assert!(
        c.fly_dist > moon.rkm / crate::world::AU_KM * 2.0,
        "{} 不该跳进表面内部",
        moon.name
    );
    let px = render3d::unit_sphere_radius_px(
        moon.rkm / crate::world::AU_KM,
        c.fly_dist,
        r.height() as f64,
    );
    assert!(px > 40.0, "{} 应有 {px:.1}px 半径的特写", moon.name);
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

/// 跳太阳要停在表面外一点点，跳恒星也不能停成一个点。
#[test]
fn focus_keeps_sun_and_stars_big() {
    let world = World::new();
    let r = rect();
    let mut app = SolarApp::new_headless();
    app.focus_body(Vec3::ZERO, r, 0.0);
    let sun_dist = app.camera_state().fly_dist;
    assert!(
        sun_dist > camera::DIST_MIN && sun_dist < 0.2,
        "太阳应贴脸: {sun_dist:.4} AU"
    );

    let star = world.stars.first().expect("应有恒星");
    app.focus_body(star.pos(), r, 0.0);
    let s = app.camera_state();
    assert!((s.fly_target - star.pos()).length() < 1e-9);
    // 恒星按 1 R☉ 画，距离与太阳同量级（1 R☉ 与太阳实际半径差 <1%）
    assert!(
        (s.fly_dist - sun_dist).abs() < sun_dist * 0.02,
        "恒星跳转距离 {:.4} 应与太阳一致 {:.4}",
        s.fly_dist,
        sun_dist
    );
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
    let pts = earth
        .elem
        .expect("地球应有轨道要素")
        .sample_orbit(720, crate::world::now_days());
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
    let pts = e.sample_orbit(360, crate::world::now_days());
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
        .sample_orbit(2048, crate::world::now_days());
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
            (h.world - eye).dot(fwd) > 0.0,
            "命中框落在了相机后方（世界坐标 {:?}）",
            h.world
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
    let world = World::new();
    let earth = world.body("earth");
    let scene = Scene::default();
    let panels = app.panel_rects().to_vec();

    // 在地球轨道上找一个屏幕点：不在面板下、不贴着标签/标记，且拾取结果确实是地球轨道
    let pts = earth
        .elem
        .expect("地球应有六根数")
        .sample_orbit(720, crate::world::now_days());
    let probe = pts
        .iter()
        .filter_map(|w| cam.project(*w, &r))
        .find(|p| {
            !panels.iter().any(|q| q.contains(*p))
                && app.hits().iter().all(|h| !h.rect.expand(8.0).contains(*p))
                && draw::orbit_at(&cam, &world, &scene, r, *p, crate::app::ORBIT_HOVER_TOL)
                    .is_some_and(|h| h.name == "地球")
        })
        .expect("应能在地球轨道上找到一处可点的空位");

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
    let want = earth.pos();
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
        (hit.world - earth.pos()).length() < 1e-9,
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
        world: Vec3::ZERO,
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
        (hit.rect.center(), hit.world)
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
        (hit.rect.center(), hit.world)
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
