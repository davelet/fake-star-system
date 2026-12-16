//! 浏览器入口（roadmap A0.1 / A0.3 / A0.6 / A1.1）：trunk 产物实例化即启动。
//!
//! 只做平台粘合——canvas 获取、崩溃页、WebRunner 启动；
//! 业务层全部走 [`crate::new_app`]，与桌面入口共用。
//!
//! 初始化三态（A1.1）：`ok` / `no-webgpu` / `adapter-failed` 在进 wasm 之前
//! 由 `index.html` 同步脚本 + Trunk 注入的 module loader 分流（本文件只在
//! `ok` 态被执行）；崩溃页是运行后的第四种展示路径，两者互不覆盖时机。
//!
//! 崩溃分叉（A0.6）：wasm 侧 panic → 控制台（`console_error_panic_hook`）
//! + 页面可读错误页（不再白屏）；桌面侧仍由 `main.rs` 写 `crash.log`。
//! 自检：URL 带 `?fauxpanic=1` 触发一次人为 panic，验证错误页可见。

use wasm_bindgen::JsCast;
use wasm_bindgen::prelude::*;

/// 把可读错误渲染到 `#fallback`，藏掉 canvas——用户看到的是文案而非白屏。
fn show_error_page(msg: &str) {
    let Some(doc) = web_sys::window().and_then(|w| w.document()) else {
        return;
    };
    if let Some(canvas) = doc.get_element_by_id("fake_star_system_canvas") {
        let _ = canvas.set_attribute("style", "display:none");
    }
    if let Some(fallback) = doc.get_element_by_id("fallback") {
        let _ = fallback.remove_attribute("hidden");
        // 只当纯文本塞进 <pre>，msg 含 panic 文本，必须转义防注入
        let esc = msg
            .replace('&', "&amp;")
            .replace('<', "&lt;")
            .replace('>', "&gt;");
        fallback.set_inner_html(&format!(
            "<div><h1>fake star system</h1><p>应用启动或运行时崩溃，\
             以下是错误信息（可连同浏览器控制台日志反馈）：</p>\
             <pre style=\"text-align:left;white-space:pre-wrap;max-width:42rem\">{esc}</pre></div>"
        ));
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
                Box::new(|cc| Ok(Box::new(crate::new_app(cc)))),
            )
            .await
        {
            Ok(_) => {}
            Err(e) => show_error_page(&format!("eframe 浏览器端启动失败: {e:?}")),
        }
    });
}
