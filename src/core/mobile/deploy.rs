//! 手游的放置陷阱
//!
//! 一个位置要放陷阱，做三件事：
//! 1. 把地图拖成它要的样子（有些位置得先滚下去才看得见）
//! 2. 点陷阱栏第几格，把那个陷阱拿在手上
//! 3. 点地图上的位置，放下去
//!
//! 坐标有两套，别搞混：
//! - **地图坐标**：相对整张地图的左上角，配置里记的是它，滚不滚都不变
//! - **客户区坐标**：相对投屏画面左上角，是脚本真正点的地方
//!
//! 两者的关系就一句：`客户区纵坐标 = 地图纵坐标 - 已经滚下去的距离`。

use super::{boss_side, shop, view, MobileUi};
use crate::capture::screen_capture::ScreenCapture;
use crate::core::mobile::config::{
    BossSide, MobileBuilding, MobileDeployLoop, MobileDismantle, MobileMapConfig, MobilePoint,
    MobileUpgrade, MobileWave, ScrollStep,
};
use crate::error::{AppError, AppResult};
use crate::utils::sleep::sleep_ms;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::thread;
use std::time::Duration;

/// 放一个陷阱之前等一会儿（让上一步的动画走完）
const PLACE_WAIT_MS: u64 = 600;

/// 切换出怪入口时，两下点击之间隔多久
const ENTRANCE_WAIT_MS: u64 = 500;

/// 切入口的第二下往右挪多少像素
///
/// 必须挪开一点：点在同一个地方等于原地点两次，游戏不认成"往右拨"。
const ENTRANCE_SHIFT_X: i32 = 150;

/// 点完建筑之后等多久，让它左下角的红锤子冒出来
const DISMANTLE_SELECT_WAIT_MS: u64 = 800;

/// 拆除按钮（红锤子）在建筑左下方多远
///
/// 量出来的：建筑在 (1300, 540) 的时候，红锤子在 (1230, 610)，
/// 也就是横竖各差 70 像素、方向是左下。
/// 这个偏移跟建筑本身大小有关，看起来是固定的，所以不用每个位置都量。
const DISMANTLE_BUTTON_OFFSET: (i32, i32) = (-70, 70);

/// 升级时长按陷阱卡片多久
///
/// 和端游按住数字键的 1500ms 保持一致——手游这边按住的时间短了
/// 游戏会当成普通点击，只有选中、没有升级。
const UPGRADE_HOLD_MS: u64 = 1500;

/// 升一次之后歇多久
const UPGRADE_WAIT_MS: u64 = 1200;

/// 跳 BOSS 入场动画之前等多久（等动画起来）
///
/// 5 秒是按实际效果给的：2 秒那版动画还没起来，按下去没反应。
const BOSS_ANIM_WAIT_MS: u64 = 5000;

/// 跳 BOSS 入场动画时按住多久
const BOSS_ANIM_HOLD_MS: u64 = 3000;

/// 长按跳完动画之后，等多久再重摆视角
///
/// 这段时间是留给"动画收尾 + 游戏把视角重置完"的。急着去点上帝视角按钮的话，
/// 那一下会落在还在变的画面上——点了也白点，而且**不会报错**，
/// 后面所有按记录坐标做的操作就全歪了，查起来很费劲。
const BOSS_ANIM_SETTLE_MS: u64 = 2500;

/// 重摆视角时，每个动作之间歇多久
///
/// 视角切换、镜头拉高都是带动画的，点完立刻做下一步会赶上动画没放完。
const VIEW_SETTLE_MS: u64 = 1200;

/// 拖一次地图大概滚下去多少像素
///
/// **只用来在日志里报一句"滚到哪儿了"，不参与坐标计算**——
/// 录下来的坐标就是画面上的位置，直接点，不拿这个数去反推。
/// 真要反推的话，这个数差一点，越到后面的位置偏得越多。
const SCROLL_PER_DRAG: i32 = 180;

/// 上下拖动走中间这条竖线
const DRAG_VERTICAL_X: i32 = 950;

/// 上下拖动：一整段的起终点（客户区坐标）
///
/// 距离 325，是端游 650 的一半。
/// **这几个数必须和量坐标的工具（`tools/map_coord_recorder.py` 的 `drag_area`）
/// 一模一样**：录的时候拖多远，跑的时候就得拖多远，画面才回得到同一个状态。
const DRAG_VERTICAL_FULL_FROM: i32 = 595;
const DRAG_VERTICAL_FULL_TO: i32 = 270;

/// 上下拖动：半段的终点
///
/// 有时候一整段滚过头，想放的位置反而跑到屏幕外去了（滚过去了就看不见）。
/// 半段是给这种"就差一点"的情况用的。
const DRAG_VERTICAL_HALF_TO: i32 = 432;

/// 左右拖动：起终点
///
/// 横着在画面中间拖，纵向取中间那条线，两边都躲开 UI。
const DRAG_HORIZONTAL_LEFT: i32 = 620;
const DRAG_HORIZONTAL_RIGHT: i32 = 945;

/// 左右拖动走中间这条横线
const DRAG_HORIZONTAL_Y: i32 = 430;

/// 一次拖动分成几小步
const DRAG_STEPS: u32 = 20;

/// 每走一小步歇多久（毫秒）
///
/// 这个数管的是"手指滑得多快"，而**滑多快直接决定地图滚多远**：
/// 滑得急，游戏把它当成一次甩动，同样的距离能滚出好几倍。
/// 所以它比起点终点还重要，必须和量坐标的工具一致——工具那边是
/// 0.1 秒一步，端游那套也是 100。
const DRAG_STEP_DELAY_MS: u64 = 100;

