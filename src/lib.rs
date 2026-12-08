//! 公共库：自动化主程序和地图录制器共用
//!
//! 两个入口：
//! - `nz_td_mobile`：正常的自动化界面
//! - `nz_td_recorder`：地图坐标录制器

pub mod automation;
pub mod capture;
pub mod config;
pub mod core;
pub mod error;
pub mod gui;
pub mod gui_log;
pub mod hotkey;
pub mod input;
pub mod ocr;
pub mod utils;
pub mod window;
