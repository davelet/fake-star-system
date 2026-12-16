//! fake star system · 桌面版入口
//!
//! 从太阳表面到几光年外的邻近恒星连续缩放，所有半径、轨道、距离均为真实值。
//! 启动即全屏：无标题栏、不可调整大小，Esc 或右上角按钮退出。
//!
//! 入口拆分（roadmap A0.1）：业务层在 `fake_star_system` 库里，本文件只留桌面入口
//! （崩溃日志、`FAKE_SELFTEST`、kiosk 窗口）。wasm 目标下这里是占位空壳。

// release 版用 GUI 子系统：双击/run.bat 启动时不带黑色控制台窗口。
// debug 版保留控制台，方便看 selftest 输出与 panic 信息。
#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

/// 桌面专属：崩溃日志路径、落盘与 panic 钩子（wasm 侧分叉见 roadmap A0.6）。
#[cfg(not(target_arch = "wasm32"))]
mod desktop {
    use std::io::Write;
    use std::path::PathBuf;

    /// 崩溃日志大小上限：超过就从头覆盖，避免反复崩溃把磁盘写满。
    const CRASH_LOG_MAX_BYTES: u64 = 1 << 20;

    /// 崩溃日志位置：优先用户数据目录，其次 exe 同目录，最后临时目录。
    ///
    /// 优先数据目录的原因：安装到 `Program Files` 之后 exe 目录通常不可写，
    /// 旧版把路径固定在那儿，`fs::write` 失败又被丢掉，等于没有日志。
    fn crash_log_path() -> PathBuf {
        for base in [
            std::env::var_os("LOCALAPPDATA").map(PathBuf::from), // Windows
            std::env::var_os("XDG_STATE_HOME").map(PathBuf::from), // Linux
        ]
        .into_iter()
        .flatten()
        {
            let dir = base.join("fake-star-system");
            if std::fs::create_dir_all(&dir).is_ok() {
                return dir.join("crash.log");
            }
        }
        if let Some(dir) = std::env::current_exe()
            .ok()
            .and_then(|p| p.parent().map(|p| p.to_path_buf()))
        {
            return dir.join("fake-star-system-crash.log");
        }
        std::env::temp_dir().join("fake-star-system-crash.log")
    }

    fn append_crash_log(text: &str) {
        let path = crash_log_path();
        let too_big = std::fs::metadata(&path).is_ok_and(|m| m.len() > CRASH_LOG_MAX_BYTES);
        let mut opts = std::fs::OpenOptions::new();
        opts.create(true).write(true);
        if too_big {
            opts.truncate(true);
        } else {
            opts.append(true);
        }
        match opts
            .open(&path)
            .and_then(|mut f| f.write_all(text.as_bytes()))
        {
            Ok(()) => eprintln!("[crash] 已写入 {}", path.display()),
            Err(e) => eprintln!("[crash] 写入 {} 失败: {e}", path.display()),
        }
    }

    /// 崩溃日志钩子：把 panic 现场落盘，便于追查真实渲染链下偶发的崩溃
    /// （上次「柯伊伯带」崩溃未复现）。release 版是 GUI 子系统、没有控制台，
    /// 只能靠这个文件。
    pub fn install_panic_hook() {
        let default_hook = std::panic::take_hook();
        std::panic::set_hook(Box::new(move |info| {
            let backtrace = std::backtrace::Backtrace::force_capture();
            let ts = std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_secs())
                .unwrap_or(0);
            append_crash_log(&format!(
                "===== fake star system panic @ {ts} =====\n{info}\n\nbacktrace:\n{backtrace}\n\n"
            ));
            default_hook(info);
        }));
    }
}

#[cfg(not(target_arch = "wasm32"))]
fn main() -> eframe::Result {
    use fake_star_system::new_app;

    desktop::install_panic_hook();

    let native_options = eframe::NativeOptions {
        // 真 3D 管线依赖 wgpu 的 CallbackTrait（D4），显式锁死
        renderer: eframe::Renderer::Wgpu,
        viewport: eframe::egui::ViewportBuilder::default()
            // 全屏、无标题栏、不可调整大小：只能打开或关闭
            .with_fullscreen(true)
            .with_decorations(false)
            .with_resizable(false)
            .with_minimize_button(false)
            .with_maximize_button(false)
            .with_close_button(false)
            .with_title("fake star system"),
        ..Default::default()
    };
    eframe::run_native(
        "fake star system",
        native_options,
        Box::new(|cc| {
            let app = new_app(cc);
            // 真实渲染链自测：FAKE_SELFTEST=kuiper ./fake-star-system.exe
            // key 直接交给 with_selftest 校验，不再在这里重复一份预设清单
            let app = match std::env::var("FAKE_SELFTEST") {
                Ok(key) => app.with_selftest(key),
                Err(_) => app,
            };
            Ok(Box::new(app))
        }),
    )
}

/// wasm 目标占位：浏览器入口由 lib 承载（roadmap A0.* 的 wasm 启动函数）。
/// 留空 `main` 只为让 `cargo check --target wasm32-unknown-unknown` 连 bin 一起通过。
#[cfg(target_arch = "wasm32")]
fn main() {}
