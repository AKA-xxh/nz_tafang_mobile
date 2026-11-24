//! 手机/模拟器画面来源
//!
//! 两种后端，取的都是"当前画面"，再缩放到客户区尺寸（1904×857），
//! 这样现有坐标、OCR 框、录制工具都不用改：
//!
//! - 真机：每次识别前用 `adb exec-out screencap -p` 现截（约 0.5 秒）
//! - 雷电模拟器：直接 BitBlt 它的渲染窗口（约 2 毫秒）。
//!   雷电的 `screencap` 实测要 18~45 秒一张，没法用

use image::RgbaImage;
use std::process::Command;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use crate::error::{AppError, AppResult};

#[cfg(windows)]
use std::os::windows::process::CommandExt;

#[cfg(windows)]
const CREATE_NO_WINDOW: u32 = 0x0800_0000;

pub struct FrameSource {
    adb: Mutex<Option<(String, String)>>,
    /// 雷电模拟器渲染窗口（有它就不走 adb 截图）
    window_hwnd: Option<isize>,
    /// 同一时间只允许一个截图，避免并发抢 adb / 抢窗口
    screencap_lock: Mutex<()>,
    width: u32,
    height: u32,
}

impl FrameSource {
    /// 现截模式：每次取画面都用 adb 截一张当前手机屏幕
    pub fn screencap_only(width: u32, height: u32, adb: &str, serial: &str) -> Self {
        FrameSource {
            adb: Mutex::new(Some((adb.to_string(), serial.to_string()))),
            window_hwnd: None,
            screencap_lock: Mutex::new(()),
            width,
            height,
        }
    }

    /// 模拟器窗口模式：直接抓雷电的渲染窗口（毫秒级，比 adb 截图快几百倍）
    pub fn emulator_window(hwnd: isize, width: u32, height: u32) -> Self {
        FrameSource {
            adb: Mutex::new(None),
            window_hwnd: Some(hwnd),
            screencap_lock: Mutex::new(()),
            width,
            height,
        }
    }

    /// 取一帧用于识别：每次都现抓，保证是当前画面
    pub fn fresh_latest(&self, _timeout: Duration) -> AppResult<Arc<RgbaImage>> {
        if let Some(raw_hwnd) = self.window_hwnd {
            let _guard = self.screencap_lock.lock().unwrap_or_else(|e| e.into_inner());
            let hwnd = raw_hwnd as *mut _;
            let image = crate::window::emulator::capture(hwnd)
                .map_err(|reason| AppError::CaptureFailed { reason })?;

            let scaled = if image.width() == self.width && image.height() == self.height {
                image
            } else {
                image::imageops::resize(
                    &image,
                    self.width,
                    self.height,
                    image::imageops::FilterType::Triangle,
                )
            };
            return Ok(Arc::new(scaled));
        }

        let (adb, serial) = self
            .adb
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone()
            .ok_or_else(|| AppError::CaptureFailed {
                reason: "没有配置 adb，无法截图".to_string(),
            })?;

        let image = self
            .screencap(&adb, &serial)
            .map_err(|reason| AppError::CaptureFailed { reason })?;
        Ok(Arc::new(image))
    }

    /// 用 adb 截一张当前手机画面，缩放到客户区尺寸
    fn screencap(&self, adb: &str, serial: &str) -> Result<RgbaImage, String> {
        let _guard = self.screencap_lock.lock().unwrap_or_else(|e| e.into_inner());

        let mut cmd = Command::new(adb);
        cmd.args(["-s", serial, "exec-out", "screencap", "-p"]);
        #[cfg(windows)]
        cmd.creation_flags(CREATE_NO_WINDOW);

        let output = cmd.output().map_err(|e| format!("执行 adb 截图失败: {}", e))?;
        if !output.status.success() {
            return Err(format!(
                "adb 截图失败: {}",
                String::from_utf8_lossy(&output.stderr).trim()
            ));
        }

        let img = image::load_from_memory(&output.stdout)
            .map_err(|e| format!("截图解码失败: {}", e))?
            .to_rgba8();

        let scaled = if img.width() == self.width && img.height() == self.height {
            img
        } else {
            image::imageops::resize(
                &img,
                self.width,
                self.height,
                image::imageops::FilterType::Triangle,
            )
        };

        Ok(scaled)
    }
}
