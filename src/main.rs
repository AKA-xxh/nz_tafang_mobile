//! 《逆战：未来》塔防模式手游自动化脚本（ADB 控制）
//!
//! 通过 ADB 截图识别 + ADB 触摸实现自动化，不读取游戏内存，不修改游戏数据。
//!
//! 主要流程：
//! 1. 手机停在关卡选择界面
//! 2. 进图（选炼狱 → 开始 → 确认 → 跳过动画）
//! 3. 商城选陷阱、开上帝视角
//! 4. 按波次放/拆/升级
//! 5. 等 BOSS 倒下、退回关卡选择
//!
//! ## 唯一入口
//!
//! 只有图形界面一种入口。双击 exe 或 `cargo run` 都会直接打开界面，
//! 配置在界面上选，日志显示在界面底部。

// 发布版本编译为"窗口程序"：Windows 不再自动配一个黑框控制台。
// 开发版本（cargo run / cargo test）保持控制台程序，
// 这样调试时的 println! 和 panic 信息还能看见。
#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod automation;
mod config;
mod error;
mod gui_log;
mod hotkey;
mod ocr;
mod utils;

// 核心业务逻辑模块
mod core;

// 输入模拟模块
mod input;

// 屏幕截图模块
mod capture;

// 设备信息模块
mod window;

// GUI模块
mod gui;

/// 程序入口
///
/// 装配日志和崩溃兜底，然后打开界面。
fn main() {
    install_panic_hook();

    // 初始化日志系统。
    // 默认只记 info 及以上（里程碑、警告、错误），
    // 细节级别（debug）默认被挡在门外，想看时设 RUST_LOG=debug 即可。
    if !gui_log::init("info") {
        eprintln!("警告：日志系统初始化失败");
    }

    if let Err(e) = run_gui_mode() {
        log::error!("界面启动失败: {}", e);
        std::process::exit(1);
    }
}

/// 图形界面模式
fn run_gui_mode() -> Result<(), eframe::Error> {
    // 界面要显示日志，先打开日志中转站的开关
    gui_log::attach();

    let state = std::sync::Arc::new(std::sync::Mutex::new(gui::AppState::new()));
    gui::run_gui(state)
}

// ============================================================
// 崩溃兜底
// ============================================================

/// 装上"崩溃记录员"
///
/// 去掉黑框控制台之后，程序一旦崩溃，那些报错信息原本会打在控制台里——
/// 而现在控制台不存在了，程序会**一声不响地消失**，什么都看不到。
///
/// 所以这里在程序最开头安排一个记录员：只要发生崩溃，
/// 就立刻把现场情况写进 `logs/crash.log`，并同时送进界面日志区。
/// 事后打开这个文件，就能看到崩在哪、为什么崩。
fn install_panic_hook() {
    std::panic::set_hook(Box::new(|panic_info| {
        let message = format!("程序崩溃: {}", panic_info);

        // 送进界面日志区。界面没起来或日志系统没装好时，这一步自动跳过。
        log::error!("{}", message);

        // 落盘。这一步不依赖任何其他模块，保证一定写得进去。
        write_crash_log(&message);
    }));
}

/// 把一行崩溃记录追加到 `logs/crash.log`
fn write_crash_log(message: &str) {
    use std::io::Write;

    let _ = std::fs::create_dir_all("logs");
    let Ok(mut file) = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open("logs/crash.log")
    else {
        return;
    };

    let now = chrono::Local::now().format("%Y-%m-%d %H:%M:%S");
    let _ = writeln!(file, "[{}] {}", now, message);
}
