//! 自动化主流程（手游 ADB 版）
//!
//! 界面负责"问你要什么"，这里负责"实际怎么跑"。
//!
//! 每一局：
//! 1. 多地图模式下需要换图就先换
//! 2. 进游戏（选炼狱 → 开始 → 确认 → 按住跳过动画）
//! 3. 等波次出现
//! 4. 角色动作（可选）
//! 5. 商城选陷阱
//! 6. 开上帝视角、拉高镜头、切层
//! 7. 按波次放/拆/升级
//! 8. 等 BOSS 倒下、退回关卡选择
//!
//! 所有操作走 ADB，不占用电脑鼠标。

use crate::config as run_cfg;
use crate::error::{AppError, AppResult};
use crate::input::{self, InputProvider};
use crate::utils::sleep::sleep_ms;
use crate::window::window_manager::WindowManager;
use std::sync::Arc;

// ============================================================
// 运行模式与失败策略
// ============================================================

/// 运行模式
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RunMode {
    /// 单地图模式：一直刷同一张图
    SingleMap,
    /// 多地图轮换：按计划在多张图之间切换
    MultiMap,
}

/// 失败策略（对局失败或出错时怎么办）
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FailureStrategy {
    /// 继续：跳过这一局，接着跑下一局
    Continue,
    /// 停止：整个任务就此结束
    Stop,
    /// 重试：同一局最多重跑 2 次，还失败才跳到下一局
    Retry,
}

impl FailureStrategy {
    pub fn from_str(s: &str) -> Self {
        match s.to_lowercase().as_str() {
            "stop" => FailureStrategy::Stop,
            "retry" => FailureStrategy::Retry,
            _ => FailureStrategy::Continue,
        }
    }

    pub fn as_str(&self) -> &'static str {
        match self {
            FailureStrategy::Continue => "continue",
            FailureStrategy::Stop => "stop",
            FailureStrategy::Retry => "retry",
        }
    }
}

// ============================================================
// 任务参数
// ============================================================

/// 游戏计划中的一局
#[derive(Debug, Clone)]
pub struct PlannedGame {
    /// 地图配置文件路径（config/mobile/map/*.json）
    pub config_path: String,
    /// 这是该地图的第几局
    pub game_index: u32,
    /// 界面/日志显示用的名字
    pub map_label: String,
}

/// 自动化任务参数
#[derive(Debug, Clone)]
pub struct AutomationParams {
    /// ADB 设备号（序列号或 IP:端口）
    pub device_id: String,
    pub run_mode: RunMode,
    pub failure_strategy: FailureStrategy,
    pub game_plan: Vec<PlannedGame>,
}

impl AutomationParams {
    pub fn single_map(
        config_file: &str,
        repeat_count: u32,
        device_id: &str,
        failure_strategy: FailureStrategy,
    ) -> Self {
        let config_path = format!("{}/{}", map_dir(), config_file);
        let map_label = strip_map_label(config_file);

        let game_plan = (1..=repeat_count.max(1))
            .map(|i| PlannedGame {
                config_path: config_path.clone(),
                game_index: i,
                map_label: map_label.clone(),
            })
            .collect();

        AutomationParams {
            device_id: device_id.to_string(),
            run_mode: RunMode::SingleMap,
            failure_strategy,
            game_plan,
        }
    }

    pub fn multi_map(
        entries: &[(String, u32)],
        shuffle: bool,
        device_id: &str,
        failure_strategy: FailureStrategy,
    ) -> Self {
        if shuffle {
            log::info!("游戏计划已打乱顺序");
        }

        Self::from_plan(
            build_multi_map_plan(entries, shuffle),
            device_id,
            RunMode::MultiMap,
            failure_strategy,
        )
    }