/// 安放相关的等待，按界面上那个「安放速度」缩放
///
/// 界面上那个滑条管的就是这些停顿：安放、升级、拆除、切入口之间的间隔。
/// 1.0 是原速，2.0 把等待砍一半（快一倍），0.5 翻倍。
///
/// **不包括等动画的那几个**（跳 BOSS 动画、重摆视角）：那些是等游戏把动画
/// 放完，缩短了会在动画没结束时就去点下一步，点了也白点。
fn place_sleep(ms: u64) {
    thread::sleep(Duration::from_millis(crate::config::scale_place_ms(ms)));
}

/// 这一波末尾要不要统一点一下"跳过准备"
///
/// 波里的建筑只要有一个标了 `finish`（放完它当场就点过了），末尾这次就别点了——
/// 同一件事做两遍，多出来的那一下可能按到别的东西上。
fn needs_wave_end_skip(wave: &MobileWave) -> bool {
    !wave.buildings.iter().any(|b| b.finish)
}

/// 这一波是不是"既不用放也不用拆"
///
/// 这种波次（常见于只有升级的那种）准备阶段没活干，直接跳过去、
/// 别干等倒计时走完。
///
/// 配置里 `buildings` / `dismantles` 本来就是可选的，不写等于空，
/// 所以"字段都没写"也算在内。
fn has_nothing_to_place(wave: &MobileWave) -> bool {
    wave.buildings.is_empty() && wave.dismantles.is_empty()
}

/// 从本波已有的陷阱格里挑一个不是 `target` 的
///
/// 升级后重选陷阱要用它：先点另一张卡，把选中状态确定地移走，
/// 再点回目标卡。只有一个陷阱格时返回 None，调用方会退回到 1/2 格。
fn alternate_trap_slot(slots: &[u32], target: u32) -> Option<u32> {
    slots.iter().copied().find(|slot| *slot != target)
}

/// 如果这一波配了左右两套方案，先判断 BOSS 出口，再选出实际要执行的那一套
///
/// 检测失败时按配置的兜底策略处理；默认是直接报错停下，不赌方向。
fn resolve_variant(
    wave: &MobileWave,
    config: &MobileMapConfig,
    capture: &ScreenCapture,
) -> AppResult<Option<MobileWave>> {
    let Some(variants) = &wave.variants else {
        return Ok(None);
    };

    let side_config = config.boss_side.as_ref().ok_or_else(|| {
        AppError::ConfigFormatError {
            field: format!("{} 第 {} 波", config.map_name, wave.wave),
            reason: "配置了左右两套方案，但地图根部没有写 boss_side".to_string(),
        }
    })?;

    let side = boss_side::detect(capture, side_config)?;
    let plan = match side {
        BossSide::Left => &variants.left,
        BossSide::Right => &variants.right,
    };

    if let Some(value) = plan.wave {
        if value != wave.wave {
            return Err(AppError::ConfigFormatError {
                field: format!("{} 第 {} 波的 {} 方案", config.map_name, wave.wave, side.name()),
                reason: format!("这里写的是第 {} 波，和外层对不上", value),
            });
        }
    }

    let mut effective = wave.clone();
    effective.apply_variant(plan);
    log::info!(
        "第 {} 波：BOSS 从{}侧出口出现，使用{}侧方案",
        wave.wave,
        side.name(),
        side.name()
    );
    Ok(Some(effective))
}

/// 放置器：一局里一直用它，因为它记着"地图现在滚到哪儿了"
pub struct Deployer {
    ui: MobileUi,
    capture: ScreenCapture,
    /// 地图已经滚下去多少像素（起点是 0）
    scroll: i32,
    /// 手里正拿着第几格陷阱
    ///
    /// 拿上手的就不用再点一次陷阱栏：连续放同一种陷阱时反复点，
    /// 既白费时间，那多余的一下还可能落在别的东西上。
    /// 端游也是这个道理（同一个陷阱不重复按数字键）。
    held_slot: Option<u32>,
    /// 这一波刚升级过哪一格
    ///
    /// 升级长按之后，游戏会不会把那张卡保持选中，和长按次数、当前状态都有关系。
    /// 不能在这里猜：猜错就会多点一下，把选中状态又关掉。
    /// 真要放这一格时，用「先点另一张卡、再点回来」强制选中。
    upgraded_slot: Option<u32>,
    /// 本波配置里实际存在的陷阱格（1~4），给上面的重新选中用
    trap_slots: Vec<u32>,
}

impl Deployer {
    /// 新的一局从头开始
    pub fn new(ui: MobileUi, capture: ScreenCapture) -> Self {
        Deployer {
            ui,
            capture,
            scroll: 0,
            held_slot: None,
            upgraded_slot: None,
            trap_slots: Vec::new(),
        }
    }

