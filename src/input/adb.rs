//! ADB 控制输入：不移动电脑鼠标，直接给手机发触摸
//!
//! 上层业务用的还是"客户区坐标"（1904×857，和以前投屏窗口一致）。
//! 这里负责把它换算成手机屏幕坐标，再通过 scrcpy 控制通道发出去。
//!
//! 角色动作和缩放照抄 QtScrcpy 的键位表 `keymap/nzwl.json`：
//! - WASD：摇杆中心 + 方向偏移，按住不放
//! - 空格：点固定位置
//! - 滚轮：二指捏合

use super::scrcpy_control::{ScrcpyControl, ACTION_DOWN, ACTION_MOVE, ACTION_UP};
use super::{GameKey, InputProvider};
use crate::capture::frame_source::FrameSource;
use crate::error::{AppError, AppResult};
use crate::window::window_manager::WindowManager;
use rand::Rng;
use std::collections::HashSet;
use std::process::Command;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};

#[cfg(windows)]
use std::os::windows::process::CommandExt;

#[cfg(windows)]
const CREATE_NO_WINDOW: u32 = 0x0800_0000;

#[cfg(windows)]
#[link(name = "winmm")]
extern "system" {
    fn timeBeginPeriod(uperiod: u32) -> u32;
}

/// 把系统定时器精度提到 1ms（只提一次）
///
/// Windows 默认 15.6ms 才走一跳，`sleep(100ms)` 实际常常睡到 100~115ms。
/// 拖动是一步一步按拍子发的，拍子被拉长，游戏按速度算出来的滚动距离就变了。
fn ensure_high_res_timer() {
    #[cfg(windows)]
    {
        static ONCE: std::sync::Once = std::sync::Once::new();
        ONCE.call_once(|| unsafe {
            timeBeginPeriod(1);
        });
    }
}

/// 睡到指定时刻
///
/// 不用"发完一条再睡固定时长"：那样每一步的误差会累加，
/// 拖到后半程拍子已经慢了不少。按绝对时刻排，前面慢了后面自动补回来。
fn sleep_until(deadline: Instant) {
    loop {
        let now = Instant::now();
        if now >= deadline {
            return;
        }
        let left = deadline - now;
        if left > Duration::from_millis(2) {
            thread::sleep(left - Duration::from_millis(1));
        } else {
            // 最后 1~2 毫秒让出 CPU，不再睡，避免睡过头
            thread::yield_now();
        }
    }
}

// ============================================================
// 键位表常量（对应 E:/QtScrcpy-Plus/keymap/nzwl.json）
// ============================================================

const STEER_CENTER: (f32, f32) = (0.1402, 0.7723);
const STEER_UP: f32 = 0.30469;
const STEER_DOWN: f32 = 0.17212;
const STEER_LEFT: f32 = 0.09959;
const STEER_RIGHT: f32 = 0.09680;

const SPACE_POS: (f32, f32) = (0.918, 0.7796);

const ZOOM_CENTER: (f32, f32) = (0.5, 0.5);
const ZOOM_START_RADIUS: f32 = 0.05;
const ZOOM_STEP_PER_NOTCH: f32 = 0.006;
const ZOOM_MIN_RADIUS: f32 = 0.012;
const ZOOM_MAX_RADIUS: f32 = 0.22;

/// 主触摸点编号
///
/// 实测视频模式下编号 0 发过去不响应（纯控制模式反而正常），换成 1 就正常。
const TOUCH_MOUSE: u64 = 1;

/// 普通点击按住多久
///
/// 100 毫秒按住会被当成长按；80 毫秒对有些小按钮偏短；90 毫秒实测稳定。
const TAP_HOLD_MS: u64 = 90;

const TOUCH_STEER: u64 = 5;

/// QtScrcpy 鼠标拖动用的 generic finger 编号（服务端协议里的 -2）
const TOUCH_DRAG: u64 = u64::MAX - 1;

/// Android 鼠标左键标志
const BUTTON_PRIMARY: u32 = 1;

struct SteerState {
    dirs: HashSet<GameKey>,
    down: bool,
    pos: (i32, i32),
}