    /// 用界面上已经摆好的计划构造参数（点开始时不能再洗牌）
    pub fn from_plan(
        game_plan: Vec<PlannedGame>,
        device_id: &str,
        run_mode: RunMode,
        failure_strategy: FailureStrategy,
    ) -> Self {
        AutomationParams {
            device_id: device_id.to_string(),
            run_mode,
            failure_strategy,
            game_plan,
        }
    }

    pub fn total_games(&self) -> u32 {
        self.game_plan.len() as u32
    }

    pub fn map_labels(&self) -> Vec<String> {
        let mut labels = Vec::new();
        for item in &self.game_plan {
            if !labels.contains(&item.map_label) {
                labels.push(item.map_label.clone());
            }
        }
        labels
    }
}

/// 手游地图配置目录
pub fn map_dir() -> &'static str {
    "config/mobile/map"
}

/// 从配置文件名提取地图名
pub fn strip_map_label(config_file: &str) -> String {
    config_file
        .replace("config/mobile/map/", "")
        .replace(".json", "")
}

/// 生成多地图执行计划
pub fn build_multi_map_plan(entries: &[(String, u32)], shuffle: bool) -> Vec<PlannedGame> {
    let mut game_plan = Vec::new();

    for (config_file, count) in entries {
        let config_path = format!("{}/{}", map_dir(), config_file);
        let map_label = strip_map_label(config_file);
        for i in 1..=(*count).max(1) {
            game_plan.push(PlannedGame {
                config_path: config_path.clone(),
                game_index: i,
                map_label: map_label.clone(),
            });
        }
    }

    if shuffle {
        use rand::seq::SliceRandom;
        let mut rng = rand::rng();
        game_plan.shuffle(&mut rng);
    }

    game_plan
}

// ============================================================
// 运行统计与进度
// ============================================================

#[derive(Debug, Clone, Default)]
pub struct RunStats {
    pub total: u32,
    pub victory: u32,
    pub defeat: u32,
    pub error: u32,
}

impl RunStats {
    pub fn finished(&self) -> u32 {
        self.victory + self.defeat + self.error
    }

    pub fn win_rate(&self) -> f64 {
        let finished = self.finished();
        if finished > 0 {
            (self.victory as f64 / finished as f64) * 100.0
        } else {
            0.0
        }
    }
}

/// 进度回调接口
pub trait Progress: Send + Sync {
    fn on_plan_ready(&self, _total_games: u32, _map_labels: &[String]) {}
    fn on_game_start(&self, _index: u32, _total: u32, _map_label: &str) {}
    fn on_game_end(&self, _index: u32, _result: &str, _stats: &RunStats) {}
    fn on_finish(&self, _stats: &RunStats, _stopped: bool) {}
}

/// 同一局最多重跑次数
const MAX_RETRY_PER_GAME: u32 = 2;

// ============================================================
// 主流程
// ============================================================

pub fn run(params: &AutomationParams, progress: &dyn Progress) -> AppResult<RunStats> {
    let total_games = params.total_games();
    if total_games == 0 {
        return Err(AppError::ConfigLoadFailed {
            path: "任务计划".to_string(),
            reason: "局数为 0，没有可执行的局".to_string(),
        });
    }
    if params.device_id.trim().is_empty() {
        return Err(AppError::InputSimulationFailed {
            reason: "没有选择设备".to_string(),
        });
    }

    log::info!("========================================");
    log::info!("游戏计划（共{}局）", total_games);
    log::info!("========================================");
    for (i, item) in params.game_plan.iter().enumerate() {
        log::info!("  第{:>2}局: {} (第{}局)", i + 1, item.map_label, item.game_index);
    }
    log::info!("失败策略: {}", params.failure_strategy.as_str());
    log::info!("========================================");

    progress.on_plan_ready(total_games, &params.map_labels());

    // 手游两套识别：Paddle 认准（波次/层按钮），Rapid 认快（商城/地图列表）
    for engine in [
        crate::ocr::OcrEngine::Paddle,
        crate::ocr::OcrEngine::PaddleRec,
        crate::ocr::OcrEngine::Rapid,
    ] {
        crate::ocr::prewarm(engine);
    }

    let wm = WindowManager::virtual_mobile(params.device_id.trim(), 1904, 857);
    let sim = input::create_adb_input(wm.clone(), 100)?;

    let mut stats = RunStats {
        total: total_games,
        ..Default::default()
    };

    log::info!("运行平台：手游（ADB 控制）");

    let outcome = run_mobile_game_loop(params, progress, &wm, sim, &mut stats);

    print_summary(&stats);

    match outcome {
        Ok(()) => {
            progress.on_finish(&stats, false);
            Ok(stats)
        }
        Err(e) if matches!(e, AppError::Interrupted { .. }) => {
            log::info!("任务已被用户停止（已执行 {} 局）", stats.finished());
            progress.on_finish(&stats, true);
            Err(e)
        }
        Err(e) => Err(e),
    }
}

