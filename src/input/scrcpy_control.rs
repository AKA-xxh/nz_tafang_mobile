//! 直接和手机里的 scrcpy-server 通信
//!
//! 只开控制通道：发触摸、按键、二指缩放。画面不从这里走，
//! 识别用的截图由 [`crate::capture::frame_source`] 现截（ADB screencap）。
//! 视频流之前试过，加载界面会停帧、识别总慢半拍，已经不用了。
//!
//! 连接方式：
//! 1. 把 `scrcpy-server` 推到手机
//! 2. 电脑监听本机端口，用 `adb reverse` 映射到手机的 `localabstract:scrcpy_<scid>`
//! 3. 启动服务进程
//! 4. 服务端连控制口
//!
//! 纯控制模式下没有视频画面，触摸坐标就是手机屏幕坐标，
//! 服务端原样注入、不再换算（已对过 scrcpy 3.3.3 源码）。

use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream};
use std::process::{Child, Command, Stdio};
use std::sync::Mutex;
use std::thread;
use std::time::{Duration, Instant};

use crate::error::{AppError, AppResult};

#[cfg(windows)]
use std::os::windows::process::CommandExt;

#[cfg(windows)]
const CREATE_NO_WINDOW: u32 = 0x0800_0000;

const SERVER_VERSION: &str = "3.3.3";
const REMOTE_SERVER: &str = "/data/local/tmp/nz_td_scrcpy_server";
const CONNECT_TIMEOUT_SECS: u64 = 20;

pub const ACTION_DOWN: u8 = 0;
pub const ACTION_UP: u8 = 1;
pub const ACTION_MOVE: u8 = 2;

const TYPE_INJECT_TOUCH: u8 = 2;

pub struct ScrcpyControl {
    socket: Mutex<Option<TcpStream>>,
    child: Mutex<Option<Child>>,
    adb: String,
    serial: String,
    scid: String,
    /// 手机屏幕尺寸（日志用）
    device_w: i32,
    device_h: i32,
    /// 触摸坐标空间（纯控制模式下就是手机屏幕尺寸）
    touch_w: i32,
    touch_h: i32,
}

impl ScrcpyControl {
    /// 启动服务进程并连上控制通道
    pub fn start(
        adb: &str,
        serial: &str,
        device_w: i32,
        device_h: i32,
        server_local: &str,
    ) -> AppResult<Self> {
        Self::start_inner(adb, serial, device_w, device_h, server_local)
    }

    fn start_inner(
        adb: &str,
        serial: &str,
        device_w: i32,
        device_h: i32,
        server_local: &str,
    ) -> AppResult<Self> {
        if device_w <= 0 || device_h <= 0 {
            return Err(AppError::InputSimulationFailed {
                reason: format!("手机画面尺寸不对: {}x{}", device_w, device_h),
            });
        }

        let scid = make_scid();
        let sock_name = format!("scrcpy_{}", scid);

        log::info!("ADB：推送 scrcpy-server 到手机");
        adb_run(adb, serial, &["push", server_local, REMOTE_SERVER])?;

        let listener = TcpListener::bind(("127.0.0.1", 0)).map_err(|e| {
            AppError::InputSimulationFailed {
                reason: format!("本机监听端口失败: {}", e),
            }
        })?;
        let port = listener
            .local_addr()
            .map_err(|e| AppError::InputSimulationFailed {
                reason: format!("取监听端口失败: {}", e),
            })?
            .port();

        log::info!("ADB：端口 {}，scid {}", port, scid);
        let reverse_arg = format!("localabstract:{}", sock_name);
        let port_arg = format!("tcp:{}", port);
        if let Err(e) = adb_run(adb, serial, &["reverse", &reverse_arg, &port_arg]) {
            return Err(e);
        }

        let mut server_args = vec![
            "-s".to_string(),
            serial.to_string(),
            "shell".to_string(),
            format!("CLASSPATH={}", REMOTE_SERVER),
            "app_process".to_string(),
            "/".to_string(),
            "com.genymobile.scrcpy.Server".to_string(),
            SERVER_VERSION.to_string(),
            format!("scid={}", scid),
        ];

        server_args.push("video=false".to_string());
        server_args.push("audio=false".to_string());
        server_args.push("control=true".to_string());
        server_args.push("clipboard_autosync=false".to_string());
        server_args.push("log_level=info".to_string());

        log::info!("ADB：启动手机上的服务进程（只开控制）");
        let mut cmd = Command::new(adb);
        cmd.args(&server_args)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null());
        #[cfg(windows)]
        cmd.creation_flags(CREATE_NO_WINDOW);

        let child = cmd.spawn().map_err(|e| {
            let _ = adb_run(adb, serial, &["reverse", "--remove", &reverse_arg]);
            AppError::InputSimulationFailed {
                reason: format!("启动 scrcpy 服务失败: {}", e),
            }
        })?;