    /// 执行一波，顺序和端游那份一模一样
    ///
    /// ```text
    ///   切上下层 → 切出怪入口 → 清空并重选陷阱 → 升级 → 放建筑
    ///      → 跳过准备倒计时 → 跳 BOSS 入场动画（并重摆视角）
    /// ```
    ///
    /// 端游每一步是按键，手游是点坐标，但**先后顺序不能变**：
    /// 比如升级必须排在放置前面（升的是上一波留下的塔），
    /// 清空必须在放置前面（不然刚放的就被清掉了）。
    pub fn run_wave(&mut self, wave: &MobileWave, config: &MobileMapConfig) -> AppResult<()> {
        // 1. 切上下层、切出怪入口先用基础波次的公共设置
        //
        // 出口图标可能只在某一层可见，所以要先切到正确的层再检测；
        // 否则第九波开始时还停在第 6 波切过去的二层，检测会找不到图标。
        let base_level = wave.switch_level;
        let base_entrance = wave.switch_entrance;
        if let Some(level) = base_level {
            view::switch_level(&self.ui, level)?;
        }
        if let Some(entrance) = &base_entrance {
            self.switch_entrance(entrance)?;
        }

        // 2. 最后一波左右出口二选一：判断 BOSS 从哪边出来，再套用对应方案。
        //    检测失败就整波停下，不能猜。
        let resolved = resolve_variant(wave, config, &self.capture)?;
        let wave = resolved.as_ref().unwrap_or(wave);

        // 左右方案如果覆盖了切层/切入口，这里补做一次
        if wave.switch_level != base_level {
            if let Some(level) = wave.switch_level {
                view::switch_level(&self.ui, level)?;
            }
        }
        if wave.switch_entrance != base_entrance {
            if let Some(entrance) = &wave.switch_entrance {
                self.switch_entrance(entrance)?;
            }
        }

        log::info!(
            "===== 第 {} 波：{} 个建筑、{} 个升级、清空 {} 格 =====",
            wave.wave,
            wave.buildings.len(),
            wave.upgrades.len(),
            wave.clear_traps.len()
        );

        // 本波陷阱栏里实际有哪些卡，升级后重新选中时要用。
        // 每一波重新取一次：多地图/换配置之后不能沿用上一波的列表。
        self.trap_slots = config.traps.iter().map(|t| t.slot).collect();
        self.trap_slots.sort_unstable();
        self.trap_slots.dedup();
        self.upgraded_slot = None;

        // 3. 清空陷阱并重选
        if wave.clear_all || !wave.clear_traps.is_empty() || !wave.select_traps.is_empty() {
            shop::clear_and_select(
                &self.ui,
                &self.capture,
                &wave.clear_traps,
                wave.clear_all,
                &wave.select_traps,
            )?;

            // 拆过的格子现在是空的，手里原来拿的那个也就不算数了
            self.held_slot = None;
        }

        // 4. 拆掉不要的建筑（排在升级前面：先清地方，再升本波要留的）
        for item in &wave.dismantles {
            self.dismantle(item)?;
        }

        // 5. 这一波要是既不用放也不用拆，准备阶段就没活干——
        //    直接跳过它，别干等倒计时走完（白等一场）。
        //    注意跳过早不代表这波没事了：升级还得做，见下一步。
        let nothing_to_place = has_nothing_to_place(wave);
        if nothing_to_place {
            log::debug!("这一波不用放也不用拆，准备阶段直接跳过");
            self.skip_ready()?;
        }

        // 6. 升级（排在放置前面：升的是上一波留下的塔）
        //
        // 这一步**排在跳过准备之后也不受影响**：升级是长按陷阱栏的卡片，
        // 准备阶段跳过了照样能做
        for upgrade in &wave.upgrades {
            self.upgrade(upgrade)?;
        }

        // 7. 放建筑
        for (index, building) in wave.buildings.iter().enumerate() {
            log::debug!(
                "第 {} 波 {}/{}：第 {} 格陷阱 → ({}, {})",
                wave.wave,
                index + 1,
                wave.buildings.len(),
                building.slot,
                building.map_x,
                building.map_y
            );

            self.place(building)?;
        }

        // 8. 跳过准备阶段的倒计时
        //
        // 不点的话就得干等倒计时走完，所以默认每波放完点一下
        // （和端游"每波按 G"对齐）。
        //
        // 两种情况下不用再点：
        // - 前面第 5 步已经跳过了（这一波没活干）
        // - 这一波里有建筑标了 finish（放完它当场就点过了）
        if nothing_to_place {
            // 早跳过了，这儿不用再来一下
        } else if needs_wave_end_skip(wave) {
            self.skip_ready()?;
        } else {
            log::debug!("这一波有建筑标了「放完跳过准备」，这儿就不重复点了");
        }

        // 8. 跳 BOSS 入场动画：最后一波无条件跳，其它波次看配置
        let is_last_wave = wave.wave >= config.final_wave;
        if is_last_wave || wave.skip_boss_entrance.unwrap_or(false) {
            let level = wave.switch_level.unwrap_or(0);
            self.skip_boss_entrance(level)?;
        }

        // 9. 最后一波的后期部署：BOSS 会一路拆建筑，得一直补到它倒下
        if is_last_wave {
            if let Some(loop_config) = &wave.deploy_loop {
                self.run_deploy_loop(loop_config)?;
            }
        }

        Ok(())
    }

    /// 切换出怪入口
    ///
    /// 手游是**点两下**：先点一下入口那个位置，再往右挪一点点（10 像素）
    /// 点第二下。第二下必须挪位置——点在同一个地方等于原地点了两次，
    /// 游戏不会认为"往右拨了一下"。
    fn switch_entrance(&self, entrance: &MobilePoint) -> AppResult<()> {
        log::info!("切换出怪入口 ({}, {})", entrance.x, entrance.y);

        self.ui.sim.click(entrance.x, entrance.y)?;
        place_sleep(ENTRANCE_WAIT_MS);

        log::debug!("往右挪 {} 像素再点一下", ENTRANCE_SHIFT_X);
        self.ui.sim.click(entrance.x + ENTRANCE_SHIFT_X, entrance.y)?;
        place_sleep(ENTRANCE_WAIT_MS);

        Ok(())
    }