fn run_mobile_game_loop(
    params: &AutomationParams,
    progress: &dyn Progress,
    wm: &WindowManager,
    sim: Arc<dyn InputProvider>,
    stats: &mut RunStats,
) -> AppResult<()> {
    let total_games = params.total_games();
    let mut last_map: Option<String> = None;

    for (plan_index, item) in params.game_plan.iter().enumerate() {
        run_cfg::checkpoint()?;

        let index = plan_index as u32 + 1;
        log::info!("===== 手游 第 {}/{} 局 =====", index, total_games);
        log::info!("  地图: {}, 第{}局", item.map_label, item.game_index);

        progress.on_game_start(index, total_games, &item.map_label);

        let config =
            crate::core::mobile::config::MobileMapConfig::load(&item.config_path)?;

        // 原规则：第一局不换图；之后只有换图时才切
        let need_switch_map = match last_map.as_deref() {
            Some(prev) => prev != config.map_name.as_str(),
            None => {
                log::info!(
                    "第一局按原规则不换图，手机应已停在「{}」的关卡选择界面",
                    config.map_name
                );
                false
            }
        };
        if need_switch_map {
            log::info!(
                "这一局换图：{} → {}",
                last_map.as_deref().unwrap_or(""),
                config.map_name
            );
        }

        let max_attempts = if params.failure_strategy == FailureStrategy::Retry {
            MAX_RETRY_PER_GAME + 1
        } else {
            1
        };

        let mut attempt = 0;
        let mut game_failed = false;

        loop {
            attempt += 1;
            if attempt > 1 {
                log::info!("重试第 {} 局（第 {} 次尝试）...", index, attempt);
            }

            match crate::core::mobile::run::run_game(
                wm,
                &config,
                sim.clone(),
                need_switch_map,
            ) {
                Ok(result) => {
                    last_map = Some(config.map_name.clone());

                    match result.as_str() {
                        "victory" => {
                            stats.victory += 1;
                            log::info!("第 {} 局：胜利！", index);
                        }
                        "defeat" => {
                            stats.defeat += 1;
                            game_failed = true;
                            log::info!("第 {} 局：失败！", index);
                        }
                        other => log::warn!("第 {} 局：未知结果 {}", index, other),
                    }

                    log::info!(
                        "累计战绩 → 胜利{}局，失败{}局，错误{}局",
                        stats.victory,
                        stats.defeat,
                        stats.error
                    );
                    progress.on_game_end(index, result.as_str(), stats);
                    break;
                }
                Err(e) => {
                    if run_cfg::is_stop_requested() || matches!(e, AppError::Interrupted { .. }) {
                        return Err(run_cfg::stop_error());
                    }

                    stats.error += 1;
                    game_failed = true;
                    log::error!(
                        "第 {} 局：执行失败: {}（累计：胜利{}局，失败{}局，错误{}局）",
                        index,
                        e,
                        stats.victory,
                        stats.defeat,
                        stats.error
                    );
                    progress.on_game_end(index, "error", stats);

                    if attempt >= max_attempts {
                        break;
                    }
                    log::info!("准备重试（最多重试 {} 次）", MAX_RETRY_PER_GAME);
                    run_cfg::sleep_interruptible_secs(5)?;
                }
            }
        }

        if game_failed && params.failure_strategy == FailureStrategy::Stop {
            log::info!("失败策略为 stop，停止执行");
            break;
        }

        if plan_index + 1 < params.game_plan.len() {
            log::debug!("准备下一局...");
            sleep_ms(2000);
        }
    }

    Ok(())
}

