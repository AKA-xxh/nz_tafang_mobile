//! # 角色动作模块
//!
//! 在游戏已加载完成后，让角色执行一些动作（如移动、跳跃等）。
//! 通过配置文件定义动作序列，灵活控制角色行为。
//!
//! 通俗解释：就像你进入游戏后手动按WASD移动、按空格跳跃一样，这个模块帮你自动完成。

use crate::error::AppError;
use crate::input::{GameKey, InputProvider};
use serde::Deserialize;
use std::sync::Arc;
use std::thread;
use std::time::Duration;

// ============================================================
// 可配置常量（方便后续校准）
// ============================================================

/// 连续空格之间的间隔（毫秒）
const SPACE_INTERVAL_MS: u64 = 650;

// ============================================================
// 配置文件结构
// ============================================================

/// 角色动作配置
#[derive(Debug, Deserialize, Clone)]
pub struct ActionConfig {
    /// 按键名称（w/s/a/d/space）
    pub key: String,
    /// 移动时间（毫秒），仅对 WASD 有效
    #[serde(default)]
    pub duration: Option<u64>,
    /// 按键次数，仅对 space 有效
    #[serde(default)]
    pub count: Option<u32>,
    /// 跳跃延迟时间（毫秒），仅对 space 有效
    /// 表示在移动多少ms后开始跳跃
    #[serde(default)]
    pub delay: Option<u64>,
}

// ============================================================
// 角色动作执行器
// ============================================================

/// 角色动作执行器
///
/// 持有 InputProvider，负责执行角色动作序列。
pub struct CharacterAction {
    sim: Arc<dyn InputProvider>,
}

impl CharacterAction {
    /// 创建角色动作执行器
    ///
    /// # 参数
    /// - sim: 共享的输入提供者实例
    pub fn new(sim: Arc<dyn InputProvider>) -> Result<Self, AppError> {
        log::info!("角色动作执行器已创建");
        Ok(CharacterAction { sim })
    }

    /// 执行角色动作序列
    ///
    /// # 参数
    /// - actions: 动作配置列表
    ///
    /// 说明：移动动作（WASD）和跳跃动作（Space）会同时执行，
    /// 即边移动边跳跃，而不是依次执行。
    pub fn execute_actions(&self, actions: &[ActionConfig]) -> Result<(), AppError> {
        log::info!("===== 开始执行角色动作（{}个动作）=====", actions.len());

        // 分离移动动作和跳跃动作
        let move_actions: Vec<&ActionConfig> = actions.iter()
            .filter(|a| matches!(a.key.as_str(), "w" | "s" | "a" | "d"))
            .collect();

        let space_actions: Vec<&ActionConfig> = actions.iter()
            .filter(|a| a.key == "space")
            .collect();

        // 如果同时有移动和跳跃动作，则同时执行
        if !move_actions.is_empty() && !space_actions.is_empty() {
            log::info!("检测到移动和跳跃动作，将同时执行");

            // 执行移动动作（同时执行跳跃动作）
            for move_action in &move_actions {
                self.execute_move_with_space(move_action, &space_actions)?;
            }
        } else {
            // 只有移动或只有跳跃，依次执行
            for (i, action) in actions.iter().enumerate() {
                log::info!("执行第 {}/{} 个动作: {}", i + 1, actions.len(), action.key);

                match action.key.as_str() {
                    "w" | "s" | "a" | "d" => {
                        self.execute_move_action(action)?;
                    }
                    "space" => {
                        self.execute_space_action(action)?;
                    }
                    _ => {
                        log::warn!("未知的按键: {}，跳过", action.key);
                    }
                }

                // 动作之间的间隔
                thread::sleep(Duration::from_millis(200));
            }
        }

        log::info!("===== 角色动作执行完成 =====");
        Ok(())
    }

