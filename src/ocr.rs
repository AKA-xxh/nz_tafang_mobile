//! # 文字识别（OCR）通道
//!
//! 波次检测、胜负判定、大厅判定、陷阱选择，全都靠"看屏幕上的字"。
//!
//! 手游用两套引擎，都跑在常驻的 Python 进程里（脚本见 `tools/ocr_server.py`）：
//! - **PaddleOCR**：波次、层按钮、BOSS 名这些小块文字，认得准
//! - **RapidOCR**：商城、地图列表这种大段文字，认得快
//!
//! ## 为什么要"常驻"
//!
//! 老做法是"认一次字就起一个 Python 进程、认完就关"。
//! 实测每次要 1.26 秒，其中真正在认字只有 0.25 秒：
//! 剩下 1 秒全花在"开进程 + 把模型装进内存 + 第一次推理热身"上。
//! 就像每次要用翻译都临时去雇一个，等他赶到才开始翻译。
//!
//! 所以这里改成常驻：进程开着不动，模型装一次就一直在内存里。
//! 实测待命就绪要 0.74 秒，之后每次识别 **0.2 秒左右**，快了约 5 倍。
//!
//! ## 怎么通信
//!
//! 父（Rust）往子进程的标准输入写一行图片路径，子进程认完写回一行 JSON。
//! 协议细节写在 `tools/ocr_server.py` 的注释里。
//!
//! ## 兜底
//!
//! 常驻进程可能因为各种原因挂掉（Python 环境坏了、脚本被删了……）。
//! 所以每次识别失败都会自动重开一次；还是不行就退回"老办法"——
//! 起一次性进程跑 `tools/ocr_script.py`。宁可慢，不能让功能整个失效。

use crate::error::{AppError, AppResult};
use image::RgbaImage;
use std::io::{BufRead, BufReader, Write};
use std::os::windows::process::CommandExt;
use std::process::{Child, ChildStdin, Command, Stdio};
use std::sync::mpsc::{channel, Receiver, RecvTimeoutError};
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant};

// ============================================================
// 对外类型
// ============================================================

/// 识别出来的一个文字块
#[derive(Debug, Clone, PartialEq)]
pub struct OcrText {
    /// 认出来的文字
    pub text: String,
    /// 认出来的把握（0~1，越大越有把握）
    pub confidence: f64,
    /// 文字块中心点在本张图里的横坐标
    pub center_x: i32,
    /// 文字块中心点在本张图里的纵坐标
    pub center_y: i32,
    /// 文字块宽度（像素，老版本识别脚本可能不给，默认 0）
    pub width: i32,
    /// 文字块高度（像素，老版本识别脚本可能不给，默认 0）
    pub height: i32,
}

// ============================================================
// 常量
// ============================================================

/// 等识别进程"待命就绪"的最长时间
///
/// 冷启动要加载模型，机器忙的时候会慢一些，给足 60 秒。
/// 超时只意味着一件事：这次用不了常驻，退回老办法。
const START_TIMEOUT: Duration = Duration::from_secs(60);

/// 单次识别的等待上限
///
/// 正常 0.2 秒就回来了，30 秒还没动静说明它卡死了——
/// 与其让整个脚本在这儿干等，不如判它死、重开一个。
const REQUEST_TIMEOUT: Duration = Duration::from_secs(30);

/// 识别用的临时图片文件名
///
/// 识别是"父程序把截图存成文件、子进程去读"这种方式，所以需要一个中转文件。
/// 全程只有一条线在调识别（跑游戏那条线），固定用一个名字就够了。
const TEMP_IMAGE: &str = "temp_ocr_input.png";

/// 常驻识别服务（优先用 exe，没有就用 Python 脚本）
const SERVER_EXE: &str = "tools/ocr_server.exe";
const SERVER_PY: &str = "tools/ocr_server.py";

