//! 判断最后一波 BOSS 从左侧还是右侧出口出现
//!
//! 这张图的出口没有文字，只有出口上那个红色图标会亮：
//! 左出的时候左边亮，右出的时候右边亮，另一侧保持暗色。
//! 所以做法很直接——把红色像素质检出来，看红色色块落在画面哪一半。
//!
//! 为什么不用模板匹配：图标本身很小，而且会跟着镜头缩放/平移；
//! 红色是它最稳定的特征。截图里同一帧只有一个红色色块，另一侧不会误报。
//!
//! 检测放在准备阶段做，画面里还没有战斗特效，红色干扰最少。

use std::thread;
use std::time::Duration;

use crate::capture::screen_capture::ScreenCapture;
use crate::core::mobile::config::{BossSide, BossSideConfig, BossSideFallback};
use crate::error::{AppError, AppResult};
use image::RgbaImage;

/// 连续采样并判断 BOSS 出口
///
/// 允许配置强制指定一边（测试用），这时不截图、不检测。
pub fn detect(capture: &ScreenCapture, cfg: &BossSideConfig) -> AppResult<BossSide> {
    if let Some(side) = cfg.force_side {
        log::warn!("BOSS 出口被配置强制指定为：{}", side.name());
        return Ok(side);
    }

    if !cfg.enabled {
        return Err(AppError::ConfigFormatError {
            field: "boss_side.enabled".to_string(),
            reason: "这一波配置了左右两套方案，但出口检测没有开启".to_string(),
        });
    }

    let samples = cfg.samples.max(1);
    let mut best_left = 0u32;
    let mut best_right = 0u32;

    for i in 0..samples {
        let image = capture.capture_full_client()?;
        let (left, right) = score_image(&image, cfg);
        log::debug!(
            "BOSS 出口采样 {}/{}：左侧红色 {}，右侧红色 {}",
            i + 1,
            samples,
            left,
            right
        );
        best_left = best_left.max(left);
        best_right = best_right.max(right);

        if i + 1 < samples {
            thread::sleep(Duration::from_millis(cfg.interval_ms));
        }
    }

    decide(best_left, best_right, cfg)
}

/// 统计一张图里左半/右半的红色色块面积
///
/// 只统计满足面积和长宽比要求的连通块，避免把红色血条、
/// 红色伤害数字这类细长东西算进去。
fn score_image(image: &RgbaImage, cfg: &BossSideConfig) -> (u32, u32) {
    let width = image.width() as usize;
    let height = image.height() as usize;
    let raw = image.as_raw();
    let max_y = ((height as f32 * cfg.search_y_ratio) as usize).clamp(1, height);

    let mut visited = vec![false; width * height];
    let mut stack: Vec<usize> = Vec::new();
    let mut left = 0u32;
    let mut right = 0u32;

    for y in 0..max_y {
        for x in 0..width {
            let index = y * width + x;
            if visited[index] || !is_red(raw, index) {
                continue;
            }

            // 从一个红色像素向外扩，找完整色块
            stack.clear();
            stack.push(index);
            visited[index] = true;

            let mut area = 0u32;
            let mut min_x = x;
            let mut max_x = x;
            let mut min_y = y;
            let mut max_y_pixel = y;

            while let Some(current) = stack.pop() {
                let cy = current / width;
                let cx = current % width;
                area += 1;
                min_x = min_x.min(cx);
                max_x = max_x.max(cx);
                min_y = min_y.min(cy);
                max_y_pixel = max_y_pixel.max(cy);

                let mut check = |nx: usize, ny: usize, stack: &mut Vec<usize>| {
                    if ny >= max_y {
                        return;
                    }
                    let next = ny * width + nx;
                    if !visited[next] && is_red(raw, next) {
                        visited[next] = true;
                        stack.push(next);
                    }
                };

                if cx > 0 {
                    check(cx - 1, cy, &mut stack);
                }
                if cx + 1 < width {
                    check(cx + 1, cy, &mut stack);
                }
                if cy > 0 {
                    check(cx, cy - 1, &mut stack);
                }
                // 下边不越过搜索区，这里用 cy+1 < max_y 判断
                if cy + 1 < max_y {
                    check(cx, cy + 1, &mut stack);
                }
            }

            let box_w = (max_x - min_x + 1) as f32;
            let box_h = (max_y_pixel - min_y + 1) as f32;
            let aspect = box_w / box_h.max(1.0);
            if area < cfg.min_area
                || area > cfg.max_area
                || aspect < cfg.min_aspect
                || aspect > cfg.max_aspect
            {
                continue;
            }

            let center_x = (min_x + max_x) / 2;
            if center_x < width / 2 {
                left += area;
            } else {
                right += area;
            }
        }
    }

    (left, right)
}

