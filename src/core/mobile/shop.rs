//! 手游的陷阱商城
//!
//! 和端游的差别：
//! - 开商城点购物车（端游按 N）
//! - 陷阱在哪儿得认字找（端游也是认字，但商城长得不一样）
//! - 翻页靠**拖**（端游用滚轮；手游这边滚轮发过去游戏不认）
//! - 选中是**双击**卡片（端游点一次）
//! - 拆陷阱：双击右边那栏已装好的卡片，或点「一键拆除」，再点确认
//!
//! 商城一次只显示一个分类（地面/墙壁/屋顶），所以是按分类分批选的。

use super::MobileUi;
use crate::capture::screen_capture::ScreenCapture;
use crate::core::mobile::config::MobileTrapPick;
use crate::error::{AppError, AppResult};
use std::thread;
use std::time::Duration;

/// 商城打开、切分类之后等界面反应的时间
///
/// 这两个数管的是"操作完等界面反应过来"，**不是**识别用时间——
/// 实测认一次商城那一大块只要 0.25 秒，而选中一个陷阱要 1.2 秒，
/// 差的那 0.95 秒全是死等。所以这里收一收：够界面把动画走完就行。
const SHOP_OPEN_WAIT_MS: u64 = 700;
const CATEGORY_WAIT_MS: u64 = 400;

/// 商城内容区（客户区坐标）：陷阱卡片网格就在这一块里
const GRID_REGION: (i32, i32, i32, i32) = (210, 190, 1120, 640);

/// 认到陷阱名字之后，往下挪多少才是卡片正中
///
/// 名字印在卡片左上角，双击得点卡片身上，点名字那条太靠边。
const NAME_TO_CARD_OFFSET_Y: i32 = 90;

/// 翻页时从哪拖到哪（客户区坐标，往上拖 = 看下面还没显示出来的）
///
/// 距离 650（试过 800，翻过头了，正好一页多一点）。
const PAGE_DRAG_FROM_Y: i32 = 810;
const PAGE_DRAG_TO_Y: i32 = 160;

/// 翻页拖动的步数和每步间隔
///
/// 实测反馈是"滑不到底、而且太慢"，所以这一版是**又远又快**：
/// 距离翻倍到 800，同时把每一步跨得更大（40 像素）、间隔压到 60 毫秒，
/// 整趟从原来的 2 秒缩到 1.2 秒。
///
/// 注意这比拖地图快得多（那边是每步 16 像素、100 毫秒）。商城翻页就是要快，
/// 快滑在列表上本来就会滚得更远，正合需求。
const PAGE_DRAG_STEPS: u32 = 20;
const PAGE_DRAG_STEP_DELAY_MS: u64 = 60;
/// 最多往下翻几次。翻到底还找不着就是真没有，别一直翻。
const PAGE_MAX: u32 = 4;

/// 打开商城
pub fn open(ui: &MobileUi) -> AppResult<()> {
    log::info!("打开商城（点购物车）");
    ui.click("shop_open")?;
    thread::sleep(Duration::from_millis(SHOP_OPEN_WAIT_MS));
    Ok(())
}

/// 关掉商城（点左上角返回箭头）
pub fn close(ui: &MobileUi) -> AppResult<()> {
    log::info!("关掉商城");
    ui.click("shop_back")?;
    thread::sleep(Duration::from_millis(SHOP_OPEN_WAIT_MS));
    Ok(())
}

/// 切到某个分类
pub fn switch_category(ui: &MobileUi, category: &str) -> AppResult<()> {
    let button = match category {
        "地面" => "shop_cat_ground",
        "墙壁" => "shop_cat_wall",
        "屋顶" => "shop_cat_roof",
        other => {
            return Err(AppError::ConfigFormatError {
                field: "商城分类".to_string(),
                reason: format!(
                    "手游只量到「地面」「墙壁」「屋顶」三个分类，配置里写的是「{}」",
                    other
                ),
            })
        }
    };

    log::debug!("切到「{}」分类", category);
    ui.click(button)?;
    thread::sleep(Duration::from_millis(CATEGORY_WAIT_MS));
    Ok(())
}