/// 兜底用的一次性脚本（老做法：起一个进程认一张图）
const ONESHOT_EXE: &str = "tools/ocr_script.exe";
const ONESHOT_PY: &str = "tools/ocr_script.py";

/// 让子进程不要弹黑框
///
/// 不写这个的话，将来程序本身改成"纯窗口程序"之后，
/// 每起一次 Python 就会在屏幕上闪一个黑色命令行窗口。
const CREATE_NO_WINDOW: u32 = 0x0800_0000;

/// 找程序自带的工具文件
///
/// 绿色版双击运行时，工作目录不一定是程序所在目录（比如从快捷方式启动），
/// 所以先按当前目录找，找不到再按 exe 所在目录找一遍。
fn tool_path(rel: &str) -> std::path::PathBuf {
    let direct = std::path::PathBuf::from(rel);
    if direct.exists() {
        return direct;
    }
    if let Ok(exe) = std::env::current_exe() {
        if let Some(dir) = exe.parent() {
            let beside = dir.join(rel);
            if beside.exists() {
                return beside;
            }
        }
    }
    direct
}

/// 起 Python 的命令
///
/// 绿色版把解释器放在 exe 旁边的 `python/` 里，优先用它；
/// 开发机上没有这个目录，就退回系统 PATH 里的 `python`。
/// 同时把 PaddleOCR 的模型缓存指到随包的 `ocr_models/`，
/// 这样新电脑第一次识别也不需要联网下载模型。
fn python_command() -> Command {
    let bundled = std::env::current_exe().ok().and_then(|exe| {
        let p = exe.parent()?.join("python").join("python.exe");
        p.is_file().then_some(p)
    });

    let mut command = match bundled {
        Some(python) => Command::new(python),
        None => Command::new("python"),
    };

    // 中文识别结果是按 UTF-8 回传的，别让 Windows 默认代码页搅局
    command.env("PYTHONIOENCODING", "utf-8");

    if let Ok(exe) = std::env::current_exe() {
        if let Some(dir) = exe.parent() {
            let cache = dir.join("ocr_models");
            if cache.is_dir() {
                command.env("PADDLE_PDX_CACHE_HOME", &cache);
                // 模型已经在本地，跳过联网检查，断网也能秒起
                command.env("PADDLE_PDX_DISABLE_MODEL_SOURCE_CHECK", "True");
            }
        }
    }

    command
}

// ============================================================
// 对外接口
// ============================================================

/// 识别一张已经截好的图（用默认的轻快那套）
///
/// 内部负责：存临时文件 → 调用识别 → 删掉临时文件。
pub fn recognize_image(image: &RgbaImage) -> AppResult<Vec<OcrText>> {
    recognize_image_with(OcrEngine::Rapid, image)
}

/// 识别一张已经截好的图，指定用哪套引擎
///
/// 两套引擎各有一个常驻进程，用哪套由调用方说了算：
/// 固定小图（波次、层按钮）用 `PaddleRec`；商城那种一大片、位置不固定的，用 `Rapid`。
pub fn recognize_image_with(engine: OcrEngine, image: &RgbaImage) -> AppResult<Vec<OcrText>> {
    image
        .save(TEMP_IMAGE)
        .map_err(|e| AppError::OcrFailed {
            reason: format!("保存临时截图失败: {}", e),
        })?;

    let result = recognize_file_with(engine, TEMP_IMAGE);

    let _ = std::fs::remove_file(TEMP_IMAGE);

    result
}

