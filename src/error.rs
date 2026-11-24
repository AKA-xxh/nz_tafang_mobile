//! 统一错误类型定义
//!
//! 所有模块的错误都汇总到这里，方便统一处理和排查问题。
//! 就像工厂的「质检报告模板」，每种问题都有标准的格式。

use thiserror::Error;

/// 程序中所有可能的错误类型
#[derive(Error, Debug)]
pub enum AppError {
    // --- 窗口相关错误 ---
    /// 找不到游戏窗口（窗口没启动、标题不匹配等）
    #[error("找不到游戏窗口: {reason}")]
    WindowNotFound { reason: String },

    /// 窗口操作失败（移动、调整大小等）
    #[error("窗口操作失败: {operation}，原因: {reason}")]
    WindowOperationFailed { operation: String, reason: String },

    // --- 截图相关错误 ---
    /// 截图失败
    #[error("截图失败: {reason}")]
    CaptureFailed { reason: String },

    // --- 图像识别相关错误 ---
    /// 模板匹配失败（在截图中找不到目标图片）
    #[error("模板匹配失败: 在画面中找不到 {target}")]
    TemplateMatchFailed { target: String },

    /// OCR识别失败（无法读取文字）
    #[error("OCR识别失败: {reason}")]
    OcrFailed { reason: String },

    /// 颜色匹配失败（像素颜色不符合预期）
    #[error("颜色匹配失败: 预期 {expected}，实际 {actual}")]
    ColorMismatch { expected: String, actual: String },

    // --- 输入模拟相关错误 ---
    /// 鼠标操作失败
    #[error("鼠标操作失败: {operation}")]
    MouseFailed { operation: String },

    /// 键盘操作失败
    #[error("键盘操作失败: 按键 {key}")]
    KeyboardFailed { key: String },

    /// 通用输入模拟失败（SendInput调用失败）
    #[error("输入模拟失败: {reason}")]
    InputSimulationFailed { reason: String },

    // --- 配置相关错误 ---
    /// 配置文件读取失败
    #[error("配置文件读取失败: {path}，原因: {reason}")]
    ConfigLoadFailed { path: String, reason: String },

    /// 配置格式错误
    #[error("配置格式错误: {field}，原因: {reason}")]
    ConfigFormatError { field: String, reason: String },

    // --- 流程控制相关错误 ---
    /// 操作超时（等待某个状态但一直没出现）
    #[error("操作超时: {operation}，等待了 {waited_ms}ms")]
    Timeout { operation: String, waited_ms: u64 },

    /// 操作重试次数用尽
    #[error("重试失败: {operation}，已重试 {max_retries}次")]
    RetryExhausted { operation: String, max_retries: u32 },

    /// 流程中断（用户手动停止等）
    #[error("流程中断: {reason}")]
    Interrupted { reason: String },

    // --- 战斗控制相关错误 ---
    /// 无效的陷阱按键
    #[error("无效的陷阱按键: {key}，有效值为 4/5/6/7")]
    InvalidTrapKey { key: String },

    // --- 战斗结果相关错误 ---
    /// 对局失败（波次异常、检测不到波次等）
    #[error("对局失败: {reason}")]
    GameResultFailed { reason: String },

    // --- 其他错误 ---
    /// 通用IO错误
    #[error("IO错误: {0}")]
    Io(#[from] std::io::Error),

    /// JSON解析错误
    #[error("JSON解析错误: {0}")]
    Json(#[from] serde_json::Error),
}

/// 统一的结果类型，所有函数都返回这个类型
pub type AppResult<T> = Result<T, AppError>;