pub struct AdbInput {
    ctrl: ScrcpyControl,
    frames: Arc<FrameSource>,
    client_w: i32,
    client_h: i32,
    /// 触控坐标空间（纯控制模式下就是手机屏幕尺寸）
    touch_w: i32,
    touch_h: i32,
    /// 是不是 Wi-Fi 设备（`IP:端口`），Wi-Fi 下拖动的收尾要更稳
    wifi: bool,
    base_delay_ms: u64,
    cursor: Mutex<(i32, i32)>,
    left_down: Mutex<bool>,
    steer: Mutex<SteerState>,
    space_down: Mutex<bool>,
    first_tap_logged: AtomicBool,
}

impl AdbInput {
    pub fn new(wm: WindowManager, base_delay_ms: u64) -> AppResult<Self> {
        let serial = wm
            .device_id()
            .ok_or_else(|| AppError::InputSimulationFailed {
                reason: "ADB 控制只用于手游，但当前找不到设备号".to_string(),
            })?;
        Self::connect(
            &serial,
            wm.get_client_width(),
            wm.get_client_height(),
            base_delay_ms,
        )
    }

    pub fn connect(
        serial: &str,
        client_w: i32,
        client_h: i32,
        base_delay_ms: u64,
    ) -> AppResult<Self> {
        ensure_high_res_timer();

        let serial = serial.to_string();
        let adb = super::adb_devices::find_adb();
        let server = find_server().ok_or_else(|| AppError::InputSimulationFailed {
            reason: "找不到 scrcpy-server（tools/scrcpy-server 或 E:/QtScrcpy-Plus/scrcpy-server）"
                .to_string(),
        })?;

        if client_w <= 0 || client_h <= 0 {
            return Err(AppError::InputSimulationFailed {
                reason: format!("投屏窗口客户区尺寸不对: {}x{}", client_w, client_h),
            });
        }

        // 设备没连上就早点说清楚；Wi-Fi 地址掉线的话这里会自动 connect 一次
        super::adb_devices::ensure_connected(&serial)
            .map_err(|reason| AppError::InputSimulationFailed { reason })?;

        let (device_w, device_h) = query_device_size(&adb, &serial)?;

        // 雷电模拟器的 adb 截图实测要 18~45 秒一张，不能走这条路：
        // 找到它的渲染窗口就改成窗口抓图（2~3 毫秒），输入仍然走 ADB。
        let emulator_window = crate::window::emulator::find_ldplayer_render(&serial);
        if let Some(w) = &emulator_window {
            log::info!(
                "检测到雷电模拟器窗口：{}x{}，画面走窗口抓图",
                w.width,
                w.height
            );
            if w.width < 640 || w.height < 288 {
                return Err(AppError::InputSimulationFailed {
                    reason: format!(
                        "雷电窗口现在只有 {}x{}，像是迷你窗口，识别认不了字。\
                         请点模拟器标题栏右上的方框按钮，把它还原成正常大小\
                         （建议 1000x450 以上），再点开始",
                        w.width, w.height
                    ),
                });
            }
        } else if serial.starts_with("emulator-") {
            return Err(AppError::InputSimulationFailed {
                reason: "没找到模拟器窗口。先把雷电模拟器打开并把窗口还原成正常大小；\
                         如果用的是别的模拟器，先用 tools/cloud_phone_check.py 测一下 adb 截图耗时"
                    .to_string(),
            });
        }

        // 视频流会滞后，识别不用它：只开控制通道。
        let ctrl = ScrcpyControl::start(&adb, &serial, device_w, device_h, &server)?;
        let frames = match emulator_window {
            Some(w) => Arc::new(FrameSource::emulator_window(
                w.hwnd as isize,
                client_w as u32,
                client_h as u32,
            )),
            None => Arc::new(FrameSource::screencap_only(
                client_w as u32,
                client_h as u32,
                &adb,
                &serial,
            )),
        };

        let (touch_w, touch_h) = ctrl.touch_size();
        log::info!(
            "ADB 输入：手机 {}，屏幕 {}x{}，触控坐标空间 {}x{}，客户区 {}x{}",
            serial,
            device_w,
            device_h,
            touch_w,
            touch_h,
            client_w,
            client_h
        );

        Ok(AdbInput {
            ctrl,
            frames,
            client_w,
            client_h,
            touch_w,
            touch_h,
            wifi: serial.contains(':'),
            base_delay_ms,
            cursor: Mutex::new((0, 0)),
            left_down: Mutex::new(false),
            steer: Mutex::new(SteerState {
                dirs: HashSet::new(),
                down: false,
                pos: steer_center_px(touch_w, touch_h),
            }),
            space_down: Mutex::new(false),
            first_tap_logged: AtomicBool::new(false),
        })
    }