/// 识别一张图片文件，指定用哪套引擎
pub fn recognize_file_with(engine: OcrEngine, image_path: &str) -> AppResult<Vec<OcrText>> {
    let mut guard = service_for(engine).lock().unwrap_or_else(|e| e.into_inner());

    // 1. 这套引擎的常驻进程还没开 → 开一个
    if guard.is_none() {
        *guard = OcrService::start(engine);
    }

    // 2. 用常驻进程认
    if let Some(svc) = guard.as_mut() {
        if let Ok(texts) = svc.recognize(image_path) {
            return Ok(texts);
        }

        // 3. 失败（多半是它挂了）→ 丢掉重开一个再试一次
        log::warn!("{} 的常驻识别进程出问题，重开一个再试", engine.name());
        *guard = OcrService::start(engine);
        if let Some(svc) = guard.as_mut() {
            if let Ok(texts) = svc.recognize(image_path) {
                return Ok(texts);
            }
        }
        *guard = None;
    }

    // 4. 还是不行 → 退回老办法（每次起一个新进程），宁可慢也别让功能失效
    log::warn!("常驻识别用不了，退回「一次性识别」");
    oneshot_recognize(image_path)
}

/// 取某套引擎的常驻进程槽
///
/// 两套引擎各有各的槽：它们要同时待命（手游一边用认得准那套看波次、
/// 一边用轻快那套翻商城），共用一份的话会互相把对方的进程顶掉。
fn service_for(engine: OcrEngine) -> &'static Mutex<Option<OcrService>> {
    static RAPID: OnceLock<Mutex<Option<OcrService>>> = OnceLock::new();
    static PADDLE_REC: OnceLock<Mutex<Option<OcrService>>> = OnceLock::new();
    static PADDLE: OnceLock<Mutex<Option<OcrService>>> = OnceLock::new();

    match engine {
        OcrEngine::Rapid => RAPID.get_or_init(|| Mutex::new(None)),
        OcrEngine::PaddleRec => PADDLE_REC.get_or_init(|| Mutex::new(None)),
        OcrEngine::Paddle => PADDLE.get_or_init(|| Mutex::new(None)),
    }
}

/// 提前把某套引擎的识别进程和模型准备好（在后台悄悄做）
///
/// 模型加载 + 热身，轻快那套要 0.7 秒，PaddleOCR 更久。放在"跑到要用之前"
/// 的这段时间里悄悄做完，真正要用的时候就已经是热的了。
pub fn prewarm(engine: OcrEngine) {
    std::thread::Builder::new()
        .name(format!("ocr-prewarm-{}", engine.name()))
        .spawn(move || {
            let mut guard = service_for(engine).lock().unwrap_or_else(|e| e.into_inner());
            if guard.is_none() {
                log::info!("正在后台准备识别进程（引擎: {}）...", engine.name());
                *guard = OcrService::start(engine);
            }
        })
        .ok();
}

// ============================================================
// 用哪套识别引擎
// ============================================================

/// 识别引擎
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OcrEngine {
    /// 轻快那套（RapidOCR）：带检测和识别，商城、地图列表在用
    Rapid,
    /// PaddleOCR 的识别模型（只识别，不找字）
    ///
    /// 层按钮、经典模式这些位置是固定的，调用方已经裁好了，
    /// 直接把整块当一行来认。小图一次约 0.03 秒。
    PaddleRec,
    /// PaddleOCR 完整版（先找字再识别）
    ///
    /// 波次那块数字小，识别-only 偶尔会把 2 认成 7；波次用完整版更稳。
    /// 小图一次约 0.55 秒。
    Paddle,
}

impl OcrEngine {
    /// 给人看的名字（日志里用）
    pub fn name(&self) -> &'static str {
        match self {
            OcrEngine::Rapid => "RapidOCR",
            OcrEngine::PaddleRec => "PaddleOCR（只识别）",
            OcrEngine::Paddle => "PaddleOCR（带检测）",
        }
    }

    /// 传给识别脚本的命令行参数
    fn arg(&self) -> &'static str {
        match self {
            OcrEngine::Rapid => "rapid",
            OcrEngine::PaddleRec => "paddle_rec",
            OcrEngine::Paddle => "paddle",
        }
    }
}

// ============================================================
// 常驻进程
// ============================================================

/// 识别进程回话的三种可能
#[derive(Debug)]
enum OcrMessage {
    /// "我准备好了"（只在开头发一次）
    Ready,
    /// 认出来的结果
    Texts(Vec<OcrText>),
    /// 它那边出错了
    Failed(String),
}

