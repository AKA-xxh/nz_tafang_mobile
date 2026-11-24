//! 屏幕截图（手游 ADB 模式）
//!
//! 画面来自 [`FrameSource`]：真机用 `adb screencap` 现截，
//! 雷电模拟器直接抓渲染窗口。两者都缩放到内部尺寸（1904 × 857），
//! 所以 OCR 框、按钮坐标、地图配置都不用改。

use std::sync::Arc;

use image::RgbaImage;

use super::frame_source::FrameSource;
use crate::error::{AppError, AppResult};

/// 手游画面截图器
#[derive(Clone)]
pub struct ScreenCapture {
    source: Arc<FrameSource>,
    client_width: i32,
    client_height: i32,
}

impl ScreenCapture {
    /// 从手机画面来源创建截图器
    pub fn from_frame_source(
        source: Arc<FrameSource>,
        client_width: i32,
        client_height: i32,
    ) -> Self {
        ScreenCapture {
            source,
            client_width,
            client_height,
        }
    }

    /// 截取整个画面（内部尺寸 1904 × 857）
    pub fn capture_full_client(&self) -> AppResult<RgbaImage> {
        self.capture_region(0, 0, self.client_width, self.client_height)
    }

    /// 截取画面内指定区域
    pub fn capture_region(
        &self,
        x: i32,
        y: i32,
        width: i32,
        height: i32,
    ) -> AppResult<RgbaImage> {
        if width <= 0 || height <= 0 {
            return Err(AppError::CaptureFailed {
                reason: format!("截图区域尺寸无效: {}x{}", width, height),
            });
        }
        if x < 0 || y < 0 {
            return Err(AppError::CaptureFailed {
                reason: format!("截图区域坐标不能为负数: ({}, {})", x, y),
            });
        }
        if x + width > self.client_width || y + height > self.client_height {
            return Err(AppError::CaptureFailed {
                reason: format!(
                    "截图区域超出画面范围: 区域({},{}) {}x{}, 画面{}x{}",
                    x, y, width, height, self.client_width, self.client_height
                ),
            });
        }

        let frame = self.source.fresh_latest(std::time::Duration::from_secs(2))?;

        if width as u32 > frame.width() || height as u32 > frame.height() {
            return Err(AppError::CaptureFailed {
                reason: format!(
                    "截图区域 {}x{} 超出手机画面 {}x{}",
                    width,
                    height,
                    frame.width(),
                    frame.height()
                ),
            });
        }

        Ok(image::imageops::crop_imm(
            &*frame,
            x as u32,
            y as u32,
            width as u32,
            height as u32,
        )
        .to_image())
    }

    /// 截图并保存（排查用）
    pub fn capture_to_file(&self, path: &str) -> AppResult<()> {
        let image = self.capture_full_client()?;
        image.save(path).map_err(|e| AppError::CaptureFailed {
            reason: format!("保存截图失败: {}", e),
        })?;
        Ok(())
    }
}
