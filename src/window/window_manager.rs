//! 手游设备信息（ADB 无窗口模式）
//!
//! 这个项目只通过 ADB 控制手机，不需要投屏窗口。
//! 这里只保存两样东西：
//! - 设备号（adb 序列号或 `IP:端口`）
//! - 内部画面尺寸（1904 × 857）
//!
//! 上层代码（截图、点击、OCR）都按这个内部尺寸工作，
//! 真正的手机分辨率由 ADB 输入层负责换算。

/// 手游设备
#[derive(Clone, Debug)]
pub struct WindowManager {
    device_id: Option<String>,
    client_w: i32,
    client_h: i32,
}

impl WindowManager {
    /// 造一个"虚拟窗口"：只有设备号和内部画面尺寸
    pub fn virtual_mobile(device_id: impl Into<String>, client_w: i32, client_h: i32) -> Self {
        WindowManager {
            device_id: Some(device_id.into()),
            client_w,
            client_h,
        }
    }

    /// 设备号（adb 序列号 / `IP:端口`）
    pub fn device_id(&self) -> Option<String> {
        self.device_id.clone()
    }

    /// 内部画面宽度（1904）
    pub fn get_client_width(&self) -> i32 {
        self.client_w
    }

    /// 内部画面高度（857）
    pub fn get_client_height(&self) -> i32 {
        self.client_h
    }

    /// 这个项目永远只操作手机
    pub fn is_mobile(&self) -> bool {
        true
    }
}