    /// 和输入层共用同一份截图来源
    ///
    /// 录制器要实时预览，但不能另外再开一路 screencap：
    /// 两路会互相抢 ADB，而且拖动时输入层的截图锁也管不到另一路。
    pub fn frame_source(&self) -> Arc<FrameSource> {
        self.frames.clone()
    }

    fn to_device(&self, x: i32, y: i32) -> (i32, i32) {
        // 用截断而不是四舍五入：四舍五入会往右挪 1 像素，小按钮会点空
        let dx = (x as f64 * self.touch_w as f64 / self.client_w as f64) as i32;
        let dy = (y as f64 * self.touch_h as f64 / self.client_h as f64) as i32;
        (dx.clamp(0, self.touch_w - 1), dy.clamp(0, self.touch_h - 1))
    }

    /// 拖动用的换算：四舍五入，和 QtScrcpy 的 `QPointF::toPoint()` 一致
    ///
    /// 点击继续用截断（小按钮实测截断更稳），只有拖动两端走这里：
    /// 拖动起终点的 1 像素差会变成整条拖动少走 1 像素，
    /// 多次同向滚动之后就会攒成看得见的偏移。
    fn to_device_round(&self, x: i32, y: i32) -> (i32, i32) {
        let dx = (x as f64 * self.touch_w as f64 / self.client_w as f64).round() as i32;
        let dy = (y as f64 * self.touch_h as f64 / self.client_h as f64).round() as i32;
        (dx.clamp(0, self.touch_w - 1), dy.clamp(0, self.touch_h - 1))
    }

    fn cursor(&self) -> (i32, i32) {
        *self.cursor.lock().unwrap_or_else(|e| e.into_inner())
    }

    fn set_cursor(&self, x: i32, y: i32) -> AppResult<()> {
        *self.cursor.lock().unwrap_or_else(|e| e.into_inner()) = (x, y);
        if *self.left_down.lock().unwrap_or_else(|e| e.into_inner()) {
            let (dx, dy) = self.to_device(x, y);
            self.ctrl
                .inject_touch(ACTION_MOVE, TOUCH_MOUSE, dx, dy, 0.9)?;
        }
        Ok(())
    }

    fn tap_client(&self, x: i32, y: i32, hold_ms: u64) -> AppResult<()> {
        let (dx, dy) = self.to_device(x, y);

        if !self.first_tap_logged.swap(true, Ordering::Relaxed) {
            log::info!(
                "ADB 首次点击：客户区 ({}, {}) -> 触摸坐标 ({}, {})，触摸空间 {}x{}，编号 {}，按住 {}ms",
                x,
                y,
                dx,
                dy,
                self.touch_w,
                self.touch_h,
                TOUCH_MOUSE,
                hold_ms
            );
        }

        self.ctrl
            .inject_touch(ACTION_DOWN, TOUCH_MOUSE, dx, dy, 1.0)?;
        thread::sleep(Duration::from_millis(hold_ms));
        self.ctrl
            .inject_touch(ACTION_UP, TOUCH_MOUSE, dx, dy, 0.0)
    }

    fn tap_normalized(&self, nx: f32, ny: f32, hold_ms: u64) -> AppResult<()> {
        let x = (nx * self.touch_w as f32) as i32;
        let y = (ny * self.touch_h as f32) as i32;
        self.ctrl
            .inject_touch(ACTION_DOWN, TOUCH_MOUSE, x, y, 1.0)?;
        thread::sleep(Duration::from_millis(hold_ms));
        self.ctrl
            .inject_touch(ACTION_UP, TOUCH_MOUSE, x, y, 0.0)
    }