        let mut control = ScrcpyControl {
            socket: Mutex::new(None),
            child: Mutex::new(Some(child)),
            adb: adb.to_string(),
            serial: serial.to_string(),
            scid: scid.clone(),
            device_w,
            device_h,
            touch_w: device_w,
            touch_h: device_h,
        };

        match accept_with_timeout(&listener, Duration::from_secs(CONNECT_TIMEOUT_SECS)) {
            Ok(sock) => {
                if let Err(e) = read_device_meta(&sock) {
                    control.cleanup();
                    return Err(e);
                }
                let _ = sock.set_read_timeout(None);
                *control.socket.lock().unwrap_or_else(|e| e.into_inner()) = Some(sock);
                log::info!(
                    "ADB 控制通道已连接（触控坐标空间 {}x{}）",
                    control.touch_w,
                    control.touch_h
                );
                Ok(control)
            }
            Err(e) => {
                control.cleanup();
                Err(e)
            }
        }
    }

    pub fn touch_size(&self) -> (i32, i32) {
        (self.touch_w, self.touch_h)
    }

    /// 发一条普通触摸事件（不带鼠标按键标志）
    pub fn inject_touch(
        &self,
        action: u8,
        pointer_id: u64,
        x: i32,
        y: i32,
        pressure: f32,
    ) -> AppResult<()> {
        self.inject_touch_with_buttons(action, pointer_id, x, y, pressure, 0, 0)
    }

    /// 发一条触摸事件，可带鼠标按键状态
    ///
    /// QtScrcpy 的地图拖动是"鼠标按住拖动"转出来的，
    /// 移动事件里带着左键按下的标志；游戏可能据此区分拖动和普通手指滑动。
    pub fn inject_touch_with_buttons(
        &self,
        action: u8,
        pointer_id: u64,
        x: i32,
        y: i32,
        pressure: f32,
        action_buttons: u32,
        buttons: u32,
    ) -> AppResult<()> {
        let x = x.clamp(0, self.touch_w - 1);
        let y = y.clamp(0, self.touch_h - 1);
        let pressure = (pressure.clamp(0.0, 1.0) * 0xFFFF as f32) as u16;

        let mut msg = Vec::with_capacity(32);
        msg.push(TYPE_INJECT_TOUCH);
        msg.push(action);
        msg.extend_from_slice(&pointer_id.to_be_bytes());
        msg.extend_from_slice(&(x as u32).to_be_bytes());
        msg.extend_from_slice(&(y as u32).to_be_bytes());
        msg.extend_from_slice(&(self.touch_w as u16).to_be_bytes());
        msg.extend_from_slice(&(self.touch_h as u16).to_be_bytes());
        msg.extend_from_slice(&pressure.to_be_bytes());
        msg.extend_from_slice(&action_buttons.to_be_bytes());
        msg.extend_from_slice(&buttons.to_be_bytes());

        self.write(&msg)
    }

    /// 二指捏合/张开
    ///
    /// 坐标和半径是 0~1 的相对值，按触控坐标空间换算。
    pub fn pinch(
        &self,
        center_x: f32,
        center_y: f32,
        start_radius: f32,
        end_radius: f32,
    ) -> AppResult<()> {
        self.pinch_for(center_x, center_y, start_radius, end_radius, 300)
    }

    /// 按指定总时长做一次二指捏合/张开
    ///
    /// 时间太短游戏只认到一小段，缩放不到底；这里让调用方按滚动格数给时长。
    pub fn pinch_for(
        &self,
        center_x: f32,
        center_y: f32,
        start_radius: f32,
        end_radius: f32,
        duration_ms: u64,
    ) -> AppResult<()> {
        let cx = (center_x * self.touch_w as f32) as i32;
        let cy = (center_y * self.touch_h as f32) as i32;
        let start_px = (start_radius * self.touch_w as f32) as i32;
        let end_px = (end_radius * self.touch_w as f32) as i32;

        self.inject_touch(ACTION_DOWN, 10, cx - start_px, cy, 1.0)?;
        thread::sleep(Duration::from_millis(20));
        self.inject_touch(ACTION_DOWN, 11, cx + start_px, cy, 1.0)?;
        thread::sleep(Duration::from_millis(20));

        let duration = duration_ms.max(120);
        let steps = (duration / 12).max(10) as i32;
        let step_sleep = duration / steps as u64;

        for i in 1..=steps {
            let r = start_px + (end_px - start_px) * i / steps;
            self.inject_touch(ACTION_MOVE, 10, cx - r, cy, 0.9)?;
            self.inject_touch(ACTION_MOVE, 11, cx + r, cy, 0.9)?;
            thread::sleep(Duration::from_millis(step_sleep));
        }

        // 手指停在终点多按一会儿，让游戏的缩放动画走完
        thread::sleep(Duration::from_millis(300));
        self.inject_touch(ACTION_UP, 10, cx - end_px, cy, 0.0)?;
        self.inject_touch(ACTION_UP, 11, cx + end_px, cy, 0.0)?;
        Ok(())
    }

    fn write(&self, bytes: &[u8]) -> AppResult<()> {
        let mut guard = self.socket.lock().unwrap_or_else(|e| e.into_inner());
        let sock = guard.as_mut().ok_or_else(|| AppError::InputSimulationFailed {
            reason: "控制通道还没连上".to_string(),
        })?;
        sock.write_all(bytes)
            .and_then(|_| sock.flush())
            .map_err(|e| AppError::InputSimulationFailed {
                reason: format!("发送控制指令失败: {}", e),
            })
    }

    fn cleanup(&self) {
        if let Some(mut child) = self
            .child
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .take()
        {
            let _ = child.kill();
            let _ = child.wait();
        }

        let reverse_arg = format!("localabstract:scrcpy_{}", self.scid);
        let _ = adb_run(&self.adb, &self.serial, &["reverse", "--remove", &reverse_arg]);
    }
}

