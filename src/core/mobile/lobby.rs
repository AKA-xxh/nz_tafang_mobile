//! 手游的进游戏流程
//!
//! 端游的大厅导航要认地图卡片、选难度、处理各种弹窗，绕得很；
//! 手游简单得多：游戏停在"已经选好地图"的那个界面上，
//! 脚本点炼狱难度 → 点开始 → 点确认 → 按住画面跳过入场动画，
//! 剩下的就是等战斗加载。
//!
//! 也就是说：**手游这边要靠人先把地图选好**，脚本只管从选难度往后那一段。

use super::{shop, MobileUi};
use crate::capture::screen_capture::ScreenCapture;
use crate::error::{AppError, AppResult};
use std::thread;
use std::time::{Duration, Instant};

/// 点完按钮等界面反应的时间
const ACTION_WAIT_MS: u64 = 1200;

/// 关卡选择界面右上角写着「经典模式」的那块地方
///
/// 拿它当"到家了没有"的标志：这几个字只有关卡选择界面上有。
const CLASSIC_MODE_REGION: (i32, i32, i32, i32) = (1130, 125, 290, 75);

/// 单人挑战弹窗的标题位置
///
/// 误点「开始」会弹出这个确认框；认到「单人挑战」就点「取消」退出来。
const SINGLE_CHALLENGE_REGION: (i32, i32, i32, i32) = (850, 170, 300, 80);

/// 往回退的时候点哪儿
///
/// 就用「开始」按钮那个位置：结算画面上的"确认/继续"按钮也在这一带，
/// 一路点它就能退回关卡选择界面。和端游一个道理（那边是长按空格跳过）。
const RETURN_CLICK_BUTTON: &str = "start_button";

/// 往回退最多花多久（毫秒）
///
/// 两分钟还退不回去，多半是卡在某个没见过的界面上了（弹窗、掉线之类）。
/// 与其没头没脑地一直点下去，不如停下来报个错，让人来看一眼。
const RETURN_TIMEOUT_MS: u64 = 120_000;

/// 往回退的时候，每点这么多次在日志里报一句
///
/// 这一步是"一直点、边点边看"（见 `return_to_select`），
/// 不报的话界面上看不出它还在干活。
const RETURN_LOG_EVERY: u32 = 10;

/// 每次点完等多久
///
/// 结算页面的过场动画不快，间隔太短会点空（点下去页面还在动）。
///
/// 更关键的是：这个点击位置和关卡选择界面的「开始」按钮重合。
/// 页面刚切回关卡选择时，如果识别还没来得及看到「经典模式」，
/// 紧接着的这一下就会点中「开始」，把游戏重新开起来，
/// 那局就再也退不回关卡选择界面了。所以间隔放到 6 秒，
/// 让页面换完、动画停下再去看：看准了就直接收手，不会多点那一下。
const RETURN_CLICK_WAIT_MS: u64 = 6000;

/// 点完"确认开始"之后等多久才去按画面
///
/// 这一步的时长是实测出来的：确认之后要等两秒左右入场动画才出来，
/// 一确认就按是按在还没开始的画面上，什么用都没有。
const AFTER_CONFIRM_WAIT_MS: u64 = 2000;

/// 跳过入场动画时按住多久
///
/// 动画没放完就松手会跳不过去，按久一点没坏处。
const SKIP_ANIMATION_HOLD_MS: u64 = 3000;

