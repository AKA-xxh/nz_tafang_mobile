//! 手游跑一局的完整流程
//!
//! 照着端游那套骨架走，每一步换成点击：
//!
//! ```text
//!   进游戏（选难度 → 开始 → 确认 → 按住跳过入场动画）
//!      ↓
//!   等左上角出现波次 = 进场成功
//!      ↓
//!   开商城选陷阱（按分类一批批选）
//!      ↓
//!   开上帝视角 + 切层
//!      ↓
//!   一波一波来：等波次到了 → 把这一波该放的放了
//!      ↓
//!   等这局打完
//! ```
//!
//! 前置条件：**游戏要停在"已经选好地图"的那个界面**。
//! 端游的大厅导航会自己认地图卡片点进去，手游这边省了，
//! 因为手游大厅的界面还没量过。

use super::config::MobileMapConfig;
use super::deploy::Deployer;
use super::ui_coords::UiCoords;
use super::{lobby, shop, view, wave, MobileUi};
use crate::capture::screen_capture::ScreenCapture;
use crate::core::character_action::ActionConfig;
use crate::error::{AppError, AppResult};
use crate::input::InputProvider;
use crate::utils::sleep::sleep_ms;
use crate::window::window_manager::WindowManager;
use std::sync::Arc;
use std::time::Instant;

/// 波次轮询间隔（毫秒）
///
/// 每读一次要截一张图（Wi-Fi 下约 1 秒），所以 1 秒的间隔实际是
/// "截完歇 1 秒再看"；再短的话截图会占满链路，反而更慢。
const WAVE_POLL_INTERVAL_MS: u64 = 1000;

/// 同一个波次持续多久算卡住
///
/// **这里按时间算，不按次数**。端游那边写的是"连续 25 次"，
/// 但那是因为它 4~8 秒才看一眼，25 次折合 100~200 秒。
/// 手游看得勤，照抄 25 次就只有 50 秒——一波还没打完就被判成卡住了。
/// 两边要对齐的是"多久"，不是"几次"。
const STUCK_WAVE_TIMEOUT_SECS: u64 = 240;

/// 连续多久读不到波次，算这局已经结束了
const NO_WAVE_TIMEOUT_SECS: u64 = 120;

/// BOSS 倒下之后歇一口气再去收尾（毫秒）
///
/// 这里只歇一下，不等小怪清完——那件事交给"退回"那一步去做：
/// 它会一直点、边点边看，什么时候退回关卡选择界面了什么时候算。
const BATTLE_SETTLE_MS: u64 = 5_000;