    /// 拆掉一个建筑
    ///
    /// 手游的拆法是两步：点一下建筑把它选中，它的左下角会冒出一个红锤子，
    /// 再点那个红锤子才算拆掉。
    ///
    /// 红锤子的位置不用单独量——它固定在建筑的左下方，见
    /// [`DISMANTLE_BUTTON_OFFSET`]。
    fn dismantle(&mut self, item: &MobileDismantle) -> AppResult<()> {
        self.apply_scrolls(&item.scrolls)?;

        let (x, y) = (item.map_x, item.map_y);

        log::info!("拆掉 ({}, {}) 上的建筑", x, y);

        // 1. 点建筑，选中它
        self.ui.sim.click(x, y)?;
        place_sleep(DISMANTLE_SELECT_WAIT_MS);

        // 2. 点左下角冒出来的红锤子
        let (button_x, button_y) = (
            x + DISMANTLE_BUTTON_OFFSET.0,
            y + DISMANTLE_BUTTON_OFFSET.1,
        );
        log::debug!("点红锤子 ({}, {})", button_x, button_y);
        self.ui.sim.click(button_x, button_y)?;
        place_sleep(PLACE_WAIT_MS);

        // 建筑没了，手里那个陷阱也就无所谓了，下一栋重新拿
        self.held_slot = None;

        Ok(())
    }

    /// 升级一格陷阱
    ///
    /// 手游的升级是**长按陷阱栏那张卡片**，而且一次只能升一个：
    /// 端游能按住 4~7 同时升，手游这边游戏只认一个手指，做不到并发。
    ///
    /// 长按之后游戏会自动选中这一格，但**选中状态不能信**：
    /// 连续长按两次、或者上一次的选中状态还在时，再点同一张卡会把选中取消。
    /// 所以升级只负责升级，不记「手里拿着它」；真要放这一格之前，
    /// 再用 [`Deployer::select_trap_for_sure`] 强制选一次。
    fn upgrade(&mut self, upgrade: &MobileUpgrade) -> AppResult<()> {
        log::info!("升级第 {} 格陷阱（{} 次）", upgrade.slot, upgrade.times);

        for i in 1..=upgrade.times {
            log::debug!("升级第 {}/{} 次（长按 {}ms）", i, upgrade.times, UPGRADE_HOLD_MS);
            self.ui
                .long_press(&format!("trap_slot_{}", upgrade.slot), UPGRADE_HOLD_MS)?;
            place_sleep(UPGRADE_WAIT_MS);
        }

        // 不猜游戏最后有没有选中它；放这一格时重新选，见 select_trap_for_sure
        self.held_slot = None;
        self.upgraded_slot = Some(upgrade.slot);
        log::debug!("第 {} 格升级完成，安放前会重新确认选中", upgrade.slot);

        Ok(())
    }

    /// 升级之后，强制把目标陷阱卡选上
    ///
    /// 直接点目标卡是不行的：如果游戏刚刚已经把它选上了，这一下会取消选中。
    /// 所以先点另一张卡（把选中状态确定地移走），再点回目标卡。
    /// 不管之前是选中还是没选中，走完这两下，目标卡一定是选中状态。
    fn select_trap_for_sure(&mut self, target: u32) -> AppResult<()> {
        let other = alternate_trap_slot(&self.trap_slots, target)
            .unwrap_or_else(|| if target == 1 { 2 } else { 1 });

        log::debug!(
            "升级后重新选第 {} 格：先点第 {} 格，再点回第 {} 格",
            target,
            other,
            target
        );
        self.ui.click(&format!("trap_slot_{}", other))?;
        place_sleep(PLACE_WAIT_MS);
        self.ui.click(&format!("trap_slot_{}", target))?;
        place_sleep(PLACE_WAIT_MS);

        Ok(())
    }

    /// 跳过准备阶段的倒计时
    ///
    /// 端游是按 G 键，手游点画面上那个固定位置。每波放完都要点一次。
    ///
    /// 点完把"手里拿的"忘掉：准备阶段一过就进战斗了，游戏那边
    /// 陷阱栏选中状态会不会保留不好说，下一波宁可多花一次点击重新拿，
    /// 也别赌它还留着——赌输了就是一整波放的全是错陷阱。
    fn skip_ready(&mut self) -> AppResult<()> {
        log::debug!("跳过准备阶段");
        self.ui.click("skip_ready")?;
        place_sleep(PLACE_WAIT_MS);

        self.held_slot = None;
        Ok(())
    }

    /// 后期部署：最后一波之后一直补建，直到这局打完
    ///
    /// 和端游一个路子：BOSS 会一路拆你的建筑，所以放完不能撒手，
    /// 得隔一会儿把被拆的补回来。
    ///
    /// **靠左侧「1层/2层」按钮判断什么时候收工**：按钮没了就是出结算了。
    /// 按钮比 BOSS 名字好认（字大、背景干净），个别地图只有一个按钮也能用。
    pub fn run_deploy_loop(&mut self, config: &MobileDeployLoop) -> AppResult<()> {
        if !config.enabled || config.buildings.is_empty() {
            return Ok(());
        }

        log::info!(
            "===== 后期部署开始：{} 个建筑，每 {} 秒补一轮 =====",
            config.buildings.len(),
            config.deploy_interval_ms / 1000
        );

        let mut first_round = true;

        // 结束检查放到后台线程，补建不中断。
        // 以前是每补几个就阻塞着查一次，识别变慢后一停停好几秒。
        let watch = EndWatch::start(
            self.capture.clone(),
            config.check_interval_ms.clamp(500, 2000),
        );

        // 用带标签的循环：里面要停手有两个地方（层按钮没了、首轮没到位），
        // 两处都从内层跳出来，走到下面统一的收尾
        'deploy: loop {
            crate::config::checkpoint()?;

            if first_round {
                log::info!("首轮补建：走完整流程（含拖地图），把视角也摆到位");
            } else {
                log::debug!("补建一轮（只按记录的位置点，不再拖地图）");
            }

            for building in &config.buildings {
                // 后台线程一直在看层按钮；这里只读一个开关，不阻塞补建
                if watch.is_gone() {
                    log::info!("层按钮都没了，这局已经结束，后期部署收手");
                    break 'deploy;
                }

                if first_round {
                    // 首轮用的是完整流程，同时承担"把地图拖到正确位置"的任务。
                    // 所以这一轮**任何一个放不下都说明视角没到位**——
                    // 后面所有建筑的坐标都会是错的，与其放一堆位置错的，
                    // 不如就此收手（和端游一个道理）
                    if let Err(e) = self.place(building) {
                        log::error!(
                            "首轮补建 ({}, {}) 失败: {}，说明地图没拖到位，后期部署收手",
                            building.map_x,
                            building.map_y,
                            e
                        );
                        break 'deploy;
                    }
                } else if let Err(e) = self.place_without_scroll(building) {
                    // 后面几轮视角已经稳了，单个补不上不算致命：
                    // 多半是这一格正好被 BOSS 占着，下一轮再试
                    log::warn!(
                        "补建 ({}, {}) 没成功: {}",
                        building.map_x,
                        building.map_y,
                        e
                    );
                }
            }

            first_round = false;
            // 补建间隔也归"安放速度"管（端游也是这么算的）
            sleep_ms(crate::config::scale_place_ms(config.deploy_interval_ms));
        }

