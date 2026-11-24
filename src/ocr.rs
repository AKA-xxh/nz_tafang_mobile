//! # 文字识别（OCR）通道
//!
//! 波次检测、层按钮、大厅判定、商城选陷阱都靠"看屏幕上的字"。
//! 全项目统一用 **PaddleOCR**（`paddleocr` + `paddlepaddle`），
//! 跑在一个常驻的 Python 进程里（脚本见 `tools/ocr_server.py`）。
//!
//! ## 为什么常驻
//!
//! 每次起一个 Python 进程都要重新加载模型，慢在启动而不是识别。
//! 常驻之后模型只装一次，之后每次识别直接推理。
//!
//! ## 怎么通信
//!
//! 父（Rust）往子进程的标准输入写一行图片路径，子进程认完写回一行 JSON。
//! 协议细节写在 `tools/ocr_server.py` 的注释里。
//!
//! ## 兜底
//!
//! 常驻进程可能挂掉。每次识别失败会自动重开一次；还是不行就退回
//! 一次性进程 `tools/ocr_script.py`。宁可慢，不能让功能整个失效。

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
    pub text: String,
    pub confidence: f64,
    pub center_x: i32,
    pub center_y: i32,
    /// 文字块宽度（老版本脚本可能不给，默认 0）
    pub width: i32,
    /// 文字块高度（老版本脚本可能不给，默认 0）
    pub height: i32,
}

// ============================================================
// 常量
// ============================================================

/// 等常驻进程就绪的最长时间（Paddle 模型加载较慢）
const START_TIMEOUT: Duration = Duration::from_secs(90);

/// 单次识别的等待上限
const REQUEST_TIMEOUT: Duration = Duration::from_secs(30);

/// 识别用的临时图片文件名（带进程号，避免多个程序/测试抢同一个文件）
fn temp_image_path() -> String {
    format!("temp_ocr_input_{}.png", std::process::id())
}

const SERVER_PY: &str = "tools/ocr_server.py";
const ONESHOT_PY: &str = "tools/ocr_script.py";

const CREATE_NO_WINDOW: u32 = 0x0800_0000;

// ============================================================
// 对外接口
// ============================================================

/// 识别一张已经截好的图
pub fn recognize_image(image: &RgbaImage) -> AppResult<Vec<OcrText>> {
    let temp = temp_image_path();
    image.save(&temp).map_err(|e| AppError::OcrFailed {
        reason: format!("保存临时截图失败: {}", e),
    })?;

    let result = recognize_file(&temp);

    let _ = std::fs::remove_file(&temp);

    result
}

/// 识别一张图片文件
fn recognize_file(image_path: &str) -> AppResult<Vec<OcrText>> {
    // 统一用绝对路径：Paddle 初始化时可能改变过工作目录，
    // 相对路径传给子进程会找不到文件
    let image_path = absolute_path(image_path);
    let image_path = image_path.as_str();

    let mut guard = service().lock().unwrap_or_else(|e| e.into_inner());

    // 常驻进程还没开 → 开一个
    if guard.is_none() {
        *guard = OcrService::start();
    }

    if let Some(svc) = guard.as_mut() {
        if let Ok(texts) = svc.recognize(image_path) {
            return Ok(texts);
        }

        // 失败（多半是它挂了）→ 丢掉重开一个再试一次
        log::warn!("常驻识别进程出问题，重开一个再试");
        *guard = OcrService::start();
        if let Some(svc) = guard.as_mut() {
            if let Ok(texts) = svc.recognize(image_path) {
                return Ok(texts);
            }
        }
        *guard = None;
    }

    // 还是不行 → 退回一次性进程
    log::warn!("常驻识别用不了，退回「一次性识别」");
    oneshot_recognize(image_path)
}

/// 全局唯一的常驻识别进程槽
fn service() -> &'static Mutex<Option<OcrService>> {
    static SERVICE: OnceLock<Mutex<Option<OcrService>>> = OnceLock::new();
    SERVICE.get_or_init(|| Mutex::new(None))
}

/// 提前把识别进程和模型准备好（在后台悄悄做）
pub fn prewarm() {
    std::thread::Builder::new()
        .name("ocr-prewarm".to_string())
        .spawn(|| {
            let mut guard = service().lock().unwrap_or_else(|e| e.into_inner());
            if guard.is_none() {
                log::info!("正在后台准备 PaddleOCR 识别进程...");
                *guard = OcrService::start();
            }
        })
        .ok();
}

// ============================================================
// 常驻进程
// ============================================================

/// 识别进程回话的三种可能
#[derive(Debug)]
enum OcrMessage {
    Ready,
    Texts(Vec<OcrText>),
    Failed(String),
}

struct OcrService {
    child: Child,
    stdin: ChildStdin,
    responses: Receiver<OcrMessage>,
}

impl OcrService {
    /// 启动常驻进程，并等它把模型加载好
    fn start() -> Option<OcrService> {
        if !std::path::Path::new(SERVER_PY).exists() {
            log::warn!("没找到 {}，识别只能用一次性方案", SERVER_PY);
            return None;
        }

        let mut command = Command::new("python");
        command.arg(SERVER_PY);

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

        // 它的报错单独排掉，免得管道塞满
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

                if let Some(msg) = parse_message(&line) {
                    let _ = tx.send(msg);
                }
            }