/// 跑一局，返回结果（"victory" / "defeat"）
pub fn run_game(
    wm: &WindowManager,
    config: &MobileMapConfig,
    sim: Arc<dyn InputProvider>,
    need_switch_map: bool,
) -> AppResult<String> {
    log::info!(
        "===== 手游开局：{}（{}）=====",
        config.map_name,
        config.difficulty
    );

    // 名字只用来写日志；对局结束看的是左边的「1层/2层」按钮
    if let Some(name) = config.boss_name.as_deref() {
        log::info!("本图 BOSS：{}（对局结束看左侧「1层/2层」按钮）", name);
    }

    // 坐标表和当前窗口大小对个账：投屏分辨率改过的话，
    // 量出来的坐标就全错位了，这个必须开跑前就发现
    let coords = UiCoords::load()?;
    coords.check_client_size(wm.get_client_width(), wm.get_client_height())?;

    // ADB 模式必须有画面来源（真机 adb 截图 / 雷电窗口抓图）
    let source = sim.frame_source().ok_or_else(|| AppError::CaptureFailed {
        reason: "没有手机画面来源（ADB 没连上？）".to_string(),
    })?;
    let capture = ScreenCapture::from_frame_source(
        source,
        wm.get_client_width(),
        wm.get_client_height(),
    );
    let ui = MobileUi::new(coords, sim);

    // ---- 第 1 步：确认停在关卡选择界面，然后进游戏 ----
    // 第一局时人已经把游戏停在这儿了（检查一下就过、不用点）；
    // 后续局是刚从上一局的结算画面退回来的
    lobby::return_to_select(&ui, &capture)?;

    // 原规则：第一局不换图。这里只做一次只读检查——
    // 如果手机当前地图和目标不一致，直接报错让人先切图，不去点那个小图标。
    if !need_switch_map {
        if let Some(current) = lobby::read_current_map_name(&capture)? {
            if current != config.map_name
                && !current.contains(&config.map_name)
                && !config.map_name.contains(&current)
            {
                return Err(AppError::TemplateMatchFailed {
                    target: format!(
                        "手机当前停在「{}」，目标地图是「{}」。按原规则请先手动切到目标地图再开始",
                        current, config.map_name
                    ),
                });
            }
        }
    }

    // 多地图模式下，上一局和这一局不是同一张图就换一下
    if need_switch_map {
        lobby::switch_map(&ui, &capture, &config.map_name)?;
    }

    lobby::enter_game(&ui)?;

    // ---- 第 2 步：等进场（左上角出现波次就算进去了）----
    let first_wave = wave::wait_until_visible(&capture, config.final_wave)?;
    log::info!("进场了，屏幕上显示第 {} 波", first_wave);

    // ---- 第 3 步：让角色做几个动作（和端游同一份配置）----
    if !config.character_actions.is_empty() {
        run_character_actions(&ui, &config.character_actions)?;
    }

    // ---- 第 4 步：开商城选陷阱 ----
    shop::select_traps(&ui, &capture, &config.traps)?;

    // ---- 第 5 步：上帝视角 → 拉高镜头 → 切层 ----
    view::enable_god_view(&ui)?;
    view::zoom_out(&ui)?;
    view::switch_level(&ui, config.level)?;

    // ---- 第 6 步：盯着波次，到哪一波就干哪一波的活 ----
    let mut deployer = Deployer::new(ui.clone(), capture.clone());
    run_wave_loop(&capture, &mut deployer, config)?;

    // ---- 第 7 步：等这局打完 ----
    wait_for_battle_end(&capture)?;

    // ---- 第 8 步：退回关卡选择界面，准备下一局 ----
    //
    // 打完就退，**不管后面还有没有下一局**：停在结算画面上既不好看，
    // 手忙脚乱的时候还容易点到"再来一局"之类的按钮。
    lobby::return_to_select(&ui, &capture)?;

    // 结算结果还没做识别，先按"赢了"返回，等看清结算画面再改
    log::warn!("手游这一步还没做胜负识别，先当作打赢了");
    Ok("victory".to_string())
}

/// 让角色做几个动作（走两步、跳一下之类）
///
/// 这一套和端游是同一份东西——动作配置写法一样、执行逻辑也一样
/// （连执行器都是同一个 `CharacterAction`）。
///
/// 差别只在外面那层壳：手游的按键是投屏"映射"过去的，
/// 得先按 `~` 进映射模式，电脑上的按键才会被转成手机上的键，
/// 做完再按一次 `~` 退出来。
///
/// **退出这一步不能省**：留在映射模式里的话，后面所有点击拖动都会走映射，
/// 表现是"点哪儿都不对"。所以就算动作执行中途出错，也要先退出来再说。
fn run_character_actions(
    ui: &super::MobileUi,
    actions: &[ActionConfig],
) -> AppResult<()> {
    log::info!("执行角色动作（{} 个），先按 ~ 进映射模式", actions.len());

    ui.toggle_mapping_mode()?;

    let run_result = crate::core::character_action::CharacterAction::new(ui.sim.clone())
        .and_then(|action| action.execute_actions(actions));

    log::debug!("退出映射模式");
    let exit = ui.toggle_mapping_mode();

    if let Err(e) = run_result {
        log::warn!("角色动作执行出错: {}", e);
    }
    exit?;

    Ok(())
}