        watch.stop();
        log::info!("===== 后期部署结束 =====");
        Ok(())
    }

    /// 跳 BOSS 入场动画，并把视角重摆一遍
    ///
    /// 和进游戏时跳过入场动画是同一个动作：按住画面别动。
    ///
    /// 跳完之后**视角会被重置**，所以上帝视角那套要重做一遍——
    /// 不重做的话，下一波按记录的滚动去操作就会错位，
    /// 表现是"明明按记录的位置点，却点在别处"。
    fn skip_boss_entrance(&mut self, level: u32) -> AppResult<()> {
        log::info!("===== 跳 BOSS 入场动画 =====");

        // 等动画起来再按，和进游戏那步一个道理
        thread::sleep(Duration::from_millis(BOSS_ANIM_WAIT_MS));

        let (width, height) = self.ui.coords.client_size;
        self.ui
            .long_press_at(width / 2, height / 2, BOSS_ANIM_HOLD_MS)?;

        // 松手之后还要等一会儿：动画收尾、游戏把视角重置完。
        // 抢在这之前去点按钮，那一下会落在还在变的画面上
        log::debug!("等视角重置稳定（{}ms）", BOSS_ANIM_SETTLE_MS);
        thread::sleep(Duration::from_millis(BOSS_ANIM_SETTLE_MS));

        // 视角被重置了，重新摆：开上帝视角 → 拉高 → 切层
        // 每步之间都要留出动画时间，一口气全做完会白做
        log::info!("视角被重置了，重新摆一遍");

        view::enable_god_view(&self.ui)?;
        thread::sleep(Duration::from_millis(VIEW_SETTLE_MS));

        view::zoom_out(&self.ui)?;
        thread::sleep(Duration::from_millis(VIEW_SETTLE_MS));

        if level != 0 {
            view::switch_level(&self.ui, level)?;
            thread::sleep(Duration::from_millis(VIEW_SETTLE_MS));
        }

        // 重摆视角之后，手里拿着的陷阱早就没了
        self.held_slot = None;

        log::info!("===== BOSS 入场动画跳过完成 =====");
        Ok(())
    }

    /// 放一个（先把地图拖成它要的样子）
    fn place(&mut self, building: &MobileBuilding) -> AppResult<()> {
        self.place_inner(building, true)
    }

    /// 放一个，但**不重新拖地图**
    ///
    /// 后期部署的补建轮用它。第一轮已经把地图拖到位了，后面每轮再拖一遍的话
    /// 视角会一轮一轮往上飘，坐标越走越偏——最后"补"的全是错位置，
    /// 而且每一步单看都成功了，查起来很费劲。端游也是这么分的。
    fn place_without_scroll(&mut self, building: &MobileBuilding) -> AppResult<()> {
        self.place_inner(building, false)
    }

    /// 放一个的实现
    ///
    /// `with_scroll` 决定要不要先拖地图：正常安放要，后期部署的第二轮往后不要。
    fn place_inner(&mut self, building: &MobileBuilding, with_scroll: bool) -> AppResult<()> {
        // 1. 先把地图拖成它要的样子（补建轮跳过这步）
        if with_scroll {
            self.apply_scrolls(&building.scrolls)?;
        }

        // 2. 拿陷阱：只有换成另一种才要点陷阱栏。
        //    连着放同一种的话，手里一直拿着，不必每放一个都点一次。
        //
        //    刚升级过的这一格是例外：升级长按可能已经把它选中，也可能没有。
        //    直接点它会把「已选中」翻成「取消选中」，所以走确定性的两步选法。
        if self.upgraded_slot == Some(building.slot) {
            self.select_trap_for_sure(building.slot)?;
            self.upgraded_slot = None;
            self.held_slot = Some(building.slot);
        } else if self.held_slot != Some(building.slot) {
            log::debug!(
                "换陷阱：{} → 第 {} 格",
                self.held_slot
                    .map(|s| format!("第 {} 格", s))
                    .unwrap_or_else(|| "空手".to_string()),
                building.slot
            );
            self.ui.click(&format!("trap_slot_{}", building.slot))?;
            place_sleep(PLACE_WAIT_MS);
            self.held_slot = Some(building.slot);
            // 换成别的卡之后，之前升级留下的「待重选」标记就无效了
            self.upgraded_slot = None;
        } else {
            log::debug!("手里还拿着第 {} 格陷阱，不用重新选", building.slot);
        }

        // 3. 点哪儿：就是录下来的那个画面位置，不做换算
        //
        // 录制时记的是"在那样一个滚动状态下，画面上哪个点"；上面已经按
        // 同样的次数把地图拖过一遍，画面又回到那个状态了，直接点就行。
        //
        // 拿"滚了多少像素"去反推是不行的：那个数（一把拖多远）本来就不准，
        // 而且一乘一除误差还会累加，越到后面的位置偏得越多。
        // 端游也是这么干的（用录下来的 screen_y，不重算）。
        let (client_x, client_y) = (building.map_x, building.map_y);

        // 落在画面外说明坐标和滚动次数对不上，直接说清楚，
        // 不然会点到一个毫不相干的地方
        let (width, height) = self.ui.coords.client_size;
        if client_x < 0 || client_y < 0 || client_x >= width || client_y >= height {
            return Err(AppError::ConfigFormatError {
                field: format!("坐标 ({}, {})", building.map_x, building.map_y),
                reason: format!(
                    "这个位置落在画面外（画面 {}x{}）。要么坐标量错了，\
                     要么这一条前面的 scrolls 和它配不上",
                    width, height
                ),
            });
        }

        // 4. 放下去
        if let Some(delay) = building.place_delay {
            log::debug!("按配置先等 {}ms 再放", delay);
            thread::sleep(Duration::from_millis(delay));
        }

        if building.double_click {
            // 有些陷阱点一下只是"选中看一眼"，得双击才真放下去
            log::debug!("这个要双击");
            self.ui.sim.double_click(client_x, client_y)?;
        } else {
            self.ui.sim.click(client_x, client_y)?;
        }
        place_sleep(PLACE_WAIT_MS);

        // 5. 配置说"放完这个就跳过准备时间"的话，点一下那个位置
        if building.finish {
            log::debug!("跳过准备时间");
            self.ui.click("skip_ready")?;
            place_sleep(PLACE_WAIT_MS);
        }

        Ok(())
    }

    /// 按配置把地图拖到位
    fn apply_scrolls(&mut self, scrolls: &[ScrollStep]) -> AppResult<()> {
        // 先算清楚要拖成什么样（算错了当场就能发现，不用等拖完）
        let target = scroll_offset_after(self.scroll, scrolls)?;

        for step in scrolls {
            for _ in 0..step.times {
                match step.direction.as_str() {
                    // 往下滚：地图往上走，能看见更靠下的部分
                    "down" => self.drag_vertical(DRAG_VERTICAL_FULL_FROM, DRAG_VERTICAL_FULL_TO)?,
                    "up" => self.drag_vertical(DRAG_VERTICAL_FULL_TO, DRAG_VERTICAL_FULL_FROM)?,
                    // 上下各有一个"半段"的版本，走一半的距离
                    "down_half" => {
                        self.drag_vertical(DRAG_VERTICAL_FULL_FROM, DRAG_VERTICAL_HALF_TO)?
                    }
                    "up_half" => {
                        self.drag_vertical(DRAG_VERTICAL_HALF_TO, DRAG_VERTICAL_FULL_FROM)?
                    }
                    // 左右："left"是往左滚（露出右半区），叫法和端游一致
                    "left" => self.drag_horizontal(DRAG_HORIZONTAL_LEFT, DRAG_HORIZONTAL_RIGHT)?,
                    "right" => self.drag_horizontal(DRAG_HORIZONTAL_RIGHT, DRAG_HORIZONTAL_LEFT)?,
                    // 上面已经校验过方向了，这里不会再有别的
                    _ => unreachable!(),
                }
            }
        }

        self.scroll = target;
        Ok(())
    }

    /// 在画面中间竖着拖一把
    fn drag_vertical(&self, from_y: i32, to_y: i32) -> AppResult<()> {
        log::debug!("竖着拖地图：y {} → {}", from_y, to_y);
        self.ui.sim.drag_with_delay(
            DRAG_VERTICAL_X,
            from_y,
            DRAG_VERTICAL_X,
            to_y,
            DRAG_STEPS,
            DRAG_STEP_DELAY_MS,
        )?;
        place_sleep(PLACE_WAIT_MS);
        Ok(())
    }

    /// 在画面中间横着拖一把
    fn drag_horizontal(&self, from_x: i32, to_x: i32) -> AppResult<()> {
        log::debug!("横着拖地图：x {} → {}", from_x, to_x);
        self.ui.sim.drag_with_delay(
            from_x,
            DRAG_HORIZONTAL_Y,
            to_x,
            DRAG_HORIZONTAL_Y,
            DRAG_STEPS,
            DRAG_STEP_DELAY_MS,
        )?;
        place_sleep(PLACE_WAIT_MS);
        Ok(())
    }
}