/// 常驻识别进程
struct OcrService {
    /// 子进程句柄（卡死的时候用来杀掉它）
    child: Child,
    /// 往它嘴里喂图片路径
    stdin: ChildStdin,
    /// 它的回话从这条管道过来（由一个专门的读线程送进来）
    ///
    /// 为什么不让主线程直接读它的输出：直接读会一直等，
    /// 万一它卡死了，整个脚本就跟着卡死。用"读线程 + 带超时的收信"，
    /// 超时了我们能主动把它杀掉重来。
    responses: Receiver<OcrMessage>,
}

impl OcrService {
    /// 启动常驻进程，并等它把模型加载好
    ///
    /// 起不来（没装 Python、没装识别库、脚本被删了……）返回 None，
    /// 调用方会退回一次性方案。
    fn start(engine: OcrEngine) -> Option<OcrService> {
        let server_exe = tool_path(SERVER_EXE);
        let server_py = tool_path(SERVER_PY);

        let mut command = if matches!(engine, OcrEngine::PaddleRec | OcrEngine::Paddle) {
            // PaddleOCR 只识别那套只有 Python 脚本这一份：
            // 打包好的 exe 里装的是轻快那套，命令行参数它不认，所以直接走脚本
            if !server_py.exists() {
                log::warn!("手游要走 PaddleOCR，但没找到 {}", SERVER_PY);
                return None;
            }
            let mut c = python_command();
            c.arg(&server_py).arg(engine.arg());
            c
        } else if server_exe.exists() {
            Command::new(server_exe)
        } else if server_py.exists() {
            let mut c = python_command();
            c.arg(&server_py).arg(engine.arg());
            c
        } else {
            log::warn!("没找到 {} 或 {}，识别只能用老办法", SERVER_EXE, SERVER_PY);
            return None;
        };

        let spawned = command
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .creation_flags(CREATE_NO_WINDOW)
            .spawn();

        let mut child = match spawned {
            Ok(c) => c,
            Err(e) => {
                log::warn!("识别进程启动失败: {}", e);
                return None;
            }
        };

        let stdin = child.stdin.take()?;
        let stdout = child.stdout.take()?;

        // 它的报错信息单独一条线排掉，免得管道塞满把它自己卡住
        if let Some(stderr) = child.stderr.take() {
            std::thread::spawn(move || {
                for line in BufReader::new(stderr).lines().map_while(Result::ok) {
                    log::debug!("[识别进程] {}", line);
                }
            });
        }

        // 读线程：它每回一行，就翻译成消息送过来
        let (tx, responses) = channel();
        std::thread::spawn(move || {
            for line in BufReader::new(stdout).lines() {
                let line = match line {
                    Ok(l) => l,
                    Err(e) => {
                        let _ = tx.send(OcrMessage::Failed(format!("读取识别结果失败: {}", e)));
                        return;
                    }
                };

                // 认不出来的行（比如启动期的提示）直接丢掉，别当成结果
                if let Some(msg) = parse_message(&line) {
                    let _ = tx.send(msg);
                }
            }

            // 读到头说明进程没了：告诉主线程一声，别让它一直等
            let _ = tx.send(OcrMessage::Failed("识别进程已退出".to_string()));
        });

        let mut svc = OcrService {
            child,
            stdin,
            responses,
        };

        // 等它就绪（这一步要加载模型 + 热身，约 0.7 秒）
        let deadline = Instant::now() + START_TIMEOUT;
        loop {
            let remaining = deadline.saturating_duration_since(Instant::now());
            if remaining.is_zero() {
                log::warn!("识别进程 {} 秒没就绪，放弃", START_TIMEOUT.as_secs());
                let _ = svc.child.kill();
                return None;
            }

            match svc.responses.recv_timeout(remaining) {
                Ok(OcrMessage::Ready) => {
                    log::info!("常驻识别进程已就绪");
                    return Some(svc);
                }
                // 还没就绪就先报错 → 说明它起不来
                Ok(OcrMessage::Failed(e)) => {
                    log::warn!("识别进程启动失败: {}", e);
                    let _ = svc.child.kill();
                    return None;
                }
                // 就绪之前来的识别结果不合常理，丢掉继续等
                Ok(OcrMessage::Texts(_)) => continue,
                Err(RecvTimeoutError::Timeout) => {
                    log::warn!("识别进程 {} 秒没就绪，放弃", START_TIMEOUT.as_secs());
                    let _ = svc.child.kill();
                    return None;
                }
                Err(RecvTimeoutError::Disconnected) => {
                    log::warn!("识别进程启动过程中退出了");
                    let _ = svc.child.kill();
                    return None;
                }
            }
        }
    }