/// 盯着波次，读到哪一波就干哪一波的活
///
/// 骨架和端游的 `BattleController::run` 一样：
/// - 同一个波次只执行一次（防重复执行）
/// - 同一个波次卡住超过 N 次 → 判定这局输了（多半是被打崩了或者卡住了）
/// - 连续读不到波次 N 次 → 同样判这局输了
/// - 读到最后一波就收工
fn run_wave_loop(
    capture: &ScreenCapture,
    deployer: &mut Deployer,
    config: &MobileMapConfig,
) -> AppResult<()> {
    let mut last_wave: Option<u32> = None;
    let mut last_wave_since = Instant::now();
    let mut no_wave_since = Instant::now();
    // 上一次报"读不到波次"是什么时候（不是每次都报，20 秒一句）
    let mut blind_log_at = Instant::now();
    // 波次那行字"看到了但没认对"已经持续多久
    let mut unclear_since = Instant::now();
    let mut unclear_log_at = Instant::now();
    let mut executed: Vec<u32> = Vec::new();

    loop {
        crate::config::checkpoint()?;

        match wave::read_once(capture, config.final_wave)? {
            wave::Reading::Wave(mut current) => {
                // 这一眼看清了，三个"没看清"的计时都归零
                no_wave_since = Instant::now();
                blind_log_at = Instant::now();
                unclear_since = Instant::now();
                unclear_log_at = Instant::now();

                // 正常情况下波次只会 +1。读到跳波或者倒退，先别执行，
                // 用完整版 Paddle 再确认一次，避免把 2 认成 7 就直接跑第 7 波。
                let suspicious = match last_wave {
                    Some(prev) => current != prev && current != prev + 1,
                    None => current > 1,
                };

                if suspicious {
                    log::warn!(
                        "波次读到 {}，和上一波（{}）对不上，再确认一次",
                        current,
                        last_wave
                            .map(|p| p.to_string())
                            .unwrap_or_else(|| "无".to_string())
                    );

                    match wave::read_once(capture, config.final_wave)? {
                        wave::Reading::Wave(confirmed) => {
                            if confirmed != current {
                                log::warn!(
                                    "重新确认后是第 {} 波（刚才读到 {}），按 {} 处理",
                                    confirmed,
                                    current,
                                    confirmed
                                );
                            } else {
                                log::warn!("重新确认仍是第 {} 波，按 {} 处理", current, current);
                            }
                            current = confirmed;
                        }
                        other => {
                            log::warn!("重新确认没看清（{:?}），这一眼先不执行", other);
                            sleep_ms(1000);
                            continue;
                        }
                    }
                }

                // 还是上一波：看看这样持续多久了
                if Some(current) == last_wave {
                    let stuck_secs = last_wave_since.elapsed().as_secs();

                    if stuck_secs >= STUCK_WAVE_TIMEOUT_SECS {
                        return Err(AppError::GameResultFailed {
                            reason: format!(
                                "第 {} 波停了 {} 秒没动过，判定这局已经没在正常进行了",
                                current, stuck_secs
                            ),
                        });
                    }

                    // 每半分钟报一句：不然"脚本半天没动静"看着像死机了
                    if stuck_secs > 0 && stuck_secs % 30 == 0 {
                        log::info!("还在第 {} 波（已经 {} 秒了）", current, stuck_secs);
                    }
                } else {
                    log::info!("波次变成 {} 了", current);
                    last_wave = Some(current);
                    last_wave_since = Instant::now();
                }

                // 这一波还没干过活的话，现在干
                if !executed.contains(&current) {
                    match config.waves.iter().find(|w| w.wave == current) {
                        Some(wave_config) => {
                            log::info!("检测到第 {} 波，开始执行", current);
                            deployer.run_wave(wave_config, config)?;
                        }
                        None => {
                            // 这条用 warn 不用 debug：界面上只显示 info 及以上，
                            // 用 debug 的话"这一波被跳过了"在界面上完全看不见，
                            // 会表现成"脚本跑到这儿就不动了"
                            log::warn!(
                                "配置里没有第 {} 波，这一波什么都不做（配置里有的是：{:?}）",
                                current,
                                config.waves.iter().map(|w| w.wave).collect::<Vec<_>>()
                            );
                        }
                    }

                    // 不管有没有配置都记一笔：没配置的波次也不该反复去查
                    executed.push(current);
                }

                if current >= config.final_wave {
                    log::info!("到最后一波了，波次循环结束");
                    break;
                }
            }
            wave::Reading::Unclear => {
                // 字看到了但数字不对劲，多半是这一眼没看清。
                //
                // 这里**千万不能按"这局结束了"处理**：认错一位数就把整局判没，
                // 太冤了。什么都不做，下一眼再看就完了。
                let secs = unclear_since.elapsed().as_secs();

                if secs >= STUCK_WAVE_TIMEOUT_SECS {
                    return Err(AppError::GameResultFailed {
                        reason: format!(
                            "波次那行字连续 {} 秒认不对，判定这局已经没在正常进行了",
                            secs
                        ),
                    });
                }

                if unclear_log_at.elapsed().as_secs() >= 20 {
                    log::warn!("波次那行字连续 {} 秒没认对，继续看", secs);
                    unclear_log_at = Instant::now();
                }
            }
            wave::Reading::Blank => {
                // 那一块压根没字了，多半是这局打完回到大厅了
                let blind_secs = no_wave_since.elapsed().as_secs();

                if blind_secs >= NO_WAVE_TIMEOUT_SECS {
                    return Err(AppError::GameResultFailed {
                        reason: format!(
                            "连续 {} 秒看不到波次，判定这局已经结束了",
                            blind_secs
                        ),
                    });
                }

                if blind_log_at.elapsed().as_secs() >= 20 {
                    log::info!("已经 {} 秒看不到波次了", blind_secs);
                    blind_log_at = Instant::now();
                }
            }
        }

        sleep_ms(WAVE_POLL_INTERVAL_MS);
    }

    Ok(())
}

