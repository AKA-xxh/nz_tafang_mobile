//! 延时工具模块
//!
//! 提供带日志的延时功能。
//! 就像一个「智能闹钟」，到时间了会告诉你"等了多久、在等什么"。
//!
//! 为什么要用这些函数而不是直接 thread::sleep？
//! 因为这些函数会在等待前后打印日志，方便排查问题。
//! 如果某个操作卡住了，看日志就知道"卡在等什么"。

use std::thread;
use std::time::Duration;

/// 睡眠切片长度（毫秒）
///
/// 长睡眠会被切成一片片，每片之间检查一次"是否点暂停/停止"。
/// 切片越短反应越灵敏，但多切一次就多一点点系统开销，200ms 是折中值。
const SLEEP_SLICE_MS: u64 = 200;

/// 等待指定毫秒
///
/// 暂停程序执行指定的时间。
/// 这是最基础的等待函数。
///
/// **对暂停/停止的响应**：
/// 等待期间每隔 200ms 检查一次全局开关——
/// - 点了暂停：会停在这里不动，直到点恢复
/// - 点了停止：立刻返回，让上层循环尽快走到检查点退出
///
/// 这样"等 20 分钟休息"这种长等待也能随时被打断。
///
/// # 参数
/// - `ms`: 等待的毫秒数
pub fn sleep_ms(ms: u64) {
    let mut remaining = ms;

    while remaining > 0 {
        // 暂停时阻塞在此
        crate::config::sleep_hook();

        // 已请求停止：不再等待，直接返回
        if crate::config::is_stop_requested() {
            return;
        }

        let slice = remaining.min(SLEEP_SLICE_MS);
        thread::sleep(Duration::from_millis(slice));
        remaining -= slice;
    }
}

/// 等待某个操作完成
///
/// 暂停程序并记录等待原因。
/// 用在需要等待UI响应、动画播放等场景。
///
/// # 参数
/// - `reason`: 等待原因（会打印到日志中）
/// - `ms`: 等待的毫秒数
pub fn wait_for(reason: &str, ms: u64) {
    log::debug!("等待 {}ms - {}", ms, reason);
    sleep_ms(ms);
}

/// 等待条件满足
///
/// 反复检查某个条件，直到条件满足或超时。
/// 就像反复查看"水开了没"，直到水开或者等太久放弃。
///
/// # 参数
/// - `check_fn`: 检查条件的函数，返回 true 表示条件满足
/// - `interval_ms`: 每次检查的间隔（毫秒）
/// - `timeout_ms`: 最长等待时间（毫秒）
/// - `description`: 等待描述（用于日志）
///
/// # 返回
/// 如果条件满足返回 Ok(())，超时返回 Err
pub fn wait_until<F>(
    check_fn: F,
    interval_ms: u64,
    timeout_ms: u64,
    description: &str,
) -> crate::error::AppResult<()>
where
    F: Fn() -> crate::error::AppResult<bool>,
{
    let start = std::time::Instant::now();
    let timeout = Duration::from_millis(timeout_ms);

    log::debug!("等待条件满足: {}", description);

    loop {
        if check_fn()? {
            log::debug!("条件已满足: {}", description);
            return Ok(());
        }

        if start.elapsed() > timeout {
            return Err(crate::error::AppError::Timeout {
                operation: description.to_string(),
                waited_ms: timeout_ms,
            });
        }

        sleep_ms(interval_ms);
    }
}