/// 打完一局之后，退回关卡选择界面
///
/// 一局打完后画面会停在结算那儿，要点几下才回得去，中间还可能弹别的东西。
/// 所以是"点一下、看一眼、没到家接着点"，认到「经典模式」几个字就算到家。
///
/// 第一局进来的时候人已经把游戏停在这个界面上了，检查一下就过、什么都不用点。
/// **一直点，直到退回去为止**，不设次数上限。
///
/// 为什么不设上限：打完一局之后场上常常还剩一堆小怪要清，清完才出结算画面，
/// 中间还夹着战绩页、奖励页这些。要多少下、要多久，说不准——
/// 与其猜一个数（猜小了会误报"退不出去"，猜大了又不解决问题），
/// 不如一直点着，退回去了自己就停。
///
/// 卡住的风险由两件事兜着：每点 10 次在日志里报一句（看得见它在干活），
/// 以及用户随时可以点界面上的"停止"（`checkpoint` 会响应）。
pub fn return_to_select(ui: &MobileUi, capture: &ScreenCapture) -> AppResult<()> {
    // 一次截图同时判断：到家了没有、是不是误点了开始弹出单人挑战
    let mut state = read_return_state(capture)?;

    if state.0 {
        log::info!("已经在关卡选择界面（右上角认到「经典模式」）");
        return Ok(());
    }

    log::info!(
        "本局结束，往关卡选择界面退（最多试 {} 分钟）",
        RETURN_TIMEOUT_MS / 60_000
    );

    let started = Instant::now();
    let mut clicks = 0u32;

    loop {
        crate::config::checkpoint()?;

        if started.elapsed().as_millis() >= RETURN_TIMEOUT_MS as u128 {
            return Err(AppError::Timeout {
                operation: format!(
                    "从结算画面退回关卡选择界面（点了 {} 次，{} 分钟都没认到「经典模式」）",
                    clicks,
                    RETURN_TIMEOUT_MS / 60_000
                ),
                waited_ms: RETURN_TIMEOUT_MS,
            });
        }

        if state.1 {
            // 误点到了「开始」，弹出了单人挑战确认框。
            // 点取消退出来，不然会一直在这个框上点开始，永远认不到经典模式。
            log::warn!("误点到了开始，弹出了单人挑战，点取消退出来");
            ui.click("single_challenge_cancel")?;
            thread::sleep(Duration::from_millis(ACTION_WAIT_MS));
        } else {
            clicks += 1;
            ui.click(RETURN_CLICK_BUTTON)?;
            thread::sleep(Duration::from_millis(RETURN_CLICK_WAIT_MS));

            if clicks % RETURN_LOG_EVERY == 0 {
                log::info!("还在往后退（已经点了 {} 次）", clicks);
            }
        }

        state = read_return_state(capture)?;

        if state.0 {
            log::info!("回到关卡选择界面了（一共点了 {} 次）", clicks);
            return Ok(());
        }
    }
}

/// 现在是不是在关卡选择界面
///
/// 认右上角那行「经典模式」——这几个字只有这个界面有。
/// 认错一两个字也放行（对上三个字就算），不然稍微糊一点就永远"回不了家"。
fn crop_image(
    image: &image::RgbaImage,
    x: i32,
    y: i32,
    width: i32,
    height: i32,
) -> AppResult<image::RgbaImage> {
    if x < 0
        || y < 0
        || width <= 0
        || height <= 0
        || x + width > image.width() as i32
        || y + height > image.height() as i32
    {
        return Err(AppError::CaptureFailed {
            reason: format!("裁剪区域越界: ({},{}) {}x{}", x, y, width, height),
        });
    }

    Ok(image::imageops::crop_imm(
        image,
        x as u32,
        y as u32,
        width as u32,
        height as u32,
    )
    .to_image())
}

/// 看一眼现在的状态：是不是已经回到关卡选择界面、是不是误点了开始弹出单人挑战
///
/// 一次整屏截图裁两块分别认，避免为了两个判断截两次图。
fn read_return_state(capture: &ScreenCapture) -> AppResult<(bool, bool)> {
    let full = capture.capture_full_client()?;

    let (cx, cy, cw, ch) = CLASSIC_MODE_REGION;
    let classic = crop_image(&full, cx, cy, cw, ch)?;
    let texts = crate::ocr::recognize_image_with(crate::ocr::OcrEngine::PaddleRec, &classic)?;
    let joined: String = texts.iter().map(|t| t.text.clone()).collect();
    log::debug!("关卡选择界面标志那块认到: '{}'", joined);

    if is_classic_mode(&joined) {
        return Ok((true, false));
    }

    let (dx, dy, dw, dh) = SINGLE_CHALLENGE_REGION;
    let dialog_region = crop_image(&full, dx, dy, dw, dh)?;
    let dialog_texts = crate::ocr::recognize_image(&dialog_region)?;
    let dialog_joined: String = dialog_texts.iter().map(|t| t.text.clone()).collect();

    Ok((false, dialog_joined.contains("单人挑战")))
}