/// 等这一局打完
///
/// 就一件事：**盯着左侧的「1层/2层」按钮，按钮都没了就是打完了**。
///
/// 为什么不看 BOSS 名字：两字名字（比如「铁鹰」）在投屏压缩下经常只认出
/// 一个字（「铁」）或者认错（「铁摩」），很容易把还在的 BOSS 当成已经没了。
/// 层按钮的字大、背景干净，实测 PaddleOCR 能认到 0.999。
fn wait_for_battle_end(capture: &ScreenCapture) -> AppResult<()> {
    log::info!("最后一波放完了，盯着左侧「1层/2层」按钮等它们消失");

    view::wait_until_level_buttons_gone(capture)?;

    // 按钮没了之后再歇一下：结算动画、场上小怪都还要点时间。
    // 不用在这儿等太久——后面"退回关卡选择界面"那一步会一直点、边点边看，
    // 什么时候退回去了什么时候算
    sleep_ms(BATTLE_SETTLE_MS);
    log::info!("这局结束");

    Ok(())
}

#[cfg(test)]
mod entry_tests {
    use super::*;
    use crate::input::{self, InputProvider};
    use crate::window::window_manager::WindowManager;
    use std::sync::Arc;

    /// 真机验证完整进场：换图 → 炼狱 → 开始 → 读到波次
    ///
    /// 手机要先停在关卡选择界面。执行：
    /// `cargo test test_full_entry_on_real_device -- --ignored --nocapture`
    #[test]
    #[ignore]
    fn test_full_entry_on_real_device() {
        let wm = WindowManager::virtual_mobile("381QYFD4225M8", 1904, 857);
        let sim: Arc<dyn InputProvider> =
            input::create_adb_input(wm, 100).expect("连接 ADB 控制");

        let capture = match sim.frame_source() {
            Some(source) => ScreenCapture::from_frame_source(source, 1904, 857),
            None => panic!("没有手机画面来源"),
        };

        let coords = UiCoords::load().expect("加载界面坐标");
        coords.check_client_size(1904, 857).expect("坐标表尺寸");
        let ui = MobileUi::new(coords, sim);

        lobby::return_to_select(&ui, &capture).expect("确认在关卡选择界面");
        lobby::switch_map(&ui, &capture, "银河战舰").expect("换图");
        lobby::enter_game(&ui).expect("进游戏");
        let first = wave::wait_until_visible(&capture, 9).expect("读波次");
        println!("验证成功，进场后读到波次: {}", first);
    }
}
