//! # 日志中转站
//!
//! 程序内部到处都在用 `log::info!("...")` 写日志。这个模块在中间加了一条"传送带"，
//! 把日志收进队列，界面每帧取走一次显示到底部日志区：
//!
//! ```text
//! 业务代码 log::info!("检测到波次 3")
//!        │
//!        └──→ 中转队列 ──→ GUI 界面底部的日志区
//! ```
//!
//! 这样做的最大好处是：业务代码一行都不用改，界面就能看到全部日志。
//!
//! ## 关于控制台
//!
//! 发布版本是"窗口程序"，根本没有控制台，所以日志只有界面一个去处。
//! 开发版本（`cargo run`）额外往控制台打一份，方便在终端里对照。
//!
//! ## 关于日志量
//!
//! 默认只放行 `info` 及以上（里程碑、警告、错误）。
//! 那些"每次轮询都刷一行"的细节日志全部降级成 `debug`，
//! 被挡在门外——宏在拼接字符串之前就返回了，几乎不花时间。
//! 需要排查问题时设环境变量 `RUST_LOG=debug` 就能让它们重新出现。
//!
//! 注意：日志的"生产者"是后台自动化线程，"消费者"是界面线程。
//! 两边通过一个带锁的队列交接，队列有容量上限（满了丢最旧的），
//! 避免挂机 10 小时后日志把内存撑爆。

use log::{Level, Log, Metadata, Record};
use std::collections::VecDeque;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Mutex, OnceLock};

/// 队列最大行数（超出后丢弃最旧的）
const MAX_QUEUE_LINES: usize = 2000;

/// 是否正在收集日志（GUI 启动后才打开）
static COLLECTING: AtomicBool = AtomicBool::new(false);

/// 日志中转队列
static QUEUE: OnceLock<Mutex<VecDeque<String>>> = OnceLock::new();

/// 获取队列（首次调用时创建）
fn queue() -> &'static Mutex<VecDeque<String>> {
    QUEUE.get_or_init(|| Mutex::new(VecDeque::with_capacity(256)))
}

/// 开始收集日志（GUI 启动时调用）
pub fn attach() {
    COLLECTING.store(true, Ordering::SeqCst);
    log::info!("日志已接入界面");
}

/// 停止收集日志
#[allow(dead_code)]
pub fn detach() {
    COLLECTING.store(false, Ordering::SeqCst);
}

/// 取走队列里所有待显示的日志（GUI 每帧调用一次）
pub fn drain() -> Vec<String> {
    match queue().lock() {
        Ok(mut q) => q.drain(..).collect(),
        Err(_) => Vec::new(),
    }
}

/// 把一行日志放进队列
fn push_line(line: String) {
    // 界面还没起来时直接丢掉，省下入队和加锁的开销
    if !COLLECTING.load(Ordering::Relaxed) {
        return;
    }

    if let Ok(mut q) = queue().lock() {
        // 队列满时丢掉最旧的一行，保证内存占用有上限
        if q.len() >= MAX_QUEUE_LINES {
            q.pop_front();
        }
        q.push_back(line);
    }
}

/// 日志级别的中文标签（info 不带标签，让常用行更短）
fn level_tag(level: Level) -> &'static str {
    match level {
        Level::Error => "[错误]",
        Level::Warn => "[警告]",
        Level::Info => "",
        Level::Debug => "[调试]",
        Level::Trace => "[跟踪]",
    }
}

// ============================================================
// 日志器
// ============================================================

/// 界面日志器
///
/// 发布版本：日志只进界面队列。
/// 开发版本：日志同时进界面队列和控制台（方便 `cargo run` 时对照）。
struct GuiLogger {
    /// 复用它来解析 `RUST_LOG` 和判断某条日志该不该记
    filter: env_logger::Logger,

    /// 是否额外往控制台打一份（只有开发版本为 true）
    mirror_to_console: bool,
}

impl Log for GuiLogger {
    fn enabled(&self, metadata: &Metadata) -> bool {
        self.filter.enabled(metadata)
    }

    fn log(&self, record: &Record) {
        if !self.enabled(record.metadata()) {
            return;
        }

        // 开发版本才往控制台抄一份。发布版本没有控制台，跳过。
        if self.mirror_to_console {
            self.filter.log(record);
        }

        // 送进界面队列
        let timestamp = chrono::Local::now().format("%H:%M:%S").to_string();
        let tag = level_tag(record.level());

        let line = if tag.is_empty() {
            format!("[{}] {}", timestamp, record.args())
        } else {
            format!("[{}] {} {}", timestamp, tag, record.args())
        };

        push_line(line);
    }

    fn flush(&self) {
        self.filter.flush();
    }
}

/// 安装日志系统（程序启动时调用一次）
///
/// # 参数
/// - `default_filter`: 没设置 `RUST_LOG` 环境变量时使用的默认级别
///
/// # 返回
/// 安装是否成功。重复安装会返回 false（已被别的日志器占用）。
pub fn init(default_filter: &str) -> bool {
    let filter = env_logger::Builder::from_env(
        env_logger::Env::default().default_filter_or(default_filter),
    )
    .format_timestamp_millis()
    .build();

    // 先问清楚"最高记录到哪个级别"，装好日志器后要原样告诉 log 框架。
    // 这一步很关键：被挡掉的级别，宏在拼接字符串之前就返回了。
    let max_level = filter.filter();

    let logger = GuiLogger {
        filter,
        mirror_to_console: cfg!(debug_assertions),
    };

    if log::set_boxed_logger(Box::new(logger)).is_ok() {
        log::set_max_level(max_level);
        true
    } else {
        false
    }
}