/// 按一下滚动方向，实际拖一次地图
///
/// 录制器要用它：录制时点「上滚/下滚」，手机画面必须和运行时一样地动，
/// 不然录下来的坐标到了运行时会对不上。拖拽几何和延时都复用运行时这一套。
pub fn drag_map_once(sim: &dyn crate::input::InputProvider, direction: &str) -> AppResult<()> {
    let (sx, sy, ex, ey) = match direction {
        "down" => (DRAG_VERTICAL_X, DRAG_VERTICAL_FULL_FROM, DRAG_VERTICAL_X, DRAG_VERTICAL_FULL_TO),
        "up" => (DRAG_VERTICAL_X, DRAG_VERTICAL_FULL_TO, DRAG_VERTICAL_X, DRAG_VERTICAL_FULL_FROM),
        "down_half" => (DRAG_VERTICAL_X, DRAG_VERTICAL_FULL_FROM, DRAG_VERTICAL_X, DRAG_VERTICAL_HALF_TO),
        "up_half" => (DRAG_VERTICAL_X, DRAG_VERTICAL_HALF_TO, DRAG_VERTICAL_X, DRAG_VERTICAL_FULL_FROM),
        "left" => (DRAG_HORIZONTAL_LEFT, DRAG_HORIZONTAL_Y, DRAG_HORIZONTAL_RIGHT, DRAG_HORIZONTAL_Y),
        "right" => (DRAG_HORIZONTAL_RIGHT, DRAG_HORIZONTAL_Y, DRAG_HORIZONTAL_LEFT, DRAG_HORIZONTAL_Y),
        other => {
            return Err(AppError::ConfigFormatError {
                field: "scrolls.direction".to_string(),
                reason: format!("不认识的滚动方向「{}」", other),
            })
        }
    };

    sim.drag_with_delay(sx, sy, ex, ey, DRAG_STEPS, DRAG_STEP_DELAY_MS)?;
    place_sleep(PLACE_WAIT_MS);
    Ok(())
}

