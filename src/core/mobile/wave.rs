//! 手游的波次识别
//!
//! 端游得按 Tab 打开面板才看得见波次，手游省了这一步：
//! 左上角小地图下面一直写着「波次 1/1」，直接认那几个字。
//!
//! 认字这一步和端游共用（`crate::ocr`），但**抠数字的规则不一样**：
//! 端游那边波次可能出现在面板的不同位置、写法五花八门，所以解析得宽松；
//! 手游这一行格式固定是「波次 N/M」，可以卡得严一些——
//! 卡松了会把"9/9"认成"83/9"，然后以为到第 83 波了。

use crate::capture::screen_capture::ScreenCapture;
use crate::error::{AppError, AppResult};
use crate::utils::sleep::sleep_ms;
use image::RgbaImage;

/// 「波次 x/y」那一小块在客户区里的位置 (x, y, 宽, 高)
///
/// 挪到画面底部了——和水晶护盾那条进度条同一行，字印在蓝色横条上。
/// 之前在左上角，那儿背景是深浅不一的地图，认字认成过"83/9"；
/// 挪到这条颜色干净的横条上之后好认多了。
///
/// 按投屏窗口 1904x857 量的。窗口大小一变这个位置就不准了，
/// 所以 `UiCoords` 里记着量坐标时的客户区尺寸，对不上会先拦下来。
const WAVE_REGION: (i32, i32, i32, i32) = (1130, 800, 240, 56);

/// 等波次出现时，最多看多少眼
///
/// 每眼大约 0.5 秒，120 眼一分钟——正常进图早就该看到了。
const WAIT_MAX_ATTEMPTS: u32 = 120;

/// 两眼之间歇多久
const WAIT_INTERVAL_MS: u64 = 500;

/// 认之前要不要把那一小块放大
///
/// **实测下来 1 倍就够，别放大**：PaddleOCR 认原尺寸只要 0.38 秒、
/// 置信度满分；放大 3 倍变成 1.77 秒，一个字的精度都没多出来。
/// 留着这个数字是为了万一换了引擎或分辨率需要调，改这一个数就行。
const WAVE_ZOOM: u32 = 1;

/// 把图放大几倍
fn zoom(image: &RgbaImage, times: u32) -> RgbaImage {
    if times <= 1 {
        return image.clone();
    }

    let (width, height) = image.dimensions();
    image::imageops::resize(
        image,
        width * times,
        height * times,
        image::imageops::FilterType::Lanczos3,
    )
}

/// 看一眼波次那片地方，看到的东西分三种
///
/// **这三种必须分开对待**，混成"读到/没读到"两种会出大问题：
/// 游戏还在跑但这一眼没看清，和"已经回到大厅、那块地方空了"，
/// 是完全不同的两件事——前者该再看一眼，后者才该收工。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Reading {
    /// 看清楚了，是第几波
    Wave(u32),
    /// 字是看到了，但数字不对劲——多半认错了一两个字符
    Unclear,
    /// 那块地方压根没字，多半是已经回到大厅了
    Blank,
}

/// 看一眼波次
///
/// `max_wave` 是这张图的最后一波：认出来的数比它还大的话，
/// 一律归到 `Unclear`。认字偶尔会把"9/9"认成"83/9"，
/// 卡上这道闸门就不会把"第 9 波"当成"第 83 波"，
/// 进而误判成"已经打完最后一波了"。
pub fn read_once(capture: &ScreenCapture, max_wave: u32) -> AppResult<Reading> {
    let (x, y, width, height) = WAVE_REGION;
    let region = capture.capture_region(x, y, width, height)?;

    // 按需要放大（默认不放大，见 WAVE_ZOOM 的说明）
    let region = zoom(&region, WAVE_ZOOM);

    // 波次这种小字要用认得准那套：手游画面经过投屏压缩，
    // 轻快那套会把"9/9"认成"83/9"（真踩过），直接导致最后一波不执行。
    // 商城那边认的是一大片字，用轻快那套快得多，所以两边分开用。
    let texts =
        crate::ocr::recognize_image_with(crate::ocr::OcrEngine::Paddle, &region)?;
    let joined: String = texts.iter().map(|t| t.text.clone()).collect();

    if joined.trim().is_empty() {
        log::debug!("波次那块地方没认到字");
        return Ok(Reading::Blank);
    }

    log::debug!("波次那块地方认到: '{}'", joined);

    Ok(match parse_wave_text(&joined, max_wave) {
        Some(wave) => Reading::Wave(wave),
        None => Reading::Unclear,
    })
}