    fn steer_target(dirs: &HashSet<GameKey>) -> (f32, f32) {
        let mut ox = 0.0;
        let mut oy = 0.0;
        if dirs.contains(&GameKey::S) {
            oy += STEER_DOWN;
        }
        if dirs.contains(&GameKey::W) {
            oy -= STEER_UP;
        }
        if dirs.contains(&GameKey::A) {
            ox -= STEER_LEFT;
        }
        if dirs.contains(&GameKey::D) {
            ox += STEER_RIGHT;
        }
        (STEER_CENTER.0 + ox, STEER_CENTER.1 + oy)
    }

    fn steer_down(&self, key: GameKey) -> AppResult<()> {
        let mut st = self.steer.lock().unwrap_or_else(|e| e.into_inner());
        st.dirs.insert(key);

        let (nx, ny) = Self::steer_target(&st.dirs);
        let target = (
            (nx * self.touch_w as f32) as i32,
            (ny * self.touch_h as f32) as i32,
        );

        if !st.down {
            let (cx, cy) = steer_center_px(self.touch_w, self.touch_h);
            self.ctrl
                .inject_touch(ACTION_DOWN, TOUCH_STEER, cx, cy, 1.0)?;
            st.down = true;
            st.pos = (cx, cy);
        }

        move_steer(&self.ctrl, &mut st.pos, target, 6)?;
        Ok(())
    }

    fn steer_up(&self, key: GameKey) -> AppResult<()> {
        let mut st = self.steer.lock().unwrap_or_else(|e| e.into_inner());
        st.dirs.remove(&key);

        if st.dirs.is_empty() {
            if st.down {
                let (x, y) = st.pos;
                self.ctrl
                    .inject_touch(ACTION_UP, TOUCH_STEER, x, y, 0.0)?;
                st.down = false;
            }
            return Ok(());
        }

        let (nx, ny) = Self::steer_target(&st.dirs);
        let target = (
            (nx * self.touch_w as f32) as i32,
            (ny * self.touch_h as f32) as i32,
        );
        move_steer(&self.ctrl, &mut st.pos, target, 4)?;
        Ok(())
    }

    fn space_down(&self) -> AppResult<()> {
        if *self.space_down.lock().unwrap_or_else(|e| e.into_inner()) {
            return Ok(());
        }
        let x = (SPACE_POS.0 * self.touch_w as f32) as i32;
        let y = (SPACE_POS.1 * self.touch_h as f32) as i32;
        self.ctrl
            .inject_touch(ACTION_DOWN, TOUCH_MOUSE, x, y, 1.0)?;
        *self.space_down.lock().unwrap_or_else(|e| e.into_inner()) = true;
        Ok(())
    }

    fn space_up(&self) -> AppResult<()> {
        if !*self.space_down.lock().unwrap_or_else(|e| e.into_inner()) {
            return Ok(());
        }
        let x = (SPACE_POS.0 * self.touch_w as f32) as i32;
        let y = (SPACE_POS.1 * self.touch_h as f32) as i32;
        self.ctrl
            .inject_touch(ACTION_UP, TOUCH_MOUSE, x, y, 0.0)?;
        *self.space_down.lock().unwrap_or_else(|e| e.into_inner()) = false;
        Ok(())
    }

    fn vk_to_key(vk: u16) -> Option<GameKey> {
        GameKey::ALL.iter().copied().find(|k| k.vk_code() == vk)
    }

    fn pinch_notches(&self, notches: i32, duration_ms: u64) -> AppResult<()> {
        let target = (ZOOM_START_RADIUS + notches as f32 * ZOOM_STEP_PER_NOTCH)
            .clamp(ZOOM_MIN_RADIUS, ZOOM_MAX_RADIUS);
        self.ctrl.pinch_for(
            ZOOM_CENTER.0,
            ZOOM_CENTER.1,
            ZOOM_START_RADIUS,
            target,
            duration_ms,
        )
    }
}

fn steer_center_px(touch_w: i32, touch_h: i32) -> (i32, i32) {
    (
        (STEER_CENTER.0 * touch_w as f32) as i32,
        (STEER_CENTER.1 * touch_h as f32) as i32,
    )
}