    /// 让它认一张图
    fn recognize(&mut self, image_path: &str) -> Result<Vec<OcrText>, String> {
        // 派活
        writeln!(self.stdin, "{}", image_path).map_err(|e| format!("发给识别进程失败: {}", e))?;
        self.stdin
            .flush()
            .map_err(|e| format!("发给识别进程失败: {}", e))?;

        // 等它回话（这中间可能夹着启动期的"我准备好了"，跳过）
        let deadline = Instant::now() + REQUEST_TIMEOUT;
        loop {
            let remaining = deadline.saturating_duration_since(Instant::now());
            if remaining.is_zero() {
                // 卡死了：杀掉它，并且把整条通道丢掉（免得下一句回话对错了人）
                let _ = self.child.kill();
                return Err(format!("识别超时（超过 {} 秒）", REQUEST_TIMEOUT.as_secs()));
            }

            match self.responses.recv_timeout(remaining) {
                Ok(OcrMessage::Texts(texts)) => return Ok(texts),
                Ok(OcrMessage::Failed(e)) => return Err(e),
                Ok(OcrMessage::Ready) => continue,
                Err(RecvTimeoutError::Timeout) => {
                    let _ = self.child.kill();
                    return Err(format!("识别超时（超过 {} 秒）", REQUEST_TIMEOUT.as_secs()));
                }
                Err(RecvTimeoutError::Disconnected) => {
                    let _ = self.child.kill();
                    return Err("识别进程已退出".to_string());
                }
            }
        }
    }
}

// ============================================================
// 兜底：老办法（每次起一个新进程）
// ============================================================

/// 起一个一次性进程认一张图
fn oneshot_recognize(image_path: &str) -> AppResult<Vec<OcrText>> {
    let oneshot_exe = tool_path(ONESHOT_EXE);
    let oneshot_py = tool_path(ONESHOT_PY);

    let output = if oneshot_exe.exists() {
        Command::new(oneshot_exe)
            .arg(image_path)
            .creation_flags(CREATE_NO_WINDOW)
            .output()
    } else if oneshot_py.exists() {
        python_command()
            .arg(oneshot_py)
            .arg(image_path)
            .creation_flags(CREATE_NO_WINDOW)
            .output()
    } else {
        return Err(AppError::OcrFailed {
            reason: format!("没找到 {} 或 {}", ONESHOT_EXE, ONESHOT_PY),
        });
    };

    let output = output.map_err(|e| AppError::OcrFailed {
        reason: format!("执行识别脚本失败: {}", e),
    })?;

    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr);
        return Err(AppError::OcrFailed {
            reason: format!("识别脚本执行失败: {}", stderr),
        });
    }

    let stdout = String::from_utf8_lossy(&output.stdout);
    match parse_message(&stdout) {
        Some(OcrMessage::Texts(texts)) => Ok(texts),
        Some(OcrMessage::Failed(e)) => Err(AppError::OcrFailed { reason: e }),
        _ => Err(AppError::OcrFailed {
            reason: "识别脚本没有返回结果".to_string(),
        }),
    }
}

