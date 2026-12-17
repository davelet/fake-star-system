//! 浏览器入口（roadmap A0.1 / A0.3 / A0.6 / A1.1 / A1.3）：trunk 产物实例化即启动。
//!
//! 只做平台粘合——canvas 获取、崩溃页、分阶段 loading 上报、WebRunner 启动；
//! 业务层全部走 [`crate::new_app`]，与桌面入口共用。
//!
//! 初始化三态（A1.1）：`ok` / `no-webgpu` / `adapter-failed` 在进 wasm 之前
//! 由 `index.html` 同步脚本 + Trunk 注入的 module loader 分流（本文件只在
//! `ok` 态被执行）；崩溃页是运行后的第四种展示路径，两者互不覆盖时机。
//!
//! 首屏分阶段 loading（A1.3）：wasm 下载进度由 loader 上报（0-70%），
//! 本文件上报数据解析（70-90%）并由 [`on_first_frame`] 收尾首帧（90-100%）。
//! 自检：URL 带 `?fauxfail=1` 模拟加载失败（出「重试」按钮）。
//!
//! 崩溃分叉（A0.6）：wasm 侧 panic → 控制台（`console_error_panic_hook`）
//! + 页面可读错误页（不再白屏，带「重试」按钮）；桌面侧仍由 `main.rs` 写 `crash.log`。
//! 自检：URL 带 `?fauxpanic=1` 触发一次人为 panic，验证错误页可见。

use std::sync::atomic::{AtomicBool, Ordering};

use wasm_bindgen::JsCast;
use wasm_bindgen::prelude::*;

/// 首帧收尾只做一次（tick 每帧都会调 [`on_first_frame`]，这里幂等）。
static FIRST_FRAME_NOTIFIED: AtomicBool = AtomicBool::new(false);

/// 更新 `#loading` 进度条与文案（stage 见 index.html 的 `STAGE_TEXT`；`done` 即隐藏）。
fn set_loading(stage: &str, pct: f64) {
    if let Some(win) = web_sys::window() {
        let _ = js_sys::Reflect::get(&win, &JsValue::from_str("fssLoading")).and_then(|f| {
            let f = js_sys::Function::from(f);
            f.call3(
                &JsValue::NULL,
                &JsValue::from_str(stage),
                &JsValue::from_f64(pct),
                &JsValue::UNDEFINED,
            )
        });
    }
}

/// 首帧渲染完成：隐藏 loading 覆盖层。每帧调用、内部幂等。
pub fn on_first_frame() {
    if !FIRST_FRAME_NOTIFIED.swap(true, Ordering::Relaxed) {
        set_loading("done", 100.0);
    }
}

/// 退出浏览器全屏（roadmap B2：web 上 Esc 分级的最后一级）。
///
/// 浏览器不允许脚本关闭窗口，Esc 收到「无可收起面板」后走这里：
/// 仅在确实处于全屏时才发 `exitFullscreen()`，且忽略 Promise 结果——
/// 未全屏或用户手势不满足时拒绝是正常路径，不该 panic 或污染控制台。
pub fn exit_fullscreen() {
    let Some(doc) = web_sys::window().and_then(|w| w.document()) else {
        return;
    };
    if doc.fullscreen_element().is_some() {
        let _ = doc.exit_fullscreen();
    }
}

/// 把可读错误渲染到 `#fallback` 的 crash 块（带「重试」按钮），藏掉 canvas 与 loading。
fn show_error_page(msg: &str) {
    let Some(doc) = web_sys::window().and_then(|w| w.document()) else {
        return;
    };
    if let Some(canvas) = doc.get_element_by_id("fake_star_system_canvas") {
        let _ = canvas.set_attribute("style", "display:none");
    }
    if let Some(loading) = doc.get_element_by_id("loading") {
        let _ = loading.set_attribute("hidden", "");
    }
    if let Some(fallback) = doc.get_element_by_id("fallback") {
        let _ = fallback.remove_attribute("hidden");
    }
    // 只显示 crash 文案块；文本走 text_content 免转义，重试按钮由 index.html 提供
    if let Some(msg_el) = doc.get_element_by_id("crash-msg") {
        msg_el.set_text_content(Some(msg));
    }
    if let Some(block) = doc
        .get_element_by_id("fallback")
        .and_then(|f| f.query_selector("[data-fb=\"crash\"]").ok().flatten())
    {
        let _ = block.remove_attribute("hidden");
    }
}

/// 崩溃分叉（A0.6）：panic 时先落错误页，再转交原钩子（console 日志）。
fn install_panic_page() {
    console_error_panic_hook::set_once();
    let prev = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        show_error_page(&info.to_string());
        prev(info);
    }));
}

/// wasm 启动函数：`#[wasm_bindgen(start)]` 在模块实例化时自动调用。
#[wasm_bindgen(start)]
pub fn wasm_start() {
    install_panic_page();

    // A0.6 自检入口：?fauxpanic=1 触发一次人为 panic，验证错误页而非白屏。
    let faux_panic = web_sys::window()
        .and_then(|w| w.location().search().ok())
        .is_some_and(|q| q.contains("fauxpanic"));
    if faux_panic {
        panic!("A0.6 自检：人为 panic（?fauxpanic=1 触发）");
    }

    let canvas = match web_sys::window()
        .and_then(|w| w.document())
        .and_then(|d| d.get_element_by_id("fake_star_system_canvas"))
        .and_then(|e| e.dyn_into::<web_sys::HtmlCanvasElement>().ok())
    {
        Some(c) => c,
        None => {
            show_error_page("页面缺少 #fake_star_system_canvas 画布元素");
            return;
        }
    };
    wasm_bindgen_futures::spawn_local(async {
        let web_options = eframe::WebOptions::default();
        match eframe::WebRunner::new()
            .start(
                canvas,
                web_options,
                Box::new(|cc| {
                    // A1.3 数据阶段（70-90%）：new_app 触发 world 数据解压解析
                    set_loading("data", 80.0);
                    let app = crate::new_app(cc);
                    set_loading("frame", 90.0);
                    Ok(Box::new(app))
                }),
            )
            .await
        {
            Ok(_) => {}
            Err(e) => show_error_page(&format!("eframe 浏览器端启动失败: {e:?}")),
        }
    });
}