fn move_steer(
    ctrl: &ScrcpyControl,
    from: &mut (i32, i32),
    to: (i32, i32),
    steps: u32,
) -> AppResult<()> {
    let (x0, y0) = *from;
    for i in 1..=steps {
        let t = i as f32 / steps as f32;
        let x = x0 + ((to.0 - x0) as f32 * t) as i32;
        let y = y0 + ((to.1 - y0) as f32 * t) as i32;
        ctrl.inject_touch(ACTION_MOVE, TOUCH_STEER, x, y, 0.9)?;
        thread::sleep(Duration::from_millis(4));
    }
    *from = to;
    Ok(())
}

impl InputProvider for AdbInput {
    fn move_to(&self, x: i32, y: i32) -> AppResult<()> {
        self.set_cursor(x, y)
    }

    fn move_to_exact(&self, x: i32, y: i32) -> AppResult<()> {
        self.set_cursor(x, y)
    }

    fn get_cursor_position(&self) -> AppResult<(i32, i32)> {
        Ok(self.cursor())
    }

    fn left_click(&self) -> AppResult<()> {
        let (x, y) = self.cursor();
        self.tap_client(x, y, TAP_HOLD_MS)
    }

    fn right_click(&self) -> AppResult<()> {
        self.left_click()
    }

    fn left_down(&self) -> AppResult<()> {
        let (x, y) = self.cursor();
        let (dx, dy) = self.to_device(x, y);
        self.ctrl
            .inject_touch(ACTION_DOWN, TOUCH_MOUSE, dx, dy, 1.0)?;
        *self.left_down.lock().unwrap_or_else(|e| e.into_inner()) = true;
        Ok(())
    }

    fn left_up(&self) -> AppResult<()> {
        let (x, y) = self.cursor();
        let (dx, dy) = self.to_device(x, y);
        self.ctrl
            .inject_touch(ACTION_UP, TOUCH_MOUSE, dx, dy, 0.0)?;
        *self.left_down.lock().unwrap_or_else(|e| e.into_inner()) = false;
        Ok(())
    }

    fn right_down(&self) -> AppResult<()> {
        self.left_down()
    }

    fn right_up(&self) -> AppResult<()> {
        self.left_up()
    }

    fn middle_click(&self) -> AppResult<()> {
        self.left_click()
    }

    fn middle_down(&self) -> AppResult<()> {
        self.left_down()
    }

    fn middle_up(&self) -> AppResult<()> {
        self.left_up()
    }

    fn key_press(&self, vk_code: u8) -> AppResult<()> {
        match Self::vk_to_key(vk_code as u16) {
            Some(key) => self.press_key(key),
            None => Ok(()),
        }
    }

    fn key_down(&self, vk_code: u8) -> AppResult<()> {
        self.send_key_event(vk_code as u16, false)
    }

    fn key_up(&self, vk_code: u8) -> AppResult<()> {
        self.send_key_event(vk_code as u16, true)
    }

    fn mouse_wheel(&self, delta: i32) -> AppResult<()> {
        if delta == 0 {
            return Ok(());
        }
        self.pinch_notches(if delta > 0 { 1 } else { -1 }, 300)
    }

    fn reset_mouse(&self) -> AppResult<()> {
        *self.cursor.lock().unwrap_or_else(|e| e.into_inner()) = (0, 0);
        Ok(())
    }

    fn random_delay(&self) {
        let base = self.base_delay_ms as f64;
        let ms = (base * rand::rng().random_range(0.9..1.1)) as u64;
        thread::sleep(Duration::from_millis(ms.max(10)));
    }

    fn random_delay_range(&self, min_ms: u64, max_ms: u64) {
        let ms = if max_ms > min_ms {
            rand::rng().random_range(min_ms..=max_ms)
        } else {
            min_ms
        };
        thread::sleep(Duration::from_millis(ms));
    }

    fn move_mouse(&self, x: i32, y: i32) -> AppResult<()> {
        self.set_cursor(x, y)
    }

    fn move_mouse_exact(&self, x: i32, y: i32) -> AppResult<()> {
        self.set_cursor(x, y)
    }

