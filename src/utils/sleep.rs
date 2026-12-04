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

