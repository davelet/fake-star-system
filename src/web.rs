//! 浏览器入口（roadmap A0.1 / A0.3）：trunk 产物实例化即启动。
//!
//! 只做平台粘合——canvas 获取、panic 钩子、WebRunner 启动；
//! 业务层全部走 [`crate::new_app`]，与桌面入口共用。

use wasm_bindgen::JsCast;
use wasm_bindgen::prelude::*;

/// wasm 启动函数：`#[wasm_bindgen(start)]` 在模块实例化时自动调用。
#[wasm_bindgen(start)]
pub fn wasm_start() {
    console_error_panic_hook::set_once();
    let canvas = web_sys::window()
        .and_then(|w| w.document())
        .and_then(|d| d.get_element_by_id("fake_star_system_canvas"))
        .expect("页面缺少 #fake_star_system_canvas")
        .dyn_into::<web_sys::HtmlCanvasElement>()
        .expect("#fake_star_system_canvas 不是 canvas 元素");
    wasm_bindgen_futures::spawn_local(async {
        let web_options = eframe::WebOptions::default();
        eframe::WebRunner::new()
            .start(
                canvas,
                web_options,
                Box::new(|cc| Ok(Box::new(crate::new_app(cc)))),
            )
            .await
            .expect("eframe 浏览器端启动失败");
    });
}