    fn click(&self, x: i32, y: i32) -> AppResult<()> {
        self.set_cursor(x, y)?;
        self.tap_client(x, y, TAP_HOLD_MS)
    }

    fn right_click_at(&self, x: i32, y: i32) -> AppResult<()> {
        self.click(x, y)
    }

    fn double_click(&self, x: i32, y: i32) -> AppResult<()> {
        self.set_cursor(x, y)?;
        self.tap_client(x, y, TAP_HOLD_MS)?;
        thread::sleep(Duration::from_millis(80));
        self.tap_client(x, y, TAP_HOLD_MS)
    }

    fn click_exact(&self, x: i32, y: i32) -> AppResult<()> {
        self.click(x, y)
    }

    fn double_click_exact(&self, x: i32, y: i32) -> AppResult<()> {
        self.double_click(x, y)
    }

    fn triple_click(&self, x: i32, y: i32) -> AppResult<()> {
        self.double_click(x, y)?;
        thread::sleep(Duration::from_millis(80));
        self.tap_client(x, y, TAP_HOLD_MS)
    }

    fn move_mouse_bezier(
        &self,
        _start_x: i32,
        _start_y: i32,
        end_x: i32,
        end_y: i32,
    ) -> AppResult<()> {
        self.set_cursor(end_x, end_y)
    }

    fn screen_size(&self) -> (i32, i32) {
        (self.client_w, self.client_h)
    }

    fn scroll_up(&self, count: u32, interval_ms: u64) -> AppResult<()> {
        // 时长跟滚轮格数走：10 格 × 80ms ≈ 800ms，和以前逐格滚的总时长一致。
        // 太短的话游戏只认到一小段，缩放不到底。
        let duration = (count as u64 * interval_ms).max(600);
        self.pinch_notches(count as i32, duration)
    }

    fn scroll_down(&self, count: u32, interval_ms: u64) -> AppResult<()> {
        let duration = (count as u64 * interval_ms).max(600);
        self.pinch_notches(-(count as i32), duration)
    }

    fn press_key(&self, key: GameKey) -> AppResult<()> {
        match key {
            GameKey::Tilde => Ok(()),
            GameKey::Space => self.tap_normalized(SPACE_POS.0, SPACE_POS.1, 100),
            GameKey::W | GameKey::A | GameKey::S | GameKey::D => {
                self.steer_down(key)?;
                thread::sleep(Duration::from_millis(120));
                self.steer_up(key)
            }
            other => {
                log::debug!("ADB 模式暂未映射按键 {}", other.name());
                Ok(())
            }
        }
    }

    fn press_tab(&self) -> AppResult<()> {
        self.tap_normalized(0.8572, 0.0476, 80)
    }

    fn hold_key(&self, key: GameKey, hold_ms: u64) -> AppResult<()> {
        match key {
            GameKey::W | GameKey::A | GameKey::S | GameKey::D => {
                self.steer_down(key)?;
                thread::sleep(Duration::from_millis(hold_ms));
                self.steer_up(key)
            }
            GameKey::Space => {
                self.space_down()?;
                thread::sleep(Duration::from_millis(hold_ms));
                self.space_up()
            }
            GameKey::Tilde => Ok(()),
            other => {
                log::debug!("ADB 模式暂未映射按键 {}", other.name());
                Ok(())
            }
        }
    }

    fn drag(
        &self,
        start_x: i32,
        start_y: i32,
        end_x: i32,
        end_y: i32,
        steps: u32,
    ) -> AppResult<()> {
        self.drag_with_delay(start_x, start_y, end_x, end_y, steps, 10)
    }