/// 一种滚动方向大约让地图滚多少像素（只用于显示，不参与坐标计算）
pub fn scroll_delta(direction: &str) -> Option<i32> {
    match direction {
        "down" => Some(SCROLL_PER_DRAG),
        "up" => Some(-SCROLL_PER_DRAG),
        "down_half" => Some(SCROLL_PER_DRAG / 2),
        "up_half" => Some(-SCROLL_PER_DRAG / 2),
        "left" | "right" => Some(0),
        _ => None,
    }
}

/// 按滚动记录算出拖完之后大概滚到哪儿了
///
/// 这个数只用来报日志，不参与坐标计算。
/// 顺手也用来挡一种配置错误：写了不认识的方向（比如 "left"）时当场报出来，
/// 而不是默默当成没写、让地图停在不该停的地方。
///
/// 单独拎出来是为了能直接测：拖地图那步要真发鼠标，测试里造不出来，
/// 但"算得对不对"是纯算术，可以盯死。
fn scroll_offset_after(current: i32, scrolls: &[ScrollStep]) -> AppResult<i32> {
    let mut offset = current;

    for step in scrolls {
        match step.direction.as_str() {
            // 往下滚：地图往上走，能看见更靠下的部分，偏移变大
            "down" => offset += SCROLL_PER_DRAG * step.times as i32,
            "up" => offset -= SCROLL_PER_DRAG * step.times as i32,
            // 半段的只走一半
            "down_half" => offset += SCROLL_PER_DRAG / 2 * step.times as i32,
            "up_half" => offset -= SCROLL_PER_DRAG / 2 * step.times as i32,
            // 横着滚不影响纵向位置，不用记
            "left" | "right" => {}
            other => {
                return Err(AppError::ConfigFormatError {
                    field: "scrolls 里的 direction".to_string(),
                    reason: format!(
                        "只认 down / up / down_half / up_half / left / right，写的是「{}」",
                        other
                    ),
                })
            }
        }
    }

    Ok(offset)
}

/// 后台结束检查
///
/// 补建时不能停下来等识别。这个线程每隔一会儿看一次「1层/2层」按钮，
/// 一次看不到就把 `gone` 打开，补建循环读到后收手。
struct EndWatch {
    gone: Arc<AtomicBool>,
    stop: Arc<AtomicBool>,
}

impl EndWatch {
    fn start(capture: ScreenCapture, poll_ms: u64) -> Self {
        let gone = Arc::new(AtomicBool::new(false));
        let stop = Arc::new(AtomicBool::new(false));

        let g = gone.clone();
        let s = stop.clone();
        thread::spawn(move || {
            while !s.load(Ordering::Relaxed) {
                match view::level_buttons_visible(&capture) {
                    // 识别已经够慢，不再连续确认：这一次没看到就直接判定结束
                    Ok(false) => {
                        log::info!("层按钮没看到，判定这局结束，后期部署收手");
                        g.store(true, Ordering::Relaxed);
                        return;
                    }
                    Ok(true) => {}
                    Err(e) => log::warn!("层按钮识别失败: {}", e),
                }

                // 分小段睡，收到 stop 能很快退出
                let mut slept = 0u64;
                while slept < poll_ms && !s.load(Ordering::Relaxed) {
                    thread::sleep(Duration::from_millis(100));
                    slept += 100;
                }
            }
        });

        EndWatch { gone, stop }
    }

    fn is_gone(&self) -> bool {
        self.gone.load(Ordering::Relaxed)
    }