/// 红色判定：亮红、红明显压过绿蓝
///
/// 用 RGB 判断而不是 HSV，省一次整图转换；截图里出口图标是纯红色，
/// 暗色的另一侧出口不会被算进来。
fn is_red(raw: &[u8], pixel_index: usize) -> bool {
    let offset = pixel_index * 4;
    if offset + 2 >= raw.len() {
        return false;
    }
    let r = raw[offset] as i32;
    let g = raw[offset + 1] as i32;
    let b = raw[offset + 2] as i32;
    r >= 120 && r > g + 50 && r > b + 50 && g < 150 && b < 150
}

/// 根据左右两侧的红色面积做最终判断
fn decide(left: u32, right: u32, cfg: &BossSideConfig) -> AppResult<BossSide> {
    let chosen = if left > right {
        Some((BossSide::Left, left, right))
    } else if right > left {
        Some((BossSide::Right, right, left))
    } else {
        None
    };

    if let Some((side, win, lose)) = chosen {
        let clear_winner =
            lose == 0 || (win as f32) >= (lose as f32) * cfg.win_margin.max(1.0);

        if clear_winner {
            log::info!(
                "BOSS 出口判定：{}侧（左侧红色 {}，右侧红色 {}）",
                side.name(),
                left,
                right
            );
            return Ok(side);
        }
    }

    log::warn!("BOSS 出口检测不确定：左侧红色 {}，右侧红色 {}", left, right);

    match cfg.fallback {
        BossSideFallback::Stop => Err(AppError::TemplateMatchFailed {
            target: format!(
                "BOSS 出口红色图标（左侧 {}，右侧 {}，两侧差距不够）",
                left, right
            ),
        }),
        BossSideFallback::Left => {
            log::warn!("按配置的兜底策略，强制走左侧方案");
            Ok(BossSide::Left)
        }
        BossSideFallback::Right => {
            log::warn!("按配置的兜底策略，强制走右侧方案");
            Ok(BossSide::Right)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use image::Rgba;

    fn config() -> BossSideConfig {
        BossSideConfig {
            enabled: true,
            samples: 1,
            interval_ms: 0,
            min_area: 300,
            max_area: 4000,
            min_aspect: 0.5,
            max_aspect: 2.0,
            search_y_ratio: 0.7,
            win_margin: 1.5,
            fallback: BossSideFallback::Stop,
            force_side: None,
        }
    }

    fn image_with_rect(x: u32, y: u32, size: u32) -> RgbaImage {
        let mut image = RgbaImage::new(1904, 857);
        for py in y..y + size {
            for px in x..x + size {
                image.put_pixel(px, py, Rgba([220, 30, 30, 255]));
            }
        }
        image
    }

    #[test]
    fn test_detect_left_side() {
        let image = image_with_rect(600, 120, 32);
        let cfg = config();
        let (left, right) = score_image(&image, &cfg);
        assert!(left >= 300);
        assert_eq!(right, 0);
        assert_eq!(decide(left, right, &cfg).unwrap(), BossSide::Left);
    }

    #[test]
    fn test_detect_right_side() {
        let image = image_with_rect(1490, 180, 26);
        let cfg = config();
        let (left, right) = score_image(&image, &cfg);
        assert_eq!(left, 0);
        assert!(right >= 300);
        assert_eq!(decide(left, right, &cfg).unwrap(), BossSide::Right);
    }

    #[test]
    fn test_no_red_falls_back_to_stop() {
        let image = RgbaImage::new(1904, 857);
        let cfg = config();
        let (left, right) = score_image(&image, &cfg);
        assert_eq!((left, right), (0, 0));
        assert!(decide(left, right, &cfg).is_err());
    }

    #[test]
    fn test_both_sides_close_is_ambiguous() {
        let cfg = config();
        assert!(decide(900, 800, &cfg).is_err());
        assert_eq!(decide(900, 100, &cfg).unwrap(), BossSide::Left);
    }
}