// ============================================================
// 解析
// ============================================================

/// 把识别进程回的一行 JSON 翻译成消息
///
/// - `{"ready":true}` → 准备好了
/// - `{"texts":[...]}` → 识别结果
/// - `{"error":"..."}` → 出错了
/// - 别的（启动期的提示之类）→ None，丢掉
fn parse_message(line: &str) -> Option<OcrMessage> {
    let json: serde_json::Value = serde_json::from_str(line.trim()).ok()?;

    if json.get("ready").and_then(|r| r.as_bool()).unwrap_or(false) {
        return Some(OcrMessage::Ready);
    }

    if let Some(err) = json.get("error").and_then(|e| e.as_str()) {
        return Some(OcrMessage::Failed(err.to_string()));
    }

    let items = json.get("texts").and_then(|t| t.as_array())?;

    let mut texts = Vec::new();
    for item in items {
        let text = match item.get("text").and_then(|t| t.as_str()) {
            Some(t) => t.to_string(),
            None => continue,
        };

        texts.push(OcrText {
            text,
            confidence: item
                .get("confidence")
                .and_then(|c| c.as_f64())
                .unwrap_or(0.0),
            center_x: item.get("center_x").and_then(|x| x.as_i64()).unwrap_or(0) as i32,
            center_y: item.get("center_y").and_then(|y| y.as_i64()).unwrap_or(0) as i32,
            width: item.get("width").and_then(|w| w.as_i64()).unwrap_or(0) as i32,
            height: item.get("height").and_then(|h| h.as_i64()).unwrap_or(0) as i32,
        });
    }

    Some(OcrMessage::Texts(texts))
}

// ============================================================
// 测试
// ============================================================

#[cfg(test)]
mod tests {
    use super::*;

    /// 正常的回答要能解析出文字和位置
    #[test]
    fn test_parse_normal_response() {
        let line = r#"{"texts":[{"text":"2/5","confidence":0.98,"center_x":120,"center_y":40}]}"#;
        match parse_message(line) {
            Some(OcrMessage::Texts(texts)) => {
                assert_eq!(texts.len(), 1);
                assert_eq!(texts[0].text, "2/5");
                assert!((texts[0].confidence - 0.98).abs() < 0.001);
                assert_eq!(texts[0].center_x, 120);
                assert_eq!(texts[0].center_y, 40);
            }
            other => panic!("应该解析出识别结果，实际: {:?}", other),
        }
    }

    /// 一句字都没认出来也是正常情况（空画面），不该当成错误
    #[test]
    fn test_parse_empty_response() {
        match parse_message(r#"{"texts":[]}"#) {
            Some(OcrMessage::Texts(texts)) => assert!(texts.is_empty()),
            other => panic!("空结果应该解析成'没认到字'，实际: {:?}", other),
        }
    }

    /// 对方报错要如实转达，不能吞掉当成"没认到字"
    #[test]
    fn test_parse_error_response() {
        match parse_message(r#"{"error":"图片读不出来"}"#) {
            Some(OcrMessage::Failed(e)) => assert!(e.contains("图片读不出来"), "实际: {}", e),
            other => panic!("报错就该是错误，实际: {:?}", other),
        }
    }