/// 认出来的字里有没有「经典模式」
fn is_classic_mode(text: &str) -> bool {
    const MARKER: &str = "经典模式";

    if text.contains(MARKER) {
        return true;
    }

    // 认错一两个字也认：对上一半以上（四个字里至少三个）就算
    let hit = MARKER.chars().filter(|c| text.contains(*c)).count();
    hit * 2 > MARKER.chars().count()
}

/// 关卡选择界面上，地图名那行字的位置
///
/// 点它进地图选择界面。不同地图的名字长短不一样，但都从这一带开始写，
/// 点这个位置就能进去。
/// 关卡选择界面左上角，"地图名 + 交换图标"那一行
///
/// 地图名长短不一样（空间站 3 个字，银河战舰 4 个字），交换图标会跟着往右挪，
/// 所以不能写死一个坐标，得先认字再算图标位置。
const MAP_NAME_REGION: (i32, i32, i32, i32) = (80, 130, 430, 100);

/// 图标在文字块右端再往里挪多少像素
const MAP_ICON_RIGHT_INSET: i32 = 10;

/// 兜底坐标：一个字都没认到时用
const MAP_NAME_BUTTON_FALLBACK: (i32, i32) = (307, 174);

/// 认一下当前关卡选择界面上选中的是哪个地图
///
/// 只读检查：原规则要求人先把手机停在目标地图，脚本不负责换图。
pub fn read_current_map_name(capture: &ScreenCapture) -> AppResult<Option<String>> {
    let (x, y, width, height) = MAP_NAME_REGION;
    let region = capture.capture_region(x, y, width, height)?;
    let texts = crate::ocr::recognize_image(&region)?;

    Ok(texts
        .iter()
        .filter(|t| t.width >= 100 && t.height >= 40)
        .max_by_key(|t| t.width)
        .map(|t| t.text.trim().to_string()))
}

/// 打开地图列表：先认左上角的地图名，再点它右边的交换图标
fn open_map_list(ui: &MobileUi, capture: &ScreenCapture) -> AppResult<()> {
    let (x, y, width, height) = MAP_NAME_REGION;
    let region = capture.capture_region(x, y, width, height)?;
    let texts = crate::ocr::recognize_image(&region)?;

    let best = texts
        .iter()
        .filter(|t| t.width >= 100 && t.height >= 40)
        .max_by_key(|t| t.width);

    let (click_x, click_y) = match best {
        Some(t) => {
            let cx = x + t.center_x + t.width / 2 - MAP_ICON_RIGHT_INSET;
            let cy = y + t.center_y;
            log::info!(
                "地图交换按钮：认到「{}」（{}x{}），点 ({}, {})",
                t.text,
                t.width,
                t.height,
                cx,
                cy
            );
            #[cfg(test)]
            eprintln!(
                "地图名块: text={:?} w={} h={} center=({},{}) -> click ({},{})",
                t.text, t.width, t.height, t.center_x, t.center_y, cx, cy
            );
            (cx, cy)
        }
        None => {
            log::warn!("地图名那块没认到字，用兜底坐标点交换按钮");
            MAP_NAME_BUTTON_FALLBACK
        }
    };

    ui.sim.click(click_x, click_y)?;
    thread::sleep(Duration::from_millis(ACTION_WAIT_MS));
    Ok(())
}

/// 地图选择界面里，认地图名的范围（卡片区）
///
/// 地图名印在每张卡片的左下角。这个框只圈到屏幕下沿——
/// 第二行卡片的名字被切在屏幕外了，得先翻滚才看得见（所以下面有翻页）。
const MAP_LIST_REGION: (i32, i32, i32, i32) = (400, 120, 1390, 730);

/// 地图列表最多往下翻几次
const MAP_PAGE_MAX: u32 = 4;

/// 地图列表翻页时从哪拖到哪
const MAP_PAGE_DRAG_FROM_Y: i32 = 780;
const MAP_PAGE_DRAG_TO_Y: i32 = 180;

/// 选完地图、界面切回来等多久
const MAP_SELECT_WAIT_MS: u64 = 1500;

/// 地图列表里"地图 / 训练场"这几个字的位置
///
/// 拿它当"列表真的打开了"的标志：关卡选择界面上没有这两个字。
const MAP_LIST_MARKER_REGION: (i32, i32, i32, i32) = (120, 110, 300, 220);