/// 从「波次 9/9」这种文本里抠出波次数
///
/// 两条路，先走正常那条：
///
/// 1. **斜杠还在**：按「N/M」拆，再校验"前面的不比后面大、不超最后一波"。
///    这道校验挡的是认错数字那种事（游戏显示"9/9"，认成"83/9"，
///    脚本以为到了第 83 波，直接判"超过最后一波"收工）。
///
/// 2. **斜杠没了或者被认成别的字**：这条更常见，实测把「波次 7/9」认成过
///    「波次719」（斜杠看成了 1），放大、提对比度都救不回来。
///    这种情况靠"格式固定"来反推——见 `parse_without_slash`。
fn parse_wave_text(text: &str, max_wave: u32) -> Option<u32> {
    // 斜杠还在：只认斜杠那种拆法。拆不出来（比如"83/9"）说明这行认歪了，
    // 那就不再瞎猜——猜错了会拿错波次的配置去放陷阱，比"这一眼没看清"严重得多。
    if text.contains('/') {
        return parse_with_slash(text, max_wave);
    }

    // 斜杠没了：只能靠"格式固定"反推
    let digits: String = text.chars().filter(|c| c.is_ascii_digit()).collect();
    if digits.is_empty() {
        return None;
    }

    parse_without_slash(&digits, max_wave)
}

/// 斜杠还在的时候，按「N/M」拆
fn parse_with_slash(text: &str, max_wave: u32) -> Option<u32> {
    let slash = text.find('/')?;

    let before: String = text[..slash]
        .chars()
        .filter(|c| c.is_ascii_digit())
        .collect();
    let after: String = text[slash + 1..]
        .chars()
        .filter(|c| c.is_ascii_digit())
        .collect();

    if before.is_empty() || after.is_empty() {
        return None;
    }

    let wave: u32 = before.parse().ok()?;
    let total: u32 = after.parse().ok()?;

    if wave == 0 || wave > total || wave > max_wave {
        log::warn!(
            "波次那行认成「{}」，但 {} 不像是第几波（总数认成 {}，这张图到第 {} 波），这次不算",
            text,
            wave,
            total,
            max_wave
        );
        return None;
    }

    Some(wave)
}

/// 斜杠没了或者被认成别的字时，靠"格式固定"反推
///
/// 手游这一行的长相是死的：`波次 N/M`，其中 **M 就是这张图的总波数**
/// （配置里的最后一波）。所以拿到一串数字就能试着拆：
/// 最后几位是总数（必须等于总波数），中间那位是斜杠（被认成什么都不要），
/// 前面剩下的就是当前波次。
///
/// 拿「波次719」和总波数 9 举例：末尾 1 位是总数「9」，前面那位「1」
/// 是斜杠变的，剩下「7」就是当前波次。
fn parse_without_slash(digits: &str, max_wave: u32) -> Option<u32> {
    let total_len = digits.len();
    let max_digits = digit_count(max_wave);

    // 总数有几位就用几位去试（认漏一位的情况也兜一下）
    for total_digits in 1..=max_digits {
        if total_len < total_digits + 1 {
            continue;
        }

        let total: u32 = match digits[total_len - total_digits..].parse() {
            Ok(v) => v,
            Err(_) => continue,
        };

        // 总数必须是这张图的总波数，否则这串数字多半不是波次那一行
        if total != max_wave {
            continue;
        }

        // 斜杠一般会占掉一位（认成 1、/ 之类），但也有整个丢掉的时候，两种都试
        for gap in [1usize, 0] {
            if total_len < total_digits + gap + 1 {
                continue;
            }

            let wave_part = &digits[..total_len - total_digits - gap];
            if wave_part.is_empty() {
                continue;
            }

            if let Ok(wave) = wave_part.parse::<u32>() {
                if wave >= 1 && wave <= max_wave {
                    log::debug!(
                        "波次那行认成「{}」（斜杠丢了），按格式推出是第 {} 波",
                        digits,
                        wave
                    );
                    return Some(wave);
                }
            }
        }
    }

    None
}

/// 一个数有几位（9 → 1，12 → 2）
fn digit_count(n: u32) -> usize {
    if n == 0 {
        return 1;
    }

    let mut count = 0;
    let mut rest = n;
    while rest > 0 {
        count += 1;
        rest /= 10;
    }
    count
}

