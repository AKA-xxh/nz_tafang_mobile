//! 手游界面按钮的坐标表
//!
//! 手游没有键盘可用，选陷阱、切层、开商城、开上帝视角全靠点屏上的按钮。
//! 这些按钮每张地图都在同一个地方，所以整机量一次、所有地图共用，
//! 量出来的结果存在 `config/mobile/ui_coords.json`。
//!
//! 坐标是「投屏窗口客户区坐标」，和地图配置里那些放陷阱的坐标同一套算法：
//! 都是相对投屏画面左上角，窗口挪了地方也不受影响。
//!
//! 量坐标的工具：`tools/map_coord_recorder.py`（选手游模式 → 录界面按钮）。

use crate::error::{AppError, AppResult};
use serde::Deserialize;
use std::collections::HashMap;

/// 坐标表放在哪儿
const UI_COORDS_PATH: &str = "config/mobile/ui_coords.json";

/// 坐标表文件的原始格式（只用来读，读出来会转成 UiCoords）
#[derive(Debug, Deserialize)]
struct UiCoordsFile {
    /// 手机序列号（投屏窗口标题里那串，用来认窗口）
    #[serde(default)]
    device_id: String,
    /// 量坐标时投屏窗口客户区的大小
    ///
    /// 记下来是为了后面能对账：窗口大小一变（比如把投屏分辨率调了），
    /// 所有坐标就都不作数了，得重量。
    #[serde(default)]
    client_size: Vec<i32>,
    /// 按钮名 → 坐标
    buttons: HashMap<String, RawPoint>,
}

#[derive(Debug, Deserialize, Clone, Copy)]
struct RawPoint {
    x: i32,
    y: i32,
}

/// 界面按钮坐标表
#[derive(Debug, Clone)]
pub struct UiCoords {
    /// 手机序列号
    pub device_id: String,
    /// 量坐标时投屏窗口客户区的大小 (宽, 高)
    pub client_size: (i32, i32),
    /// 按钮名 → 客户区坐标
    buttons: HashMap<String, (i32, i32)>,
}

impl UiCoords {
    /// 从 `config/mobile/ui_coords.json` 读坐标表
    pub fn load() -> AppResult<Self> {
        let text = std::fs::read_to_string(UI_COORDS_PATH).map_err(|e| AppError::ConfigLoadFailed {
            path: UI_COORDS_PATH.to_string(),
            reason: format!(
                "{}（手游的按钮坐标还没量过？用 tools/map_coord_recorder.py 选手游模式量一遍）",
                e
            ),
        })?;

        let file: UiCoordsFile = serde_json::from_str(&text).map_err(|e| {
            AppError::ConfigLoadFailed {
                path: UI_COORDS_PATH.to_string(),
                reason: format!("文件内容读不懂：{}", e),
            }
        })?;

        let client_size = match file.client_size.as_slice() {
            [w, h] => (*w, *h),
            _ => (0, 0),
        };

        let buttons: HashMap<String, (i32, i32)> = file
            .buttons
            .into_iter()
            .map(|(name, p)| (name, (p.x, p.y)))
            .collect();

        log::info!(
            "手游界面坐标已读取：{} 个按钮，量坐标时客户区 {}x{}",
            buttons.len(),
            client_size.0,
            client_size.1
        );

        Ok(UiCoords {
            device_id: file.device_id,
            client_size,
            buttons,
        })
    }

    /// 取一个按钮的坐标
    ///
    /// 名字不对时把现有的名字都列出来——少录一个按钮是常有的事，
    /// 直接说清楚缺哪个比让人去翻 json 强。
    pub fn button(&self, name: &str) -> AppResult<(i32, i32)> {
        self.buttons.get(name).copied().ok_or_else(|| {
            let mut names: Vec<&String> = self.buttons.keys().collect();
            names.sort();
            AppError::ConfigFormatError {
                field: format!("config/mobile/ui_coords.json 里的按钮「{}」", name),
                reason: format!(
                    "没量到这个按钮，现有的有：{}",
                    names
                        .iter()
                        .map(|n| n.as_str())
                        .collect::<Vec<_>>()
                        .join("、")
                ),
            }
        })
    }

    /// 坐标表的客户区尺寸和现在窗口对得上吗
    ///
    /// 对不上说明投屏窗口的大小变过了，坐标大概率已经错位。
    /// 返回 Err 时附上两边的大小，好判断是不是该重量一遍。
    pub fn check_client_size(&self, width: i32, height: i32) -> AppResult<()> {
        if self.client_size == (0, 0) || self.client_size == (width, height) {
            return Ok(());
        }

        Err(AppError::ConfigFormatError {
            field: "config/mobile/ui_coords.json 里的 client_size".to_string(),
            reason: format!(
                "量坐标时投屏窗口是 {}x{}，现在是 {}x{}，窗口大小变了坐标会错位，得重量一遍",
                self.client_size.0, self.client_size.1, width, height
            ),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample() -> UiCoords {
        let mut buttons = HashMap::new();
        buttons.insert("shop_open".to_string(), (1756, 187));
        UiCoords {
            device_id: "381QYFD4225M8".to_string(),
            client_size: (1904, 857),
            buttons,
        }
    }

    #[test]
    fn test_button_lookup() {
        let coords = sample();
        assert_eq!(coords.button("shop_open").unwrap(), (1756, 187));
    }

    /// 缺按钮时要说清楚缺的是哪个、现有的有哪些
    #[test]
    fn test_missing_button_lists_what_exists() {
        let coords = sample();
        let message = format!("{}", coords.button("god_view").unwrap_err());

        assert!(message.contains("god_view"), "得说缺的是哪个：{}", message);
        assert!(message.contains("shop_open"), "得把现有的列出来：{}", message);
    }

    /// 窗口大小对不上要拦下来，别拿旧坐标去点
    #[test]
    fn test_client_size_mismatch_is_rejected() {
        let coords = sample();
        assert!(coords.check_client_size(1904, 857).is_ok());

        let err = coords.check_client_size(1280, 576).unwrap_err();
        let message = format!("{}", err);
        assert!(message.contains("1904x857"), "{}", message);
        assert!(message.contains("1280x576"), "{}", message);
    }

    /// 没记过 client_size 的老文件不该卡住
    #[test]
    fn test_unknown_client_size_passes() {
        let mut coords = sample();
        coords.client_size = (0, 0);
        assert!(coords.check_client_size(1920, 1080).is_ok());
    }
}