const MAP_LIST_OPEN_TRIES: u32 = 10;
const MAP_LIST_OPEN_POLL_MS: u64 = 400;

fn map_list_is_open(capture: &ScreenCapture) -> AppResult<bool> {
    let (x, y, width, height) = MAP_LIST_MARKER_REGION;
    let region = capture.capture_region(x, y, width, height)?;
    let texts = crate::ocr::recognize_image(&region)?;

    Ok(texts
        .iter()
        .any(|t| t.text.contains("地图") || t.text.contains("训练场")))
}

/// 等地图列表真正打开再往下走
///
/// 点完交换按钮之后画面要过一会儿才换过来，截图和识别本身也有延迟；
/// 不等就直接认字，会把关卡选择界面当成地图列表。
fn wait_map_list_open(capture: &ScreenCapture) -> AppResult<()> {
    for _ in 0..MAP_LIST_OPEN_TRIES {
        if map_list_is_open(capture)? {
            log::info!("地图列表已打开");
            thread::sleep(Duration::from_millis(300));
            return Ok(());
        }
        thread::sleep(Duration::from_millis(MAP_LIST_OPEN_POLL_MS));
    }

    Err(AppError::TemplateMatchFailed {
        target: "地图列表没有打开（交换按钮可能没点中，或者画面还没刷新）".to_string(),
    })
}

/// 换一张地图：进地图选择界面，认到目标地图就点它
///
/// 用在多地图模式上：上一局打的是这张、下一局要打另一张，中间得换。
pub fn switch_map(ui: &MobileUi, capture: &ScreenCapture, target: &str) -> AppResult<()> {
    log::info!("换地图：{}", target);

    // 1. 认地图名，点它右边的交换图标
    open_map_list(ui, capture)?;

    // 1.5 等列表真的打开（截图和识别有延迟）
    wait_map_list_open(capture)?;

    // 2. 在卡片列表里找目标地图
    pick_map_from_list(ui, capture, target)?;

    // 3. 等界面切回去
    thread::sleep(Duration::from_millis(MAP_SELECT_WAIT_MS));

    log::info!("地图已切到「{}」", target);
    Ok(())
}

/// 在地图列表里认目标地图，认到就点它；这一页没有就往下翻
///
/// 和商城找陷阱一个套路（都是"认字、点、找不到翻页"），
/// 连"认字认岔了怎么办"的判断都是共用的（`shop::locate`）。
fn pick_map_from_list(ui: &MobileUi, capture: &ScreenCapture, target: &str) -> AppResult<()> {
    for page in 0..=MAP_PAGE_MAX {
        let texts = read_map_list(capture)?;
        log::debug!(
            "第 {} 页认到: {:?}",
            page + 1,
            texts.iter().map(|(t, _, _)| t.as_str()).collect::<Vec<_>>()
        );

        if let Some((x, y)) = shop::locate(&texts, target) {
            log::info!("第 {} 页找到「{}」，点它", page + 1, target);
            ui.sim.click(x, y)?;
            return Ok(());
        }

        if page < MAP_PAGE_MAX {
            if !map_list_is_open(capture)? {
                return Err(AppError::TemplateMatchFailed {
                    target: format!("翻页时地图列表被关掉了，找不到「{}」", target),
                });
            }

            log::debug!("第 {} 页没有「{}」，往下翻", page + 1, target);
            ui.sim.drag_with_delay(
                950,
                MAP_PAGE_DRAG_FROM_Y,
                950,
                MAP_PAGE_DRAG_TO_Y,
                20,
                60,
            )?;
            thread::sleep(Duration::from_millis(ACTION_WAIT_MS));
        }
    }

    Err(AppError::TemplateMatchFailed {
        target: format!("地图列表里翻遍了也没找到「{}」", target),
    })
}

/// 把地图列表认一遍，得到"文字 + 它在客户区的哪个位置"
fn read_map_list(capture: &ScreenCapture) -> AppResult<Vec<(String, i32, i32)>> {
    let (x, y, width, height) = MAP_LIST_REGION;
    let region = capture.capture_region(x, y, width, height)?;

    // 用轻快那套：地图名是清楚的几个大字，不需要认得准那套的慢功夫
    let texts = crate::ocr::recognize_image(&region)?;

    Ok(texts
        .into_iter()
        .map(|t| (t.text, x + t.center_x, y + t.center_y))
        .collect())
}