/// 等到能看见波次为止（进图和换波次都靠它）
///
/// 一直读不出来会报错退出，不会无限转下去。
pub fn wait_until_visible(capture: &ScreenCapture, max_wave: u32) -> AppResult<u32> {
    for attempt in 1..=WAIT_MAX_ATTEMPTS {
        if let Reading::Wave(wave) = read_once(capture, max_wave)? {
            log::info!("读到波次 {}", wave);
            return Ok(wave);
        }

        // 不是每眼都报，否则日志会被刷满
        if attempt == 1 || attempt % 20 == 0 {
            log::info!(
                "还没读到波次，继续看着...（第 {}/{} 次）",
                attempt,
                WAIT_MAX_ATTEMPTS
            );
        }

        sleep_ms(WAIT_INTERVAL_MS);
    }

    Err(AppError::Timeout {
        operation: "等波次出现在左上角".to_string(),
        waited_ms: WAIT_MAX_ATTEMPTS as u64 * WAIT_INTERVAL_MS,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 波次区域得落在画面里，不能是负数或者超出客户区
    ///
    /// 这个位置是照着 1904x857 量出来的，改的时候别手滑。
    #[test]
    fn test_wave_region_inside_window() {
        let (x, y, width, height) = WAVE_REGION;

        assert!(x >= 0 && y >= 0, "左上角不能在画面外");
        assert!(x + width <= 1904, "右边超出了客户区");
        assert!(y + height <= 857, "下边超出了客户区");
    }

    /// 正常那句「波次 3/9」要能读出 3
    #[test]
    fn test_normal_wave_text() {
        assert_eq!(parse_wave_text("波次1/1", 9), Some(1));
        assert_eq!(parse_wave_text("波次 3/9", 9), Some(3));
        assert_eq!(parse_wave_text("波次9/9", 9), Some(9));
    }

    /// 认成"83/9"这种要挡住（真踩过的坑）
    ///
    /// 游戏显示"波次 9/9"，认字认成"83/9"。放过它的话，脚本会以为
    /// 到了第 83 波，直接判"超过最后一波"收工——最后一波就这么没了。
    /// 挡住它的依据是"波次不可能比总数大"。
    #[test]
    fn test_wave_bigger_than_total_is_rejected() {
        assert_eq!(parse_wave_text("波次83/9", 9), None);
        assert_eq!(parse_wave_text("83/9", 9), None);
    }

    /// 超过这张图最后一波的也要挡
    ///
    /// 光靠"波次 ≤ 总数"挡不住"9/9"被认成"9/99"这种，
    /// 所以再加一道：不能超过配置里的 final_wave。
    #[test]
    fn test_wave_beyond_final_wave_is_rejected() {
        assert_eq!(parse_wave_text("波次 12/99", 9), None);
    }

    /// 斜杠被认成别的字时，靠格式反推（真踩过的坑）
    ///
    /// 实测：「波次 7/9」认成「波次719」——斜杠被看成数字 1 了。
    /// 原来那条"必须有斜杠"的规则直接把这一波毙掉，表现就是"第 7 波永远认不出"。
    /// 现在按"末尾几位是总数、中间夹着的是斜杠"反推。
    #[test]
    fn test_slash_misread_as_digit() {
        assert_eq!(parse_wave_text("波次719", 9), Some(7));
        assert_eq!(parse_wave_text("波次919", 9), Some(9));
    }

    /// 斜杠整个丢了也要能推出来
    #[test]
    fn test_slash_dropped_entirely() {
        assert_eq!(parse_wave_text("波次79", 9), Some(7));
        assert_eq!(parse_wave_text("波次99", 9), Some(9));
    }

    /// 数字对不上总波数的，宁可说"没认出来"，也别瞎猜
    ///
    /// 这条守的是方向性错误：猜错了会拿错波次的配置去放陷阱，
    /// 比"这一眼没看清、下一眼再说"严重得多。
    #[test]
    fn test_numbers_not_matching_total_are_rejected() {
        // 总数认成 19，可这张图只有 9 波
        assert_eq!(parse_wave_text("波次7190", 9), None);
        // 一堆不相干的数字
        assert_eq!(parse_wave_text("12345", 9), None);
    }

    /// 什么都没有的时候不能硬编一个出来
    #[test]
    fn test_no_digits_at_all() {
        assert_eq!(parse_wave_text("", 9), None);
        assert_eq!(parse_wave_text("波次", 9), None);
        assert_eq!(parse_wave_text("波次/", 9), None);
    }

    /// 第 0 波不存在
    #[test]
    fn test_zero_wave_is_rejected() {
        assert_eq!(parse_wave_text("波次0/9", 9), None);
    }

    /// 真机上读一次波次
    ///
    /// 要手机连着 ADB、游戏停在塔防界面才能跑：
    /// `cargo test test_read_wave_on_real_device -- --ignored --nocapture`
    ///
    /// 主要是拿它校准 WAVE_REGION 那个框：框歪了这里就认不出数字。
    #[test]
    #[ignore = "需要游戏停在塔防界面"]
    fn test_read_wave_on_real_device() {
        use crate::capture::screen_capture::ScreenCapture;
        use crate::window::window_manager::WindowManager;

        let wm = WindowManager::virtual_mobile("381QYFD4225M8", 1904, 857);
        let sim = crate::input::create_adb_input(wm, 100).expect("连接 ADB");
        let source = sim.frame_source().expect("没有画面来源");
        let capture = ScreenCapture::from_frame_source(source, 1904, 857);

        let reading = read_once(&capture, 9).expect("截图或识别这一步出错了");
        println!("读数结果: {:?}", reading);

        assert!(
            matches!(reading, Reading::Wave(_)),
            "没认出波次（{:?}），要么 WAVE_REGION 那个框没框准，要么认字认岔了",
            reading
        );
    }
}
