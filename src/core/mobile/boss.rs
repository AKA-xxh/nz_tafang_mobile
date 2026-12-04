//! 靠 BOSS 名字判断这局打完没有
//!
//! 就一件事：**盯着画面上方那个名字，名字没了就是打完了**。
//! 和端游一个路子。
//!
//! 最后一波陷阱放完、BOSS 出场动画跳完、视角也摆好之后开始盯，
//! 盯到名字消失就收工进下一局。
//!
//! 暂时保留：现在对局结束改看左侧「1层/2层」按钮（见 `view.rs`），
//! 这套 BOSS 名判断没有调用方了。如果层按钮方案实测不好用，随时可以切回来。

#![allow(dead_code)]

use crate::capture::screen_capture::ScreenCapture;
use crate::error::AppResult;
use crate::utils::sleep::sleep_ms;

/// BOSS 名字显示在哪儿（客户区坐标）
///
/// 在画面上方、橙色血条的正上方一行。框得比字宽一些：
/// 不同 BOSS 名字长短不一样（「战斗天使」四个字，「铁鹰」两个字）。
const BOSS_NAME_REGION: (i32, i32, i32, i32) = (850, 95, 240, 60);

/// 多久看一眼
const POLL_INTERVAL_MS: u64 = 2000;

/// 连着几次看不到名字，才认定"真没了"
///
/// 认字偶尔会失手一次（对方特效糊住、字看不清之类），
/// 单次没看到就判"打完了"，会把还在打的局提前收掉。
/// 连看三眼都没有，基本可以确定是真没了。
const MISS_COUNT_TO_CONFIRM: u32 = 3;

/// 最多盯多久（秒）
///
/// 纯粹是保险：万一名字那块一直认不到（比如区域被改偏了），
/// 别无限等下去。正常一两分钟就打完。
const WATCH_TIMEOUT_SECS: u64 = 600;

/// BOSS 名字现在还在屏幕上吗
pub fn is_on_screen(capture: &ScreenCapture, boss_name: &str) -> AppResult<bool> {
    let (x, y, width, height) = BOSS_NAME_REGION;
    let region = capture.capture_region(x, y, width, height)?;

    let texts = crate::ocr::recognize_image_with(crate::ocr::OcrEngine::PaddleRec, &region)?;
    let joined: String = texts.iter().map(|t| t.text.clone()).collect();

    if find_boss(&joined, boss_name) {
        log::debug!("BOSS 名字那块认到: '{}'", joined);
        return Ok(true);
    }

    // 没认到就把"认到了什么"报出来。这一条用 info 不用 debug：
    // 界面上只看得到 info 及以上，用 debug 的话日志里就只有"BOSS 不在了"，
    // 分不清是"名字真没了"还是"这块地方认歪了"
    log::info!(
        "BOSS 名字那块认到的是「{}」，里面没有「{}」",
        joined.trim(),
        boss_name
    );
    Ok(false)
}

/// 盯着 BOSS 名字，直到它消失
///
/// 返回 true 表示名字消失了（这局打完了）；false 表示盯到超时它还在。
pub fn wait_until_gone(capture: &ScreenCapture, boss_name: &str) -> AppResult<bool> {
    log::info!("盯着 BOSS「{}」：名字没了就是这局打完", boss_name);

    // 先看一眼把"现在在不在"报出来。不然日志里只有最后那句"不在了"，
    // 分不清是"一直没看到"（那多半是没框准）还是"看着看着没了"（正常打完）
    if is_on_screen(capture, boss_name)? {
        log::info!("刚看了一眼：BOSS 在屏幕上");
    } else {
        log::info!("刚看了一眼：BOSS 没在屏幕上");
    }

    let mut missing = 0u32;
    let deadline = WATCH_TIMEOUT_SECS * 1000 / POLL_INTERVAL_MS;

    for _ in 1..=deadline {
        crate::config::checkpoint()?;

        if is_on_screen(capture, boss_name)? {
            missing = 0;
        } else {
            missing += 1;
            log::debug!("这一眼没看到 BOSS（{}/{}）", missing, MISS_COUNT_TO_CONFIRM);

            if missing >= MISS_COUNT_TO_CONFIRM {
                log::info!("连着 {} 次没看到 BOSS 名字，这局打完了", missing);
                return Ok(true);
            }
        }

        sleep_ms(POLL_INTERVAL_MS);
    }

    log::warn!(
        "盯了 {} 分钟 BOSS 名字都还在，不等了（名字那块是不是没框准？）",
        WATCH_TIMEOUT_SECS / 60
    );
    Ok(false)
}

/// 认出来的字里有没有 BOSS 名字
///
/// 单独拆出来是为了能写单测：认字偶尔会把「战斗天使」认成「战斗大f使」
/// 之类，这里定的是"松到什么程度算数"。
fn find_boss(text: &str, boss_name: &str) -> bool {
    if boss_name.is_empty() {
        return false;
    }

    if text.contains(boss_name) {
        return true;
    }

    // 名字太短就不给"认错一两个字"的余地：
    // 两字的名字对上一半只有一个字，等于凡带这个字的都算 BOSS，太松了
    // （「铁鹰」会被"铁甲"这种不相干的字骗到）。这种必须原样认出来。
    let wanted: Vec<char> = boss_name.chars().collect();
    if wanted.len() < 3 {
        return false;
    }

    // 较长的名字才按"对上一半以上"放宽
    let hit = wanted.iter().filter(|c| text.contains(**c)).count();
    hit * 2 >= wanted.len()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_exact_name_matches() {
        assert!(find_boss("战斗天使", "战斗天使"));
        assert!(find_boss("  战斗天使  x3", "战斗天使"));
    }

    /// 认错一两个字要能认出来
    #[test]
    fn test_one_wrong_char_still_matches() {
        assert!(find_boss("战斗大f使", "战斗天使"));
    }

    /// 完全不沾边的字不能被当成 BOSS
    ///
    /// 这条比"能不能认出来"更要紧：随便一行字被当成 BOSS，
    /// 结果就是"以为 BOSS 还在，一直等"，整局卡死。
    #[test]
    fn test_unrelated_text_is_not_boss() {
        assert!(!find_boss("波次1/1", "战斗天使"));
        assert!(!find_boss("准备完毕", "战斗天使"));
        assert!(!find_boss("", "战斗天使"));
    }

    /// 名字特别短的时候（两个字）要更严：必须原样认出来
    #[test]
    fn test_short_name_requires_exact_match() {
        assert!(find_boss("铁鹰", "铁鹰"));
        assert!(!find_boss("铁甲", "铁鹰"));
    }

    /// 没配名字就永远算"不在"
    #[test]
    fn test_empty_boss_name_never_matches() {
        assert!(!find_boss("战斗天使", ""));
    }
}