            let _ = tx.send(OcrMessage::Failed("识别进程已退出".to_string()));
        });

        let mut svc = OcrService {
            child,
            stdin,
            responses,
        };

        // 等它就绪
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
                Ok(OcrMessage::Failed(e)) => {
                    log::warn!("识别进程启动失败: {}", e);
                    let _ = svc.child.kill();
                    return None;
                }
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

    fn recognize(&mut self, image_path: &str) -> Result<Vec<OcrText>, String> {
        writeln!(self.stdin, "{}", image_path).map_err(|e| format!("发给识别进程失败: {}", e))?;
        self.stdin
            .flush()
            .map_err(|e| format!("发给识别进程失败: {}", e))?;

        let deadline = Instant::now() + REQUEST_TIMEOUT;
        loop {
            let remaining = deadline.saturating_duration_since(Instant::now());
            if remaining.is_zero() {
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
// 兜底：一次性进程
// ============================================================

fn oneshot_recognize(image_path: &str) -> AppResult<Vec<OcrText>> {
    if !std::path::Path::new(ONESHOT_PY).exists() {
        return Err(AppError::OcrFailed {
            reason: format!("没找到 {}", ONESHOT_PY),
        });
    }

    let output = Command::new("python")
        .arg(ONESHOT_PY)
        .arg(absolute_path(image_path))
        .creation_flags(CREATE_NO_WINDOW)
        .output()
        .map_err(|e| AppError::OcrFailed {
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

/// 把相对路径转成绝对路径（转不了就原样返回）
///
/// 不用 `canonicalize`：它在 Windows 上会加 `\\?\` 前缀，
/// PaddleX 的打不开这种路径。
fn absolute_path(path: &str) -> String {
    let p = std::path::Path::new(path);
    if p.is_absolute() {
        return path.to_string();
    }
    std::env::current_dir()
        .map(|dir| dir.join(p).to_string_lossy().into_owned())
        .unwrap_or_else(|_| path.to_string())
}

// ============================================================
// 解析
// ============================================================

/// 把识别进程回的一行 JSON 翻译成消息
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

    #[test]
    fn test_parse_empty_response() {
        match parse_message(r#"{"texts":[]}"#) {
            Some(OcrMessage::Texts(texts)) => assert!(texts.is_empty()),
            other => panic!("空结果应该解析成'没认到字'，实际: {:?}", other),
        }
    }

    #[test]
    fn test_parse_error_response() {
        match parse_message(r#"{"error":"图片读不出来"}"#) {
            Some(OcrMessage::Failed(e)) => assert!(e.contains("图片读不出来"), "实际: {}", e),
            other => panic!("报错就该是错误，实际: {:?}", other),
        }
    }

    #[test]
    fn test_parse_ready() {
        assert!(matches!(
            parse_message(r#"{"ready":true}"#),
            Some(OcrMessage::Ready)
        ));
    }

    #[test]
    fn test_parse_garbage_is_ignored() {
        assert!(parse_message("这不是 JSON").is_none());
        assert!(parse_message(r#"{"note":"随便一句提示"}"#).is_none());
    }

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
    #[test]
    fn test_persistent_ocr_round_trip() {
        let _guard = crate::config::lock_test_guard();

        let img = RgbaImage::from_pixel(240, 80, image::Rgba([20, 20, 30, 255]));

        let first = recognize_image(&img).expect("第一次识别应该成功");
        assert!(first.is_empty(), "纯色图不该认出字来");

        {
            let guard = service().lock().unwrap_or_else(|e| e.into_inner());
            assert!(guard.is_some(), "识别应该走常驻进程");
        }

        let second = recognize_image(&img).expect("第二次识别应该成功");
        let third = recognize_image(&img).expect("第三次识别应该成功");
        assert!(second.is_empty() && third.is_empty());
    }

    #[test]
    fn test_oneshot_fallback_works() {
        let _guard = crate::config::lock_test_guard();

        let img = RgbaImage::from_pixel(240, 80, image::Rgba([15, 15, 20, 255]));
        let temp = temp_image_path();
        img.save(&temp).expect("存临时图");

        let texts = oneshot_recognize(&temp).expect("一次性识别应该能跑通");
        assert!(texts.is_empty(), "纯色图不该认出字来");

        let _ = std::fs::remove_file(&temp);
    }

    #[test]
    fn test_recovers_after_process_killed() {
        let _guard = crate::config::lock_test_guard();

        let img = RgbaImage::from_pixel(240, 80, image::Rgba([10, 10, 10, 255]));
        recognize_image(&img).expect("先正常认一次");

        {
            let mut guard = service().lock().unwrap_or_else(|e| e.into_inner());
            if let Some(svc) = guard.as_mut() {
                let _ = svc.child.kill();
                let _ = svc.child.wait();
            }
            *guard = None;
        }

        let again = recognize_image(&img).expect("杀掉之后应该能自己恢复");
        assert!(again.is_empty());
    }
}