    fn stop(&self) {
        self.stop.store(true, Ordering::Relaxed);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn step(direction: &str, times: u32) -> ScrollStep {
        ScrollStep {
            direction: direction.to_string(),
            times,
        }
    }

    fn building(slot: u32, finish: bool) -> MobileBuilding {
        MobileBuilding {
            slot,
            map_x: 100,
            map_y: 200,
            scrolls: Vec::new(),
            place_delay: None,
            double_click: false,
            finish,
            note: None,
        }
    }

    /// 升级后重选要用的「另一张卡」
    #[test]
    fn test_alternate_trap_slot() {
        assert_eq!(alternate_trap_slot(&[1, 2], 2), Some(1));
        assert_eq!(alternate_trap_slot(&[2, 3], 2), Some(3));
        assert_eq!(alternate_trap_slot(&[2], 2), None);
    }

    /// 没标 finish 的一波，末尾要统一点一下"跳过准备"
    #[test]
    fn test_wave_end_skip_when_no_finish_marked() {
        let wave = MobileWave {
            wave: 1,
            switch_level: None,
            switch_entrance: None,
            clear_traps: Vec::new(),
            clear_all: false,
            select_traps: Vec::new(),
            dismantles: Vec::new(),
            upgrades: Vec::new(),
            buildings: vec![building(1, false), building(2, false)],
            deploy_loop: None,
            skip_boss_entrance: None,
            variants: None,
        };

        assert!(needs_wave_end_skip(&wave));
    }

    /// 有一个标了 finish，末尾就不点了（那一格放完当场点过了）
    ///
    /// 这条盯的是"同一件事做两遍"：多出来的那一下会按到别的东西上。
    #[test]
    fn test_no_wave_end_skip_when_finish_marked() {
        let wave = MobileWave {
            wave: 1,
            switch_level: None,
            switch_entrance: None,
            clear_traps: Vec::new(),
            clear_all: false,
            select_traps: Vec::new(),
            dismantles: Vec::new(),
            upgrades: Vec::new(),
            buildings: vec![building(1, false), building(2, true)],
            deploy_loop: None,
            skip_boss_entrance: None,
            variants: None,
        };

        assert!(!needs_wave_end_skip(&wave));
    }

    /// 既不用放也不用拆的波次（比如只升级的那种）要认出来
    ///
    /// 认出来了就早点跳过准备阶段，别干等倒计时走完。
    #[test]
    fn test_nothing_to_place_when_both_empty() {
        let wave = MobileWave {
            wave: 1,
            switch_level: None,
            switch_entrance: None,
            clear_traps: Vec::new(),
            clear_all: false,
            select_traps: Vec::new(),
            dismantles: Vec::new(),
            upgrades: vec![MobileUpgrade { slot: 3, times: 1 }],
            buildings: Vec::new(),
            deploy_loop: None,
            skip_boss_entrance: None,
            variants: None,
        };

        assert!(has_nothing_to_place(&wave), "只升级的一波不该等准备倒计时");
    }

    /// 只要有一样要做的，就不算"没活干"
    #[test]
    fn test_has_something_to_do() {
        let with_building = MobileWave {
            wave: 1,
            switch_level: None,
            switch_entrance: None,
            clear_traps: Vec::new(),
            clear_all: false,
            select_traps: Vec::new(),
            dismantles: Vec::new(),
            upgrades: Vec::new(),
            buildings: vec![building(1, false)],
            deploy_loop: None,
            skip_boss_entrance: None,
            variants: None,
        };
        assert!(!has_nothing_to_place(&with_building));

        let with_dismantle = MobileWave {
            wave: 1,
            switch_level: None,
            switch_entrance: None,
            clear_traps: Vec::new(),
            clear_all: false,
            select_traps: Vec::new(),
            dismantles: vec![MobileDismantle {
                map_x: 100,
                map_y: 200,
                scrolls: Vec::new(),
            }],
            upgrades: Vec::new(),
            buildings: Vec::new(),
            deploy_loop: None,
            skip_boss_entrance: None,
            variants: None,
        };
        assert!(!has_nothing_to_place(&with_dismantle));
    }

    /// 一个建筑都没有的波次，末尾也别乱点
    #[test]
    fn test_no_buildings_still_skips() {
        let wave = MobileWave {
            wave: 1,
            switch_level: None,
            switch_entrance: None,
            clear_traps: Vec::new(),
            clear_all: false,
            select_traps: Vec::new(),
            dismantles: Vec::new(),
            upgrades: Vec::new(),
            buildings: Vec::new(),
            deploy_loop: None,
            skip_boss_entrance: None,
            variants: None,
        };

        assert!(needs_wave_end_skip(&wave));
    }

    #[test]
    fn test_down_moves_offset_forward() {
        let offset = scroll_offset_after(0, &[step("down", 2)]).unwrap();
        assert_eq!(offset, SCROLL_PER_DRAG * 2);
    }

    #[test]
    fn test_up_moves_offset_back() {
        let offset = scroll_offset_after(SCROLL_PER_DRAG * 2, &[step("up", 1)]).unwrap();
        assert_eq!(offset, SCROLL_PER_DRAG);
    }

    /// 滚下去再滚回来要回到原位，不然第二波的位置会越走越偏
    #[test]
    fn test_down_then_up_returns_to_start() {
        let offset = scroll_offset_after(0, &[step("down", 3), step("up", 3)]).unwrap();
        assert_eq!(offset, 0);
    }

    /// 半段的只走一半：滚两下等于滚全段的一下
    #[test]
    fn test_half_scroll_moves_half_way() {
        let half = scroll_offset_after(0, &[step("down_half", 1)]).unwrap();
        assert_eq!(half, SCROLL_PER_DRAG / 2);

        let two_halves = scroll_offset_after(0, &[step("down_half", 2)]).unwrap();
        assert_eq!(two_halves, SCROLL_PER_DRAG);
    }

    /// 上下各滚一段再各滚一段回来，要回到原位
    #[test]
    fn test_half_scrolls_round_trip() {
        let offset =
            scroll_offset_after(0, &[step("down_half", 3), step("up_half", 3)]).unwrap();
        assert_eq!(offset, 0);
    }

    /// 横着滚不影响纵向位置
    #[test]
    fn test_horizontal_scroll_keeps_vertical_offset() {
        let offset = scroll_offset_after(200, &[step("left", 2), step("right", 1)]).unwrap();
        assert_eq!(offset, 200);
    }

    /// 没写滚动记录就是不用滚
    #[test]
    fn test_no_scrolls_keeps_offset() {
        assert_eq!(scroll_offset_after(120, &[]).unwrap(), 120);
    }

    /// 写错的滚动方向要当场报错，不能默默当成没写
    #[test]
    fn test_unknown_scroll_direction_is_rejected() {
        let err = scroll_offset_after(0, &[step("diagonal", 1)]).unwrap_err();
        assert!(format!("{}", err).contains("diagonal"), "{}", err);
    }
}