    /// 执行移动动作（同时执行跳跃动作）
    fn execute_move_with_space(&self, move_action: &ActionConfig, space_actions: &[&ActionConfig]) -> Result<(), AppError> {
        let key = match move_action.key.as_str() {
            "w" => GameKey::W,
            "s" => GameKey::S,
            "a" => GameKey::A,
            "d" => GameKey::D,
            _ => return Ok(()),
        };

        let duration = move_action.duration.unwrap_or(1000); // 默认1000ms
        log::info!("  同时执行: 长按{}键 {}ms + 跳跃{}次", move_action.key, duration, space_actions.len());

        // 1. 按下移动键（不松开）
        self.sim.send_key_event(key.vk_code(), false)?;

        // 2. 计算跳跃延迟时间（取第一个space动作的delay）
        let delay = space_actions.first()
            .and_then(|a| a.delay)
            .unwrap_or(0);

        // 3. 等待跳跃延迟时间
        if delay > 0 {
            log::info!("    等待跳跃延迟 {}ms", delay);
            thread::sleep(Duration::from_millis(delay));
        }

        // 4. 执行跳跃动作
        for space_action in space_actions {
            let count = space_action.count.unwrap_or(1);
            for i in 0..count {
                log::info!("    按空格第 {}/{} 次", i + 1, count);
                self.sim.press_key(GameKey::Space)?;

                // 连续空格之间的间隔
                if i < count - 1 {
                    thread::sleep(Duration::from_millis(SPACE_INTERVAL_MS));
                }
            }
        }

        // 5. 计算跳跃花费的时间
        let space_time: u64 = space_actions.iter()
            .map(|a| {
                let count = a.count.unwrap_or(1) as u64;
                count * 100 + (count - 1) * SPACE_INTERVAL_MS
            })
            .sum();

        // 6. 等待剩余移动时间（总时间 - 延迟时间 - 跳跃时间）
        let remaining_time = duration.saturating_sub(delay).saturating_sub(space_time);
        if remaining_time > 0 {
            log::info!("    等待剩余移动时间 {}ms", remaining_time);
            thread::sleep(Duration::from_millis(remaining_time));
        }

        // 7. 松开移动键
        self.sim.send_key_event(key.vk_code(), true)?;

        Ok(())
    }

    /// 执行移动动作（WASD）
    fn execute_move_action(&self, action: &ActionConfig) -> Result<(), AppError> {
        let key = match action.key.as_str() {
            "w" => GameKey::W,
            "s" => GameKey::S,
            "a" => GameKey::A,
            "d" => GameKey::D,
            _ => return Ok(()),
        };

        let duration = action.duration.unwrap_or(1000); // 默认1000ms
        log::info!("  长按{}键 {}ms", action.key, duration);
        self.sim.hold_key(key, duration)?;

        Ok(())
    }

    /// 执行空格动作
    fn execute_space_action(&self, action: &ActionConfig) -> Result<(), AppError> {
        let count = action.count.unwrap_or(1); // 默认1次
        log::info!("  按空格键 {}次", count);

        for i in 0..count {
            log::info!("    按空格第 {}/{} 次", i + 1, count);
            self.sim.press_key(GameKey::Space)?;

            // 连续空格之间的间隔
            if i < count - 1 {
                thread::sleep(Duration::from_millis(SPACE_INTERVAL_MS));
            }
        }

        Ok(())
    }

    /// 运行测试
    pub fn run_test(&self) -> Result<(), AppError> {
        println!("\n===== 角色动作测试 =====\n");

        let test_actions = vec![
            ActionConfig {
                key: "w".to_string(),
                duration: Some(3000),
                count: None,
                delay: None,
            },
            ActionConfig {
                key: "space".to_string(),
                duration: None,
                count: Some(2),
                delay: Some(1000),
            },
        ];

        println!("测试动作序列：");
        for action in &test_actions {
            println!("  - {} (duration: {:?}, count: {:?}, delay: {:?})", action.key, action.duration, action.count, action.delay);
        }
        println!();

        self.execute_actions(&test_actions)?;

        println!("\n===== 角色动作测试完成 =====\n");
        Ok(())
    }
}
