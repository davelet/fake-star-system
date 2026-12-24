//! fake star system · 业务层（桌面 / 浏览器双入口共用）
//!
//! 入口拆分（roadmap A0.1）：全部业务 `mod` 与应用组装收敛到本库，
//! `main.rs` 只保留桌面入口（崩溃日志、`FAKE_SELFTEST`、kiosk 窗口），
//! 浏览器入口后续挂在 `cfg(target_arch = "wasm32")` 下，与桌面共用同一套
//! `app/draw/camera/world/quality`。

pub mod app;
pub mod camera;
pub mod draw;
pub mod fonts;
pub mod galactic;
pub mod galaxy_view;
pub mod linalg;
pub mod quality;
pub mod render3d;
pub mod sky;
pub mod typeahead;
pub mod world;

#[cfg(target_arch = "wasm32")]
mod web;

#[cfg(test)]
mod tests;

/// 组装应用。桌面与浏览器入口共用这一层，平台差异留在各自入口。
pub fn new_app(cc: &eframe::CreationContext<'_>) -> app::SolarApp {
    app::SolarApp::new(cc)
}