/// 把配置里要的陷阱一个个选进陷阱栏
///
/// 商城是分分类的，所以按分类分批走：切到那一类 → 找 → 双击 → 找不到就往下翻。
/// 全部选完关掉商城。
pub fn select_traps(
    ui: &MobileUi,
    capture: &ScreenCapture,
    wanted: &[MobileTrapPick],
) -> AppResult<()> {
    if wanted.is_empty() {
        log::warn!("配置里没写要选哪些陷阱，跳过选陷阱这一步");
        return Ok(());
    }

    open(ui)?;

    let result = select_inside_shop(ui, capture, wanted);

    // 不管选得顺不顺，商城都要关掉：留着它开着，后面所有点击
    // 都会点在商城上，看起来像"脚本突然不认路了"
    let close_result = close(ui);

    result?;
    close_result?;
    Ok(())
}

/// 拆掉指定的几格陷阱，再把该重选的选上
///
/// 和端游一样只开一次商城：清空和重选都在这趟里做完再关。
/// 分成两次开的话，中间那次关门会让游戏那边把陷阱栏重置一次，
/// 清空的结果可能就白做了。
pub fn clear_and_select(
    ui: &MobileUi,
    capture: &ScreenCapture,
    clear_slots: &[u32],
    clear_all: bool,
    wanted: &[MobileTrapPick],
) -> AppResult<()> {
    if !clear_all && clear_slots.is_empty() && wanted.is_empty() {
        return Ok(());
    }

    // 手游这边"全清"和"拆掉某几格"是两个不同的按钮，走的不是一套
    if clear_all {
        log::info!("开商城：一键清空");
    } else {
        log::info!("开商城：拆掉第 {:?} 格", clear_slots);
    }

    open(ui)?;

    let mut result = if clear_all {
        clear_all_inside(ui)
    } else {
        let mut outcome = Ok(());
        for slot in clear_slots {
            if let Err(e) = clear_one(ui, *slot) {
                log::error!("拆第 {} 格陷阱失败: {}", slot, e);
                outcome = Err(e);
            }
        }
        outcome
    };

    if result.is_ok() && !wanted.is_empty() {
        result = select_inside_shop(ui, capture, wanted);
    }

    let close_result = close(ui);

    result?;
    close_result?;
    Ok(())
}

/// 在**已经开着的**商城里点"一键拆除"再点确认
fn clear_all_inside(ui: &MobileUi) -> AppResult<()> {
    log::debug!("点一键拆除");
    ui.click("clear_all")?;
    thread::sleep(Duration::from_millis(CATEGORY_WAIT_MS));

    log::debug!("点框里的确认");
    ui.click("confirm_ok")?;
    thread::sleep(Duration::from_millis(CATEGORY_WAIT_MS));

    Ok(())
}

/// 在**已经开着的**商城里选陷阱
///
/// 调用方负责开关商城——因为"开局选一次"和"中途清空后重选"都要用它，
/// 两种情况下商城的开关时机不一样。
fn select_inside_shop(
    ui: &MobileUi,
    capture: &ScreenCapture,
    wanted: &[MobileTrapPick],
) -> AppResult<()> {
    // 按分类分组，保持配置里的先后顺序（后面的陷阱会覆盖前面的栏位）
    let mut categories: Vec<&str> = Vec::new();
    for trap in wanted {
        if !categories.contains(&trap.category.as_str()) {
            categories.push(&trap.category);
        }
    }

    let mut failed: Vec<String> = Vec::new();

    for category in categories {
        switch_category(ui, category)?;

        let wanted_here: Vec<&MobileTrapPick> = wanted
            .iter()
            .filter(|t| t.category == category)
            .collect();

        let mut not_found = pick_from_pages(ui, capture, &wanted_here)?;

        if !not_found.is_empty() {
            log::error!("商城里翻遍了也没找到：{}", not_found.join("、"));
            failed.append(&mut not_found);
        }
    }

    if !failed.is_empty() {
        return Err(AppError::TemplateMatchFailed {
            target: format!("商城里找不到这些陷阱：{}", failed.join("、")),
        });
    }

    Ok(())
}

/// 拆掉某一格陷阱
///
/// 手游的拆法：在商店右侧那一栏里**双击**对应的陷阱卡片，
/// 弹出来的框里再点一下确认。端游是右键点一下商店里的图标。
fn clear_one(ui: &MobileUi, slot: u32) -> AppResult<()> {
    log::debug!("拆掉第 {} 格陷阱（双击右侧对应卡片）", slot);

    ui.double_click(&format!("clear_slot_{}", slot))?;
    thread::sleep(Duration::from_millis(CATEGORY_WAIT_MS));

    // 双击之后会弹一个框，框里再点一下才算数
    log::debug!("点框里的确认");
    ui.click("confirm_ok")?;
    thread::sleep(Duration::from_millis(CATEGORY_WAIT_MS));

    Ok(())
}