fn print_summary(stats: &RunStats) {
    log::info!("===== 执行统计 =====");
    log::info!("计划局数: {}", stats.total);
    log::info!("已执行局数: {}", stats.finished());
    log::info!("胜利: {} 局", stats.victory);
    log::info!("失败: {} 局", stats.defeat);
    log::info!("错误: {} 局", stats.error);

    if stats.finished() > 0 {
        log::info!("成功率: {:.1}%", stats.win_rate());
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_mobile_map_path_points_at_a_real_file() {
        let params = AutomationParams::single_map(
            "银河战舰.json",
            1,
            "emulator-5554",
            FailureStrategy::Continue,
        );

        let path = &params.game_plan[0].config_path;
        assert!(
            std::path::Path::new(path).exists(),
            "手游地图路径 {} 在磁盘上找不到",
            path
        );
    }

    #[test]
    fn test_single_map_plan() {
        let params = AutomationParams::single_map(
            "空间站.json",
            3,
            "emulator-5554",
            FailureStrategy::Continue,
        );

        assert_eq!(params.total_games(), 3);
        assert_eq!(params.run_mode, RunMode::SingleMap);
        assert_eq!(params.map_labels(), vec!["空间站".to_string()]);

        for (i, item) in params.game_plan.iter().enumerate() {
            assert_eq!(item.config_path, "config/mobile/map/空间站.json");
            assert_eq!(item.map_label, "空间站");
            assert_eq!(item.game_index, i as u32 + 1);
        }
    }

    #[test]
    fn test_single_map_zero_count() {
        let params = AutomationParams::single_map(
            "空间站.json",
            0,
            "emulator-5554",
            FailureStrategy::Continue,
        );
        assert_eq!(params.total_games(), 1);
    }

    #[test]
    fn test_multi_map_plan_in_order() {
        let entries = vec![
            ("空间站.json".to_string(), 2),
            ("联盟大厦.json".to_string(), 3),
        ];

        let params = AutomationParams::multi_map(
            &entries,
            false,
            "emulator-5554",
            FailureStrategy::Stop,
        );

        assert_eq!(params.total_games(), 5);
        assert_eq!(params.run_mode, RunMode::MultiMap);
        assert_eq!(params.failure_strategy, FailureStrategy::Stop);

        let labels: Vec<&str> = params
            .game_plan
            .iter()
            .map(|item| item.map_label.as_str())
            .collect();
        assert_eq!(
            labels,
            vec!["空间站", "空间站", "联盟大厦", "联盟大厦", "联盟大厦"]
        );

        assert_eq!(params.game_plan[0].game_index, 1);
        assert_eq!(params.game_plan[1].game_index, 2);
        assert_eq!(params.game_plan[2].game_index, 1);
        assert_eq!(params.game_plan[4].game_index, 3);
    }

    #[test]
    fn test_multi_map_plan_shuffled_keeps_all_games() {
        let entries = vec![
            ("空间站.json".to_string(), 4),
            ("失落游轮.json".to_string(), 3),
        ];

        let params = AutomationParams::multi_map(
            &entries,
            true,
            "emulator-5554",
            FailureStrategy::Continue,
        );

        assert_eq!(params.total_games(), 7);

        let mut picked: Vec<(String, u32)> = params
            .game_plan
            .iter()
            .map(|item| (item.map_label.clone(), item.game_index))
            .collect();
        picked.sort();

        let mut expected = vec![
            ("空间站".to_string(), 1),
            ("空间站".to_string(), 2),
            ("空间站".to_string(), 3),
            ("空间站".to_string(), 4),
            ("失落游轮".to_string(), 1),
            ("失落游轮".to_string(), 2),
            ("失落游轮".to_string(), 3),
        ];
        expected.sort();

        assert_eq!(picked, expected);
    }

    #[test]
    fn test_from_plan_keeps_exact_order() {
        let fixed_plan = vec![
            PlannedGame {
                config_path: "config/mobile/map/失落游轮.json".to_string(),
                game_index: 2,
                map_label: "失落游轮".to_string(),
            },
            PlannedGame {
                config_path: "config/mobile/map/空间站.json".to_string(),
                game_index: 1,
                map_label: "空间站".to_string(),
            },
            PlannedGame {
                config_path: "config/mobile/map/失落游轮.json".to_string(),
                game_index: 1,
                map_label: "失落游轮".to_string(),
            },
        ];

        let params = AutomationParams::from_plan(
            fixed_plan.clone(),
            "emulator-5554",
            RunMode::MultiMap,
            FailureStrategy::Continue,
        );

        assert_eq!(params.total_games(), 3);
        assert_eq!(params.run_mode, RunMode::MultiMap);

        for (got, want) in params.game_plan.iter().zip(fixed_plan.iter()) {
            assert_eq!(got.map_label, want.map_label);
            assert_eq!(got.game_index, want.game_index);
            assert_eq!(got.config_path, want.config_path);
        }
    }

    #[test]
    fn test_build_multi_map_plan_matches_multi_map() {
        let entries = vec![
            ("空间站.json".to_string(), 2),
            ("联盟大厦.json".to_string(), 3),
        ];

        let preview = build_multi_map_plan(&entries, false);
        let params = AutomationParams::multi_map(
            &entries,
            false,
            "emulator-5554",
            FailureStrategy::Continue,
        );

        let preview_tuples: Vec<(String, u32)> = preview
            .iter()
            .map(|g| (g.map_label.clone(), g.game_index))
            .collect();
        let plan_tuples: Vec<(String, u32)> = params
            .game_plan
            .iter()
            .map(|g| (g.map_label.clone(), g.game_index))
            .collect();

        assert_eq!(preview_tuples, plan_tuples);
    }

    #[test]
    fn test_map_labels_dedup() {
        let entries = vec![
            ("空间站.json".to_string(), 1),
            ("失落游轮.json".to_string(), 1),
            ("空间站.json".to_string(), 1),
        ];

        let params = AutomationParams::multi_map(
            &entries,
            false,
            "emulator-5554",
            FailureStrategy::Continue,
        );

        assert_eq!(
            params.map_labels(),
            vec!["空间站".to_string(), "失落游轮".to_string()]
        );
    }

    #[test]
    fn test_failure_strategy_parsing() {
        assert_eq!(
            FailureStrategy::from_str("continue"),
            FailureStrategy::Continue
        );
        assert_eq!(FailureStrategy::from_str("stop"), FailureStrategy::Stop);
        assert_eq!(FailureStrategy::from_str("retry"), FailureStrategy::Retry);
        assert_eq!(FailureStrategy::from_str("STOP"), FailureStrategy::Stop);
        assert_eq!(
            FailureStrategy::from_str("whatever"),
            FailureStrategy::Continue
        );
        assert_eq!(FailureStrategy::Retry.as_str(), "retry");
    }

    #[test]
    fn test_run_stats_win_rate() {
        let mut stats = RunStats::default();
        assert_eq!(stats.finished(), 0);
        assert_eq!(stats.win_rate(), 0.0);

        stats.victory = 3;
        stats.defeat = 1;
        assert_eq!(stats.finished(), 4);
        assert_eq!(stats.win_rate(), 75.0);
    }
}
