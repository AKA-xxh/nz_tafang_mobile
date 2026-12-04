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

    /// 拖动手势期间独占截图
    ///
    /// Wi-Fi 下一次整屏截图要传很久，后台的结束检查如果正好在截图，
    /// 会和拖动抢链路，表现出来就是偶尔滑不准。拖之前先拿到这把锁：
    /// 正在截的等它截完，拖动期间别人也截不了。
    pub fn lock_captures(&self) -> std::sync::MutexGuard<'_, ()> {
        self.screencap_lock
            .lock()
            .unwrap_or_else(|e| e.into_inner())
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

        // 非 20:9 手机上，系统可能给 20:9 画面补黑边。
        // 有黑边就裁掉；没有黑边（系统拉伸）就保持原样，
        // 后面非等比缩放到 1904×857 会把 20:9 布局还原。
        let img = normalize_aspect(img);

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

/// 把带黑边的截图裁成中间的 20:9 内容
///
/// 系统把 2400×1080 的逻辑画面放到 16:9/21:9 屏幕上时，
/// 通常会等比缩放并补黑边。这里只裁确认是黑边的那些边；
/// 如果边不是黑的（系统拉伸），就原样返回，交给后面的缩放处理。
fn normalize_aspect(img: RgbaImage) -> RgbaImage {
    const TARGET: f64 = 20.0 / 9.0;

    let w = img.width() as i32;
    let h = img.height() as i32;
    if w <= 0 || h <= 0 || h > w {
        return img;
    }

    let aspect = w as f64 / h as f64;
    if (aspect - TARGET).abs() <= 0.01 {
        return img;
    }

    let (crop_w, crop_h) = if aspect > TARGET {
        (((h as f64 * TARGET).round() as i32).min(w), h)
    } else {
        (w, ((w as f64 / TARGET).round() as i32).min(h))
    };
    if crop_w <= 0 || crop_h <= 0 || (crop_w == w && crop_h == h) {
        return img;
    }

    let x0 = (w - crop_w) / 2;
    let y0 = (h - crop_h) / 2;

    let bands_are_dark = if aspect > TARGET {
        region_mean(&img, 0, 0, x0, h) < 16.0
            && region_mean(&img, x0 + crop_w, 0, w - x0 - crop_w, h) < 16.0
    } else {
        region_mean(&img, 0, 0, w, y0) < 16.0
            && region_mean(&img, 0, y0 + crop_h, w, h - y0 - crop_h) < 16.0
    };

    if !bands_are_dark {
        return img;
    }

    image::imageops::crop_imm(
        &img,
        x0 as u32,
        y0 as u32,
        crop_w as u32,
        crop_h as u32,
    )
    .to_image()
}

/// 一块区域的平均亮度（隔点采样，够判断黑边就行）
fn region_mean(img: &RgbaImage, x: i32, y: i32, w: i32, h: i32) -> f64 {
    if w <= 0 || h <= 0 {
        return 0.0;
    }

    let mut sum = 0u64;
    let mut count = 0u64;
    let step = 8;

    let mut yy = y;
    while yy < y + h {
        let mut xx = x;
        while xx < x + w {
            let p = img.get_pixel(xx as u32, yy as u32);
            sum += p[0] as u64 + p[1] as u64 + p[2] as u64;
            count += 3;
            xx += step;
        }
        yy += step;
    }

    if count == 0 {
        0.0
    } else {
        sum as f64 / count as f64
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use image::Rgba;

    fn black(w: u32, h: u32) -> RgbaImage {
        RgbaImage::from_pixel(w, h, Rgba([0, 0, 0, 255]))
    }

    fn fill(img: &mut RgbaImage, x: u32, y: u32, w: u32, h: u32) {
        for yy in y..y + h {
            for xx in x..x + w {
                img.put_pixel(xx, yy, Rgba([255, 255, 255, 255]));
            }
        }
    }

    #[test]
    fn test_normalize_letterboxed_16_9() {
        let mut img = black(1920, 1080);
        fill(&mut img, 0, 108, 1920, 864);

        let out = normalize_aspect(img);
        assert_eq!(out.dimensions(), (1920, 864));
    }

    #[test]
    fn test_normalize_pillarboxed_21_9() {
        let mut img = black(2560, 1080);
        fill(&mut img, 80, 0, 2400, 1080);

        let out = normalize_aspect(img);
        assert_eq!(out.dimensions(), (2400, 1080));
    }

    #[test]
    fn test_normalize_stretched_keeps_full_frame() {
        let mut img = black(1920, 1080);
        fill(&mut img, 0, 0, 1920, 1080);

        let out = normalize_aspect(img);
        assert_eq!(out.dimensions(), (1920, 1080));
    }

    #[test]
    fn test_normalize_20_9_keeps_full_frame() {
        let img = black(2400, 1080);

        let out = normalize_aspect(img);
        assert_eq!(out.dimensions(), (2400, 1080));
    }
}