/// 在当前分类下把要的陷阱都选上，不够就往下翻页
///
/// **一页只认一次字**，认出来在这一堆里挨个匹配。
/// 原来是"每个陷阱各认一次"，同一页上要选 4 个就认 4 遍——
/// 换 PaddleOCR 之后认一次大块要 6 秒，光认字就半分钟，太亏了。
///
/// 返回没找到的那些陷阱的名字。
fn pick_from_pages(
    ui: &MobileUi,
    capture: &ScreenCapture,
    wanted: &[&MobileTrapPick],
) -> AppResult<Vec<String>> {
    let mut missing: Vec<&MobileTrapPick> = wanted.to_vec();

    for page in 0..=PAGE_MAX {
        if missing.is_empty() {
            break;
        }

        let texts = read_grid_texts(capture)?;

        let mut still_missing = Vec::new();
        for trap in &missing {
            match locate(&texts, &trap.name) {
                Some((x, y)) => {
                    // 名字印在卡片左上角，双击得点卡片身上
                    let click_y = y + NAME_TO_CARD_OFFSET_Y;
                    log::debug!(
                        "第 {} 页找到「{}」在 ({}, {})，卡片按 ({}, {}) 算",
                        page + 1,
                        trap.name,
                        x,
                        y,
                        x,
                        click_y
                    );

                    ui.sim.double_click(x, click_y)?;
                    thread::sleep(Duration::from_millis(CATEGORY_WAIT_MS));
                    log::info!("已选中「{}」（放进第 {} 格）", trap.name, trap.slot);
                }
                None => still_missing.push(*trap),
            }
        }
        missing = still_missing;

        if !missing.is_empty() && page < PAGE_MAX {
            log::debug!("这一页还差 {} 个，往下翻", missing.len());
            scroll_page(ui)?;
        }
    }

    Ok(missing.iter().map(|t| t.name.clone()).collect())
}

/// 把商城那一块认一遍，得到"文字 + 它在客户区的哪个位置"
fn read_grid_texts(capture: &ScreenCapture) -> AppResult<Vec<(String, i32, i32)>> {
    let (x, y, width, height) = GRID_REGION;
    let region = capture.capture_region(x, y, width, height)?;
    let texts = crate::ocr::recognize_image(&region)?;

    // 认出来的坐标是相对这一小块图的，加回去才是客户区坐标
    Ok(texts
        .into_iter()
        .map(|t| (t.text, x + t.center_x, y + t.center_y))
        .collect())
}

/// 在一堆认出来的文字里找某个名字
///
/// 商店找陷阱、切地图找地图名，两边都用它——都是"从认出来的一堆字里
/// 挑出想要的那个，挑不出来就说没有"。
pub(crate) fn locate(texts: &[(String, i32, i32)], name: &str) -> Option<(i32, i32)> {
    for (text, x, y) in texts {
        if text.contains(name) {
            return Some((*x, *y));
        }
    }

    // 认错一两个字时（"磁暴塔"→"磁暴培"），退一步找最像的
    if let Some((matched, x, y)) = closest_text(texts, name) {
        log::warn!("「{}」没认全，按最像的「{}」处理", name, matched);
        return Some((x, y));
    }

    None
}

/// 在认出来的一堆文字里挑最像目标名字的那条
///
/// 认字偶尔会错一两个字（"磁暴塔"认成"磁暴培"），完全相等就找不着了，
/// 所以退一步找"差得最少"的那条。
///
/// **但只容一个字**。以前是按"对上了几个字"来挑的，那个不看位置，
/// 出过事：要找「防空炮」（在下一页），把「战防炮」认成了它——
/// 两个名字都含"防""炮"两个字，可达标了，于是啪一下选了错的陷阱，
/// 而且不报错。
fn closest_text(texts: &[(String, i32, i32)], name: &str) -> Option<(String, i32, i32)> {
    let wanted: Vec<char> = name.chars().collect();
    let mut best: Option<(usize, String, i32, i32)> = None;

    for (text, x, y) in texts {
        let candidate: Vec<char> = text.chars().collect();

        // 长度差一个字以上就不用细比了，肯定不是"认错一两个字"那种情况
        if candidate.len() + 1 < wanted.len() || wanted.len() + 1 < candidate.len() {
            continue;
        }

        let distance = edit_distance(&wanted, &candidate);
        if distance > 1 {
            continue;
        }

        if best.as_ref().map_or(true, |b| distance < b.0) {
            best = Some((distance, text.clone(), *x, *y));
        }
    }

    best.map(|(_, text, x, y)| (text, x, y))
}