    /// "我准备好了"要认出来（启动握手全靠它）
    #[test]
    fn test_parse_ready() {
        assert!(matches!(
            parse_message(r#"{"ready":true}"#),
            Some(OcrMessage::Ready)
        ));
    }

    /// 认不出来的行要丢掉，不能当成"没认到字"混过去
    #[test]
    fn test_parse_garbage_is_ignored() {
        assert!(parse_message("这不是 JSON").is_none());
        assert!(parse_message(r#"{"note":"随便一句提示"}"#).is_none());
    }

    /// 缺字段的文字块也要能收下（位置缺了当 0）
    #[test]
    fn test_parse_tolerates_missing_fields() {
        match parse_message(r#"{"texts":[{"text":"胜利"}]}"#) {
            Some(OcrMessage::Texts(texts)) => {
                assert_eq!(texts.len(), 1);
                assert_eq!(texts[0].text, "胜利");
                assert_eq!(texts[0].center_x, 0);
                assert_eq!(texts[0].center_y, 0);
            }
            other => panic!("应该解析出文字，实际: {:?}", other),
        }
    }

    /// 真的跑一遍常驻识别进程：起得来、认得出、认完还能接着认
    ///
    /// 这条测的是"线路通不通"，不是"逻辑对不对"：
    /// 协议对不上、脚本报错、回话对错了人……都只有真跑一次才发现。
    /// 识别本来就靠 Python 环境跑，环境没了这条就该红，
    /// 所以这里不做"环境不行就跳过"的处理——那种测试等于摆设。
    #[test]
    fn test_persistent_ocr_round_trip() {
        // 识别进程是全局共用的，先排队，别和隔壁"掐死进程"那条测试抢
        let _guard = crate::config::lock_test_guard();

        // 造一张纯色小图（认不出字是正常的，重点是把流程走通）
        let img = RgbaImage::from_pixel(240, 80, image::Rgba([20, 20, 30, 255]));

        let first = recognize_image(&img).expect("第一次识别应该成功");
        assert!(first.is_empty(), "纯色图不该认出字来");

        // 确认走的确实是"常驻"那条路，而不是偷偷回退到一次性进程。
        // （不然这条测试可能一直被兜底方案养着，常驻坏了也发现不了）
        {
            let guard = service_for(OcrEngine::Rapid)
                .lock()
                .unwrap_or_else(|e| e.into_inner());
            assert!(guard.is_some(), "识别应该走常驻进程");
        }

        // 连着再来两次：验证"同一个进程可以反复用"（这才是常驻的意义）
        let second = recognize_image(&img).expect("第二次识别应该成功");
        let third = recognize_image(&img).expect("第三次识别应该成功");
        assert!(second.is_empty() && third.is_empty());
    }

    /// 兜底那条路也得是通的
    ///
    /// 常驻方案要是整个用不了（Python 环境出问题、脚本被删……），
    /// 识别不能跟着一起失效，得能退回老办法。这条就是盯着这个"保险丝"。
    #[test]
    fn test_oneshot_fallback_works() {
        let _guard = crate::config::lock_test_guard();

        let img = RgbaImage::from_pixel(240, 80, image::Rgba([15, 15, 20, 255]));
        img.save(TEMP_IMAGE).expect("存临时图");

        let texts = oneshot_recognize(TEMP_IMAGE).expect("一次性识别应该能跑通");
        assert!(texts.is_empty(), "纯色图不该认出字来");

        let _ = std::fs::remove_file(TEMP_IMAGE);
    }

    /// 常驻进程被弄死之后，下一次识别要能自己恢复
    ///
    /// 这一条盯的是"兜底"：真出了问题不能让整个脚本跟着瘫，
    /// 得自己重开一个接着干。
    #[test]
    fn test_recovers_after_process_killed() {
        // 这条会掐死全局识别进程，必须和别的一起排着跑
        let _guard = crate::config::lock_test_guard();

        let img = RgbaImage::from_pixel(240, 80, image::Rgba([10, 10, 10, 255]));
        recognize_image(&img).expect("先正常认一次");

        // 把它掐死（模拟"进程挂了"）
        {
            let mut guard = service_for(OcrEngine::Rapid)
                .lock()
                .unwrap_or_else(|e| e.into_inner());
            if let Some(svc) = guard.as_mut() {
                let _ = svc.child.kill();
                let _ = svc.child.wait();
            }
            *guard = None;
            let _ = std::fs::remove_file(TEMP_IMAGE);
        }

        // 下一次识别应该自己重开一个进程，照常认出结果
        let again = recognize_image(&img).expect("杀掉之后应该能自己恢复");
        assert!(again.is_empty());
    }
}
