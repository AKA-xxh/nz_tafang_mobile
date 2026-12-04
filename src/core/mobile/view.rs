//! 手游的视角初始化
//!
//! 端游这一步是：按 O 开上帝视角 → 滚轮把镜头拉到最高 → 按 1/2 切层。
//! 手游三步都变成点按钮：点那个圆按钮开上帝视角、点「1层」「2层」切层。
//!
//! 另外，「1层/2层」按钮也拿来判断对局有没有结束：按钮都没了，
//! 说明已经出结算画面了。见 [`wait_until_level_buttons_gone`]。
//!
//! **二指缩放暂时搁置**：QtScrcpy 客户端里没有捏合的实现，
//! 电脑的滚轮发过去是"滚动"事件，游戏不认。好在上帝视角下默认就是全景，
//! 先不缩也能干活；真需要缩再说。

use super::MobileUi;
use crate::capture::screen_capture::ScreenCapture;
use crate::error::AppResult;
use crate::utils::sleep::sleep_ms;
use std::thread;
use std::time::{Duration, Instant};

/// 点完按钮等界面反应的时间
const ACTION_WAIT_MS: u64 = 800;

/// 缩放时滚轮滚几次
///
/// 手游这边滚轮得滚好几次镜头才拉得动，10 次是按实际效果给的起步值，
/// 后面觉得不够高再往上加。
const ZOOM_SCROLL_TIMES: u32 = 10;

/// 每次滚轮之间隔多久
const ZOOM_SCROLL_INTERVAL_MS: u64 = 80;

/// 开上帝视角
///
/// 手游这个按钮是"开/关"一体的，点一下切换一次。
/// 所以**只在两种时候点**：开局进完场一次、跳完 BOSS 动画视角被重置后一次。
/// 多点的那些下会把视角切回去，成了普通视角。
pub fn enable_god_view(ui: &MobileUi) -> AppResult<()> {
    log::info!("开上帝视角（点投屏画面右上那个圆按钮）");
    ui.click("god_view")?;
    thread::sleep(Duration::from_millis(ACTION_WAIT_MS));
    Ok(())
}

/// 把镜头拉到最高（进上帝视角之后做一次）
///
/// 手游的缩放是这样解决的：在游戏里设置好映射，按 `~` 进"键盘鼠标映射模式"，
/// 这时候滚滚轮就等于双指缩放，滚完再按一次 `~` 退出。
///
/// **退出这一步不能省**：留在映射模式里的话，之后的点击拖动全都会走映射，
/// 表现是"点哪儿都不对"，很难查。所以就算滚轮那步失败了，也要退出来。
pub fn zoom_out(ui: &MobileUi) -> AppResult<()> {
    log::info!("把镜头拉高（按 ~ 进映射模式，滚轮 {} 次）", ZOOM_SCROLL_TIMES);

    ui.toggle_mapping_mode()?;

    let scroll_result = ui
        .sim
        .scroll_down(ZOOM_SCROLL_TIMES, ZOOM_SCROLL_INTERVAL_MS);

    // 先把映射模式退出来，再管滚轮有没有报错
    let exit = ui.toggle_mapping_mode();

    if let Err(e) = scroll_result {
        log::warn!("滚轮缩放出错: {}", e);
    }
    exit?;

    log::debug!("镜头拉高完成，已退出映射模式");
    Ok(())
}

/// 切到第几层
///
/// 0 表示这局不用切（地图只有一层），1 是一层、2 是二层。
pub fn switch_level(ui: &MobileUi, level: u32) -> AppResult<()> {
    let button = match level {
        0 => {
            log::debug!("这局不用切层");
            return Ok(());
        }
        1 => "level_1",
        2 => "level_2",
        other => {
            log::warn!("层数 {} 不认识（只认 0/1/2），跳过切层", other);
            return Ok(());
        }
    };

    log::info!("切到 {} 层", level);
    ui.click(button)?;
    thread::sleep(Duration::from_millis(ACTION_WAIT_MS));
    Ok(())
}

// ============================================================
// 用「1层/2层」按钮判断对局有没有结束
// ============================================================

/// 「1层」「2层」按钮所在的那一小块（客户区坐标）
///
/// 左边那一竖列只有这两个按钮，背景简单、字也大。
/// 实测 PaddleOCR 在 115×125 的小块上能把「1层」「2层」认到 0.999，
/// 所以拿它当"战斗界面还在不在"的标志：按钮都没了，说明已经出结算了。
///
/// 个别地图只有一层或只有二层，只有一个按钮，这里照样管用：
/// 只要求认出任意一个「层」字。
const LEVEL_BUTTONS_REGION: (i32, i32, i32, i32) = (100, 430, 115, 125);

/// 两次识别之间隔多久
const LEVEL_POLL_INTERVAL_MS: u64 = 1000;

/// 盯按钮最多盯多久（秒）
///
/// 纯保险：万一那块地方坐标偏了、一直认不到，别无限等下去。
const LEVEL_WATCH_TIMEOUT_SECS: u64 = 600;

/// 战斗界面左侧的「1层/2层」按钮还在不在
pub fn level_buttons_visible(capture: &ScreenCapture) -> AppResult<bool> {
    let (x, y, width, height) = LEVEL_BUTTONS_REGION;
    let region = capture.capture_region(x, y, width, height)?;

    // 「1层」「2层」是上下两行。只识别模型一次会把整块当成一行，
    // 有可能只读到其中一个；切成上下两半分别认，仍然只截一次图。
    let half = height / 2;
    let top = image::imageops::crop_imm(
        &region,
        0,
        0,
        width as u32,
        half as u32,
    )
    .to_image();
    let bottom = image::imageops::crop_imm(
        &region,
        0,
        half as u32,
        width as u32,
        (height - half) as u32,
    )
    .to_image();

    let mut joined = String::new();
    for crop in [top, bottom] {
        let texts =
            crate::ocr::recognize_image_with(crate::ocr::OcrEngine::PaddleRec, &crop)?;
        joined.extend(texts.iter().map(|t| t.text.clone()));
    }

    let visible = has_level_label(&joined);
    log::debug!(
        "层按钮那块认到「{}」，按钮在不在：{}",
        joined.trim(),
        visible
    );
    Ok(visible)
}

/// 认出来的字里有没有层按钮的「层」字
fn has_level_label(text: &str) -> bool {
    text.contains('层')
}

/// 盯着层按钮，直到它们消失
///
/// 返回 true 表示按钮消失了（这局打完了）；false 表示盯到超时它们还在。
pub fn wait_until_level_buttons_gone(capture: &ScreenCapture) -> AppResult<bool> {
    log::info!("盯着左侧「1层/2层」按钮：都没了就是这局打完了");

    let started = Instant::now();

    loop {
        crate::config::checkpoint()?;

        if started.elapsed().as_secs() >= LEVEL_WATCH_TIMEOUT_SECS {
            log::warn!(
                "盯了 {} 分钟层按钮都还在，不等了（按钮那块是不是没框准？）",
                LEVEL_WATCH_TIMEOUT_SECS / 60
            );
            return Ok(false);
        }

        // 识别本来就慢，不再连续确认：这一眼没看到就直接判定打完了。
        // 多确认两次要多等好几秒，这个时间纯属浪费。
        if !level_buttons_visible(capture)? {
            log::info!("层按钮没看到，这局打完了");
            return Ok(true);
        }

        sleep_ms(LEVEL_POLL_INTERVAL_MS);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_level_label_detection() {
        assert!(has_level_label("1层2层"));
        assert!(has_level_label("2层"));
        assert!(!has_level_label(""));
        assert!(!has_level_label("控制面板"));
    }
}