/// 两个名字差几个字（编辑距离）
///
/// 比"对上几个字"靠谱的地方在于它**看位置**：
/// 「防空炮」和「战防炮」虽然共用了两个字，但位置对不上，算下来差 2；
/// 而真正认错的那种（「磁暴塔」→「磁暴培」）只差 1。
fn edit_distance(a: &[char], b: &[char]) -> usize {
    // 一张表：prev[j] 是"a 的前 i 个字符"变成"b 的前 j 个字符"要几步
    let mut prev: Vec<usize> = (0..=b.len()).collect();
    let mut cur = vec![0usize; b.len() + 1];

    for i in 1..=a.len() {
        cur[0] = i;

        for j in 1..=b.len() {
            let replace = if a[i - 1] == b[j - 1] { 0 } else { 1 };
            cur[j] = (prev[j] + 1)          // 删掉 a 的这个字
                .min(cur[j - 1] + 1)        // 给 a 补一个 b 的字
                .min(prev[j - 1] + replace); // 把这个字换掉
        }

        std::mem::swap(&mut prev, &mut cur);
    }

    prev[b.len()]
}

/// 往下翻一页（在网格中间往上拖一把）
fn scroll_page(ui: &MobileUi) -> AppResult<()> {
    ui.sim.drag_with_delay(
        600,
        PAGE_DRAG_FROM_Y,
        600,
        PAGE_DRAG_TO_Y,
        PAGE_DRAG_STEPS,
        PAGE_DRAG_STEP_DELAY_MS,
    )?;
    thread::sleep(Duration::from_millis(CATEGORY_WAIT_MS));
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ocr(text: &str, x: i32, y: i32) -> (String, i32, i32) {
        (text.to_string(), x, y)
    }

    /// 认得八九不离十时能挑出来（认字偶尔错一两个字是常事）
    #[test]
    fn test_closest_text_tolerates_one_wrong_char() {
        let texts = vec![
            ocr("狂风陷阱", 100, 50),
            ocr("自修复磁暴培", 300, 80),
            ocr("净水大炮", 500, 50),
        ];

        let found = closest_text(&texts, "自修复磁暴塔").unwrap();
        assert_eq!(found.0, "自修复磁暴培");
        assert_eq!((found.1, found.2), (300, 80));
    }

    /// 差两个字就不是同一个东西了（真踩过）
    ///
    /// 日志里出现过：要找的「防空炮」在下一页，结果把「战防炮」当成了它——
    /// 两个名字共用"防""炮"两个字，按"对上几个字"来算就达标了，
    /// 于是选了个完全不相干的陷阱，还不报错。
    #[test]
    fn test_two_char_difference_is_not_a_match() {
        let texts = vec![ocr("战防炮", 100, 50)];
        assert!(closest_text(&texts, "防空炮").is_none());
    }

    /// 对不上两个字以上的，宁可说"没有"，也别乱点一张卡片
    #[test]
    fn test_closest_text_rejects_weak_matches() {
        let texts = vec![ocr("泡泡陷阱", 100, 50)];
        assert!(closest_text(&texts, "防空导弹").is_none());
    }

    /// 认漏一个字（少一位）也算"认错一两个字"，要能认出来
    #[test]
    fn test_missing_one_char_still_matches() {
        let texts = vec![ocr("防空", 100, 50)];
        assert_eq!(closest_text(&texts, "防空炮").map(|f| f.0), Some("防空".to_string()));
    }

    /// 一个都没认出来时不能瞎选
    #[test]
    fn test_closest_text_with_no_texts() {
        assert!(closest_text(&[], "防空导弹").is_none());
    }

    /// 名字一字不差时直接就能找到，不用走"最像的那个"那套
    #[test]
    fn test_locate_prefers_exact_match() {
        let texts = vec![
            ocr("自修复磁暴培", 300, 80),
            ocr("自修复磁暴塔", 700, 200),
        ];

        assert_eq!(locate(&texts, "自修复磁暴塔"), Some((700, 200)));
    }

    /// 完全找不到时要说"没有"，不能随便挑一个交差
    #[test]
    fn test_locate_returns_none_when_nothing_matches() {
        let texts = vec![ocr("狂风陷阱", 100, 50)];
        assert_eq!(locate(&texts, "防空导弹"), None);
    }
}