    fn drag_with_delay(
        &self,
        start_x: i32,
        start_y: i32,
        end_x: i32,
        end_y: i32,
        steps: u32,
        step_delay_ms: u64,
    ) -> AppResult<()> {
        // 拖之前先等当前截图结束，拖动期间独占截图：
        // Wi-Fi 下整屏截图很占链路，和拖动撞在一起就会偶尔滑不准。
        let _capture_guard = self.frames.lock_captures();

        // 拖动两端用四舍五入，和 QtScrcpy（QPointF::toPoint）一致
        let (sx, sy) = self.to_device_round(start_x, start_y);
        let (ex, ey) = self.to_device_round(end_x, end_y);
        let steps = steps.max(1);

        // 拍子和录制工具 `tools/map_coord_recorder.py` 的 drag_client 完全一致：
        // 按下后停 100ms 才走第一步，每步 step_delay_ms，最后一步后再停 100ms 抬手。
        // 同一个手势、同一个速度，游戏滚出来的距离才会和录制时一样。
        const DOWN_HOLD_MS: u64 = 100;
        const UP_HOLD_MS: u64 = 100;

        // 按 QtScrcpy 的鼠标拖动原样发：
        // - 指针用 generic finger（-2），不是普通手指
        // - 按下和移动都带左键标志，抬起时按钮清掉
        // - 移动压力 0.0（QtScrcpy 正常模式就是这么发的）
        self.ctrl.inject_touch_with_buttons(
            ACTION_DOWN,
            TOUCH_DRAG,
            sx,
            sy,
            1.0,
            BUTTON_PRIMARY,
            BUTTON_PRIMARY,
        )?;

        let t0 = Instant::now();
        let step_delay = Duration::from_millis(step_delay_ms);

        for i in 1..=steps {
            // 第 i 步按绝对时刻发：按下后 100ms 起步，之后每 step_delay 一步。
            // 某一步被系统定时器或 OCR 拖长了，后面的步骤会自动赶回原来的拍子，
            // 不会像"发完再睡"那样越拖越慢。
            let due = t0 + Duration::from_millis(DOWN_HOLD_MS) + step_delay * (i - 1);
            sleep_until(due);

            let t = i as f32 / steps as f32;
            let x = sx + ((ex - sx) as f32 * t) as i32;
            let y = sy + ((ey - sy) as f32 * t) as i32;
            self.ctrl.inject_touch_with_buttons(
                ACTION_MOVE,
                TOUCH_DRAG,
                x,
                y,
                0.0,
                0,
                BUTTON_PRIMARY,
            )?;
        }

        // 录制工具最后还会补一下"到终点"，这里照做（同一个位置，再发一次）
        self.ctrl.inject_touch_with_buttons(
            ACTION_MOVE,
            TOUCH_DRAG,
            ex,
            ey,
            0.0,
            0,
            BUTTON_PRIMARY,
        )?;

        // 最后一步之后再停一会儿抬手
        let last_move_at =
            t0 + Duration::from_millis(DOWN_HOLD_MS) + step_delay * (steps - 1);

        if self.wifi {
            // Wi-Fi 的事件到达时间会抖：在终点多停一会儿，并反复把终点位置再发几遍。
            // 这样即使末尾几个包被网络挤成一团，游戏收到的也是"手指已经在终点停住"，
            // 不会把松手前的突发移动当成甩动，滚动距离就不会偶尔多一些。
            const WIFI_REPEAT_MS: u64 = 60;
            const WIFI_REPEAT_COUNT: u64 = 5;
            const WIFI_UP_HOLD_MS: u64 = 300;

            for i in 0..WIFI_REPEAT_COUNT {
                sleep_until(last_move_at + Duration::from_millis(WIFI_REPEAT_MS * i));
                self.ctrl.inject_touch_with_buttons(
                    ACTION_MOVE,
                    TOUCH_DRAG,
                    ex,
                    ey,
                    0.0,
                    0,
                    BUTTON_PRIMARY,
                )?;
            }

            sleep_until(last_move_at + Duration::from_millis(WIFI_UP_HOLD_MS));
        } else {
            // USB 下网络稳定，保持和录制工具完全同拍
            sleep_until(last_move_at + Duration::from_millis(UP_HOLD_MS));
        }

        self.ctrl.inject_touch_with_buttons(
            ACTION_UP,
            TOUCH_DRAG,
            ex,
            ey,
            0.0,
            BUTTON_PRIMARY,
            0,
        )
    }

    fn click_and_key(&self, x: i32, y: i32, key: GameKey) -> AppResult<()> {
        self.click(x, y)?;
        self.press_key(key)
    }

