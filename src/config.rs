//! 运行配置与流程控制
//!
//! 只保留手游端用得到的部分：
//! - 安放建筑速度（界面滑块）
//! - 停止 / 暂停 / F12 紧急停止
//!
//! 地图、波次、陷阱坐标这些"每张地图不同"的配置仍放在
//! `config/mobile/map/*.json` 里。

use crate::error::{AppError, AppResult};
use std::sync::atomic::{AtomicBool, Ordering};
#[cfg(test)]
use std::sync::Mutex;
use std::sync::{OnceLock, RwLock};
use std::thread;
use std::time::Duration;

// ============================================================
// 运行配置
// ============================================================

/// 全局运行配置
#[derive(Debug, Clone)]
pub struct RuntimeConfig {
    /// 安放建筑速度倍率
    ///
    /// 1.0 = 原始速度；2.0 = 快一倍（等待时间减半）；0.5 = 慢一半。
    /// 只影响"安放建筑"这一串动作里的等待。
    pub place_speed: f64,
}

impl Default for RuntimeConfig {
    fn default() -> Self {
        RuntimeConfig { place_speed: 1.0 }
    }
}

static CONFIG: OnceLock<RwLock<RuntimeConfig>> = OnceLock::new();

fn store() -> &'static RwLock<RuntimeConfig> {
    CONFIG.get_or_init(|| RwLock::new(RuntimeConfig::default()))
}

/// 设置全局运行配置（启动任务前调用一次）
pub fn set_runtime_config(config: RuntimeConfig) {
    if let Ok(mut guard) = store().write() {
        *guard = config;
    }
}

/// 当前安放建筑速度倍率
pub fn place_speed() -> f64 {
    store()
        .read()
        .map(|c| c.place_speed)
        .unwrap_or(1.0)
        .clamp(0.2, 3.0)
}

/// 把"安放建筑"里的一个毫秒等待按倍率换算
pub fn scale_place_ms(ms: u64) -> u64 {
    if ms == 0 {
        return 0;
    }
    ((ms as f64) / place_speed()).round().max(1.0) as u64
}

// ============================================================
// 流程控制（停止 / 暂停）
// ============================================================

static STOP_REQUESTED: AtomicBool = AtomicBool::new(false);
static PAUSED: AtomicBool = AtomicBool::new(false);

/// 请求停止自动化任务
pub fn request_stop() {
    STOP_REQUESTED.store(true, Ordering::SeqCst);
    PAUSED.store(false, Ordering::SeqCst);
    log::info!("已请求停止");
}

/// 清除停止标记（开始新一轮任务前调用）
pub fn reset_control() {
    STOP_REQUESTED.store(false, Ordering::SeqCst);
    PAUSED.store(false, Ordering::SeqCst);
}

pub fn is_stop_requested() -> bool {
    STOP_REQUESTED.load(Ordering::SeqCst)
}

pub fn set_paused(paused: bool) {
    PAUSED.store(paused, Ordering::SeqCst);
}

pub fn is_paused() -> bool {
    PAUSED.load(Ordering::SeqCst)
}

// ============================================================
// 全局快捷键的"待命"开关
// ============================================================

static HOTKEY_ARMED: AtomicBool = AtomicBool::new(false);

pub fn set_hotkey_armed(armed: bool) {
    HOTKEY_ARMED.store(armed, Ordering::SeqCst);
}

pub fn is_hotkey_armed() -> bool {
    HOTKEY_ARMED.load(Ordering::SeqCst)
}

// ============================================================
// 测试用的排队锁
// ============================================================

#[cfg(test)]
pub static TEST_GUARD: Mutex<()> = Mutex::new(());

#[cfg(test)]
pub fn lock_test_guard() -> std::sync::MutexGuard<'static, ()> {
    TEST_GUARD.lock().unwrap_or_else(|e| e.into_inner())
}

/// 生成"被停止打断"的错误
pub fn stop_error() -> AppError {
    AppError::Interrupted {
        reason: "用户请求停止".to_string(),
    }
}

/// 检查点：每个关键节点调用一次
pub fn checkpoint() -> AppResult<()> {
    while is_paused() && !is_stop_requested() {
        thread::sleep(Duration::from_millis(100));
    }

    if is_stop_requested() {
        return Err(stop_error());
    }

    Ok(())
}

/// 睡眠钩子：所有"可被打断的等待"都会经过这里
pub fn sleep_hook() {
    while is_paused() && !is_stop_requested() {
        thread::sleep(Duration::from_millis(100));
    }
}

/// 可被暂停/停止打断的休眠
pub fn sleep_interruptible(ms: u64) -> AppResult<()> {
    const SLICE_MS: u64 = 200;

    let mut remaining = ms;
    while remaining > 0 {
        checkpoint()?;
        let slice = remaining.min(SLICE_MS);
        thread::sleep(Duration::from_millis(slice));
        remaining -= slice;
    }

    Ok(())
}

pub fn sleep_interruptible_secs(secs: u64) -> AppResult<()> {
    sleep_interruptible(secs.saturating_mul(1000))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::mpsc;

    #[test]
    fn test_place_speed_scaling() {
        let _guard = lock_test_guard();

        let mut cfg = RuntimeConfig::default();
        cfg.place_speed = 1.0;
        set_runtime_config(cfg.clone());
        assert_eq!(scale_place_ms(600), 600);

        cfg.place_speed = 2.0;
        set_runtime_config(cfg.clone());
        assert_eq!(scale_place_ms(600), 300);

        cfg.place_speed = 0.5;
        set_runtime_config(cfg.clone());
        assert_eq!(scale_place_ms(600), 1200);

        // 被压到 0 的等待至少保留 1ms
        cfg.place_speed = 3.0;
        set_runtime_config(cfg.clone());
        assert_eq!(scale_place_ms(1), 1);

        set_runtime_config(RuntimeConfig::default());
    }

    /// 停止与暂停开关
    #[test]
    fn test_stop_and_pause_switch() {
        let _guard = lock_test_guard();

        reset_control();
        assert!(!is_stop_requested());
        assert!(!is_paused());
        assert!(checkpoint().is_ok());

        set_paused(true);
        let (tx, rx) = mpsc::channel();
        let handle = thread::spawn(move || {
            let _ = tx.send(checkpoint().is_ok());
        });

        assert!(
            rx.recv_timeout(Duration::from_millis(200)).is_err(),
            "暂停后检查点不应立即返回"
        );

        set_paused(false);
        assert_eq!(
            rx.recv_timeout(Duration::from_millis(2000)).unwrap(),
            true,
            "恢复后检查点应放行"
        );
        handle.join().unwrap();

        set_paused(true);
        request_stop();
        assert!(is_stop_requested());
        assert!(!is_paused(), "请求停止时应自动解除暂停");

        match checkpoint() {
            Err(AppError::Interrupted { .. }) => {}
            other => panic!("停止后检查点应返回中断错误，实际: {:?}", other),
        }

        reset_control();
        assert!(checkpoint().is_ok());
    }
}