impl Drop for ScrcpyControl {
    fn drop(&mut self) {
        self.cleanup();
    }
}

fn accept_with_timeout(listener: &TcpListener, timeout: Duration) -> AppResult<TcpStream> {
    listener
        .set_nonblocking(true)
        .map_err(|e| AppError::InputSimulationFailed {
            reason: format!("设置监听模式失败: {}", e),
        })?;

    let deadline = Instant::now() + timeout;
    loop {
        match listener.accept() {
            Ok((sock, _)) => {
                let _ = sock.set_nonblocking(false);
                // QtScrcpy 对控制口设了 LowDelay；这里同样关掉 Nagle。
                // 不关的话，几十字节的触摸指令会被攒包，手机收到的移动事件时快时慢，
                // 地图滚动就会偶尔多滚或少滚。
                let _ = sock.set_nodelay(true);
                return Ok(sock);
            }
            Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                if Instant::now() >= deadline {
                    return Err(AppError::InputSimulationFailed {
                        reason: format!(
                            "手机上的 scrcpy 服务 {} 秒内没连回来。检查手机是否还在线、有没有被系统杀掉",
                            timeout.as_secs()
                        ),
                    });
                }
                thread::sleep(Duration::from_millis(50));
            }
            Err(e) => {
                return Err(AppError::InputSimulationFailed {
                    reason: format!("等待连接失败: {}", e),
                })
            }
        }
    }
}

/// 读控制口的 64 字节设备名（只开控制时）
fn read_device_meta(sock: &TcpStream) -> AppResult<()> {
    sock.set_read_timeout(Some(Duration::from_secs(3)))
        .map_err(|e| AppError::InputSimulationFailed {
            reason: format!("设置读取超时失败: {}", e),
        })?;

    let mut buf = [0u8; 64];
    let mut got = 0usize;
    let mut reader = sock;
    while got < buf.len() {
        match reader.read(&mut buf[got..]) {
            Ok(0) => break,
            Ok(n) => got += n,
            Err(e)
                if e.kind() == std::io::ErrorKind::WouldBlock
                    || e.kind() == std::io::ErrorKind::TimedOut =>
            {
                break
            }
            Err(e) => {
                return Err(AppError::InputSimulationFailed {
                    reason: format!("读取设备名片失败: {}", e),
                })
            }
        }
    }

    if got == 0 {
        return Err(AppError::InputSimulationFailed {
            reason: "连上了，但没收到设备名片（可能是服务端版本不匹配）".to_string(),
        });
    }
    Ok(())
}

fn adb_run(adb: &str, serial: &str, args: &[&str]) -> AppResult<()> {
    let mut cmd = Command::new(adb);
    cmd.arg("-s").arg(serial).args(args);
    #[cfg(windows)]
    cmd.creation_flags(CREATE_NO_WINDOW);

    let output = cmd.output().map_err(|e| AppError::InputSimulationFailed {
        reason: format!("执行 adb 失败（{}）: {}", adb, e),
    })?;

    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr);
        return Err(AppError::InputSimulationFailed {
            reason: format!(
                "adb {} 失败: {}",
                args.first().copied().unwrap_or(""),
                stderr.trim()
            ),
        });
    }
    Ok(())
}

fn make_scid() -> String {
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.subsec_nanos() as u64 + d.as_secs())
        .unwrap_or(1);
    let pid = std::process::id() as u64;
    let value = ((nanos ^ (pid << 16)) & 0x7FFF_FFFF) | 0x1000_0000;
    format!("{:08x}", value)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 真机验证控制通道
    #[test]
    #[ignore]
    fn test_control_pinch_on_real_device() {
        let ctrl = ScrcpyControl::start(
            "E:/QtScrcpy-Plus/adb.exe",
            "381QYFD4225M8",
            2400,
            1080,
            "tools/scrcpy-server",
        )
        .expect("连接控制通道");

        ctrl.pinch(0.5, 0.5, 0.012, 0.05).expect("放大");
        thread::sleep(Duration::from_millis(500));
        ctrl.pinch(0.5, 0.5, 0.05, 0.012).expect("缩回");
        thread::sleep(Duration::from_millis(500));
    }
}