/// 走完进游戏那段：选难度 → 开始 → 确认 → 跳过动画
///
/// 走完只是"请求进场"了，到底进没进得看波次认不认得出来，
/// 所以调用方后面还要等波次。
pub fn enter_game(ui: &MobileUi) -> AppResult<()> {
    log::info!("===== 进游戏 =====");

    log::debug!("选炼狱难度");
    ui.click("difficulty_hell")?;
    thread::sleep(Duration::from_millis(ACTION_WAIT_MS));

    log::debug!("点开始");
    ui.click("start_button")?;
    thread::sleep(Duration::from_millis(ACTION_WAIT_MS));

    log::debug!("点确认开始");
    ui.click("start_confirm")?;

    // 等入场动画起来。这一步的等待时间不能省，也不能短：
    // 确认之后要两秒左右动画才出来，抢在前面按是按了个空
    log::debug!("等入场动画出来（{}ms）", AFTER_CONFIRM_WAIT_MS);
    thread::sleep(Duration::from_millis(AFTER_CONFIRM_WAIT_MS));

    // 按住画面别动，把入场动画跳过去。
    // 按哪儿都行，取画面正中——那个位置一般压不着按钮，按下去不会误触。
    let (width, height) = ui.coords.client_size;
    let (center_x, center_y) = (width / 2, height / 2);
    log::debug!("按住画面中央 {}ms 跳过入场动画", SKIP_ANIMATION_HOLD_MS);
    ui.long_press_at(center_x, center_y, SKIP_ANIMATION_HOLD_MS)?;

    log::info!("进游戏的操作做完了，接下来等波次出现");
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_exact_marker_matches() {
        assert!(is_classic_mode("经典模式"));
        assert!(is_classic_mode("  经典模式 ⇌"));
    }

    /// 认错一两个字也得放行
    ///
    /// 这一条关系重大：认不出来就永远"回不了家"，
    /// 脚本会在结算画面上一直点，点到超时报错。
    #[test]
    fn test_one_wrong_char_still_counts() {
        assert!(is_classic_mode("经典摸式"));
    }

    /// 换地图用到的坐标得落在画面里
    ///
    /// 客户区是 1904x857。这几个数是照着截图量的，改的时候别手滑，
    /// 偏出去的话表现是"点了没反应"（点在画面外，游戏收不到）。
    #[test]
    fn test_map_coords_inside_window() {
        let (bx, by) = MAP_NAME_BUTTON_FALLBACK;
        assert!(
            bx > 0 && by > 0 && bx < 1904 && by < 857,
            "进地图选择界面那个兜底点跑到画面外了: ({}, {})",
            bx,
            by
        );

        let (x, y, width, height) = MAP_NAME_REGION;
        assert!(x >= 0 && y >= 0, "地图名识别框左上角在画面外");
        assert!(x + width <= 1904, "地图名识别框右边超出客户区");
        assert!(y + height <= 857, "地图名识别框下边超出客户区");

        let (x, y, width, height) = MAP_LIST_REGION;
        assert!(x >= 0 && y >= 0, "地图列表的框左上角在画面外");
        assert!(x + width <= 1904, "地图列表的框右边超出客户区");
        assert!(y + height <= 857, "地图列表的框下边超出客户区");

        assert!(
            MAP_PAGE_DRAG_FROM_Y <= 857 && MAP_PAGE_DRAG_TO_Y >= 0,
            "翻页拖动的起终点跑到画面外了"
        );
    }

    /// 完全不沾边的字不能被当成"到家了"
    ///
    /// 这个方向错了更麻烦：以为到家了、其实还在结算画面上，
    /// 接下来就会对着结算画面"选难度、点开始"，一路错到底。
    #[test]
    fn test_unrelated_text_is_not_the_marker() {
        assert!(!is_classic_mode(""));
        assert!(!is_classic_mode("塔防"));
        assert!(!is_classic_mode("开始"));
        assert!(!is_classic_mode("波次9/9"));
    }
}