    fn rapid_click(&self, x: i32, y: i32, count: u32, interval_ms: u64) -> AppResult<()> {
        for i in 0..count {
            self.tap_client(x, y, 60)?;
            if i + 1 < count {
                thread::sleep(Duration::from_millis(interval_ms.max(10)));
            }
        }
        Ok(())
    }

    fn send_key_event(&self, vk_code: u16, key_up: bool) -> AppResult<()> {
        match Self::vk_to_key(vk_code) {
            Some(key @ (GameKey::W | GameKey::A | GameKey::S | GameKey::D)) => {
                if key_up {
                    self.steer_up(key)
                } else {
                    self.steer_down(key)
                }
            }
            Some(GameKey::Space) => {
                if key_up {
                    self.space_up()
                } else {
                    self.space_down()
                }
            }
            Some(GameKey::Tilde) | _ => Ok(()),
        }
    }

    fn frame_source(&self) -> Option<Arc<FrameSource>> {
        Some(self.frames.clone())
    }
}

fn query_device_size(adb: &str, serial: &str) -> AppResult<(i32, i32)> {
    let mut cmd = Command::new(adb);
    cmd.args(["-s", serial, "shell", "wm", "size"]);
    #[cfg(windows)]
    cmd.creation_flags(CREATE_NO_WINDOW);

    let output = cmd.output().map_err(|e| AppError::InputSimulationFailed {
        reason: format!("查询手机分辨率失败: {}", e),
    })?;

    let text = String::from_utf8_lossy(&output.stdout);
    let mut size = None;
    for line in text.lines() {
        if let Some(value) = line.split(':').nth(1) {
            let value = value.trim();
            if let Some((w, h)) = parse_size(value) {
                size = Some((w, h));
            }
        }
    }

    let (mut w, mut h) = size.ok_or_else(|| AppError::InputSimulationFailed {
        reason: format!("看不懂手机分辨率: {}", text.trim()),
    })?;

    if h > w {
        std::mem::swap(&mut w, &mut h);
    }

    Ok((w, h))
}

fn parse_size(text: &str) -> Option<(i32, i32)> {
    let (w, h) = text.split_once('x')?;
    Some((w.trim().parse().ok()?, h.trim().parse().ok()?))
}

fn find_server() -> Option<String> {
    let mut candidates = Vec::new();
    if let Ok(exe) = std::env::current_exe() {
        if let Some(dir) = exe.parent() {
            candidates.push(
                dir.join("tools")
                    .join("scrcpy-server")
                    .to_string_lossy()
                    .into_owned(),
            );
        }
    }
    candidates.push("tools/scrcpy-server".to_string());
    candidates.push("E:/QtScrcpy-Plus/scrcpy-server".to_string());

    candidates
        .into_iter()
        .find(|c| std::path::Path::new(c).exists())
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 真机验证：点击能不能到达手机
    #[test]
    #[ignore]
    fn test_adb_click_on_real_device() {
        let input = AdbInput::connect("381QYFD4225M8", 1904, 857, 100)
            .expect("连接 ADB 控制");

        thread::sleep(Duration::from_secs(1));
        input.click(306, 177).expect("点地图交换按钮");
        thread::sleep(Duration::from_millis(2000));

        let frame = input
            .frames
            .fresh_latest(Duration::from_secs(5))
            .expect("等画面");
        frame.save("E:/tmp/adb_video_click.png").expect("保存画面");
    }

    /// 真机验证输入层：切层、后退、跳跃
    #[test]
    #[ignore]
    fn test_adb_input_real_device() {
        let input = AdbInput::connect("381QYFD4225M8", 1904, 857, 100)
            .expect("连接 ADB 控制");

        input.tap_client(165, 521, 80).expect("点 2 层");
        thread::sleep(Duration::from_millis(800));
        input.tap_client(165, 463, 80).expect("点 1 层");
        thread::sleep(Duration::from_millis(800));

        input.steer_down(GameKey::S).expect("按下 S");
        thread::sleep(Duration::from_millis(600));
        input.steer_up(GameKey::S).expect("松开 S");
        thread::sleep(Duration::from_millis(500));

        input
            .tap_normalized(SPACE_POS.0, SPACE_POS.1, 80)
            .expect("按空格");
    }
}
