//! # GUI 模块
//!
//! 使用 egui 实现图形界面，提供配置和控制功能。
//!
//! ## 界面与后台怎么配合
//!
//! ```text
//!   界面线程（每帧刷新）                 后台线程（跑游戏）
//!   ┌──────────────┐                   ┌──────────────┐
//!   │ 读取配置      │ ──开始按钮──→     │ automation::run │
//!   │ 更新状态栏    │ ←──进度回调───     │              │
//!   │ 显示日志      │ ←──日志中转站──    │ log::info!(...)│
//!   └──────────────┘                   └──────────────┘
//!          ↑                                  │
//!          └──────── 停止/暂停开关 ────────────┘
//! ```
//!
//! 关键点：
//! - 跑游戏必须放在后台线程，否则界面会卡死（界面被冻结，连"停止"都点不动）
//! - 界面和后台共享一份状态（`Arc<Mutex<AppState>>`），但**每次只锁一瞬间**，
//!   绝不长时间独占，否则另一边会干等

use crate::automation::{
    self, build_multi_map_plan, AutomationParams, FailureStrategy, PlannedGame, Progress, RunStats,
};
use crate::config::{self as run_cfg, RuntimeConfig};
use crate::error::AppError;
use eframe::egui;
use std::sync::{Arc, Mutex};

pub use crate::automation::RunMode;

// ============================================================
// 界面尺寸
// ============================================================

/// 窗口宽度（固定，不能拉伸）
///
/// 为什么把窗口锁死？这是个小工具，窗口被拖大之后，
/// 界面上的两块（配置区和日志区）会跟着拉开，看着空荡荡；
/// 下次打开还得重新摆一遍。锁死之后每次打开都一模一样，
/// 布局也是照着这个尺寸精心排的——正好一屏放下，不用上下滚动找按钮。
/// 测试里有一条专门量这件事（`test_config_area_fits_without_scrolling`），
/// 以后谁往界面上加东西，加多了会当场被测试拦下来。
pub const WINDOW_W: f32 = 700.0;

/// 窗口高度（固定，不能拉伸）
pub const WINDOW_H: f32 = 540.0;

/// 日志区默认高度（中间那条分隔线可以上下拖）
const LOG_PANEL_H: f32 = 132.0;

/// 多地图里"已添加地图"和"执行顺序"两个小列表各自的高度
///
/// 给它们各留一块固定高的地盘、自己在里面滚动：
/// 地图加到十张也不会把整个配置区顶得老长，把按钮挤出屏幕。
///
/// 从 78 收到 58，是为了给按钮下面那行"本图所需陷阱"腾地方：
/// 多地图模式下配置区本来就正好占满一屏（有测试盯着这个数），
/// 而几张图的陷阱合起来要占两行。收掉一块高度，内容条数不变——
/// 两个列表本来就能滚，只是看得见少一行。
const SMALL_LIST_H: f32 = 58.0;

/// 按钮下面那行"本图所需陷阱"最多占几行，超出的部分在它自己那一小块里滚
const TRAP_HINT_MAX_LINES: f32 = 2.0;

/// 跑任务时界面多久自己刷新一次
///
/// 10 次/秒。状态栏（第几局、当前地图）和日志按这个节奏更新，
/// 人眼已经看不出停顿。
const RUNNING_REPAINT_INTERVAL: std::time::Duration = std::time::Duration::from_millis(100);

/// 空闲时界面多久自己刷新一次
///
/// 1 次/秒，只为了兜住"后台线程写了日志但没人动鼠标"这种情况，
/// 让它最多晚一秒出现在界面上。平时你在界面上点一下、动一下，
/// 系统本来就会通知界面重画，不需要靠这个。
const IDLE_REPAINT_INTERVAL: std::time::Duration = std::time::Duration::from_millis(1000);

// ============================================================
// 应用状态
// ============================================================

/// 设备号的默认值（只有扫不到设备时才会用到）
const DEFAULT_MOBILE_DEVICE_ID: &str = "381QYFD4225M8";

/// 手机显示模式
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DisplayMode {
    /// 手机原来的分辨率和密度
    Original,
    /// 录制用的 2400×1080 / 450dpi（竖屏自然方向）
    Standard,
    /// 快速识别用的 1600×720 / 300dpi（竖屏自然方向）
    Fast,
}

/// 一次 Wi-Fi/显示操作（界面点按钮后丢给后台线程做）
#[derive(Clone, Debug)]
pub enum WifiRequest {
    /// USB 连着的时候：读 IP → tcpip → connect
    Enable { serial: String, port: u16 },
    Connect { addr: String },
    Disconnect { addr: String },
    /// 恢复手机原来的分辨率和密度
    ResetDisplay { serial: String },
    /// 切换显示模式（Standard / Fast）
    SetDisplay { serial: String, fast: bool },
}

/// 应用状态
///
/// 界面上能看到的每一个数字、每一个勾选框，背后都是这里的一个字段。
pub struct AppState {
    // 设备配置
    /// 手机设备号（ADB 序列号或 `IP:端口`）
    pub device_id: String,

    // ADB 设备发现 / Wi-Fi
    /// 后台线程定期扫到的设备
    pub devices: Vec<crate::input::adb_devices::AdbDevice>,
    /// 扫描失败的原因（没装 adb 之类）
    pub devices_error: Option<String>,
    /// 手机 Wi-Fi IP（可以自动读出来，也可以手填）
    pub wifi_ip: String,
    /// Wi-Fi 端口，默认 5555
    pub wifi_port: String,
    /// 上一次 Wi-Fi 操作的结果：(成功没, 说明)
    pub wifi_status: Option<(bool, String)>,
    /// 正在连接/断开，按钮暂时禁用
    pub wifi_busy: bool,
    /// 界面点了按钮后交给后台线程的任务
    pub wifi_request: Option<WifiRequest>,
    /// 当前选择的手机显示模式（选中后立即生效）
    pub display_mode: DisplayMode,

    // 任务配置
    pub run_mode: RunMode,
    pub selected_map: String,
    pub repeat_count: u32,
    pub failure_strategy: FailureStrategy,

    /// 安放建筑速度倍率（1.0 = 原始速度）
    pub place_speed: f64,

    // 多地图配置
    pub multi_maps: Vec<(String, u32)>,
    pub shuffle_maps: bool,
    /// 当前摆给用户看的执行顺序
    ///
    /// 界面上"执行顺序"那一栏显示的就是它，点"开始"时也严格按它跑。
    /// 两处用同一份数据，就不会出现"看到的和跑到的不一样"。
    pub plan_preview: Vec<PlannedGame>,
    /// 生成上面这份顺序时的"原料指纹"（地图清单 + 打乱开关）
    ///
    /// 只有当原料变了才需要重算——否则界面每刷新一次就重洗一遍牌，
    /// 顺序会疯狂乱跳，根本没法看。
    preview_key: String,

    // 运行状态
    pub is_running: bool,
    pub is_paused: bool,
    /// 已请求停止，正在等脚本走到检查点
    pub is_stopping: bool,
    pub current_game: u32,
    pub total_games: u32,
    pub current_map: String,
    pub victory_count: u32,
    pub defeat_count: u32,
    pub error_count: u32,

    // 日志
    pub log_messages: Vec<String>,

    // 地图列表
    pub available_maps: Vec<String>,

    /// 当前所选的图要用到的陷阱，用"、"连成一行（红字提示用）
    ///
    /// 单地图就是那一张图；多地图是清单里所有图的合集。
    pub trap_hint: String,
    /// 生成上面那行字时的"原料"（选了哪几张图）
    ///
    /// 和 `preview_key` 一个套路：只有选的地图变了才需要重算，
    /// 否则界面每刷新一次就要把所有地图文件重读一遍。
    trap_hint_key: String,
}

impl AppState {
    pub fn new() -> Self {
        let available_maps = Self::scan_maps();

        AppState {
            device_id: DEFAULT_MOBILE_DEVICE_ID.to_string(),

            devices: Vec::new(),
            devices_error: None,
            wifi_ip: String::new(),
            wifi_port: "5555".to_string(),
            wifi_status: None,
            wifi_busy: false,
            wifi_request: None,
            display_mode: DisplayMode::Original,

            run_mode: RunMode::SingleMap,
            selected_map: available_maps.first().cloned().unwrap_or_default(),
            repeat_count: 1,
            failure_strategy: FailureStrategy::Continue,

            place_speed: 1.0,

            multi_maps: Vec::new(),
            shuffle_maps: true,
            plan_preview: Vec::new(),
            preview_key: String::new(),

            is_running: false,
            is_paused: false,
            is_stopping: false,
            current_game: 0,
            total_games: 0,
            current_map: String::new(),
            victory_count: 0,
            defeat_count: 0,
            error_count: 0,

            log_messages: Vec::new(),
            available_maps,

            trap_hint: String::new(),
            trap_hint_key: String::new(),
        }
    }

    /// 扫手游地图目录里有哪些地图
    fn scan_maps() -> Vec<String> {
        let dir = map_dir();

        let mut maps = Vec::new();
        if let Ok(entries) = std::fs::read_dir(dir) {
            for entry in entries.flatten() {
                if let Some(name) = entry.file_name().to_str() {
                    if name.ends_with(".json") {
                        maps.push(name.to_string());
                    }
                }
            }
        }
        maps.sort();
        maps
    }

    /// 重新扫一遍地图目录
    /// 添加日志
    pub fn add_log(&mut self, msg: String) {
        let now = chrono::Local::now();
        let timestamp = now.format("%H:%M:%S").to_string();
        self.log_messages.push(format!("[{}] {}", timestamp, msg));

        // 限制日志数量，避免挂机一整夜把内存吃满
        if self.log_messages.len() > 2000 {
            let overflow = self.log_messages.len() - 2000;
            self.log_messages.drain(0..overflow);
        }
    }

    /// 计算成功率
    pub fn win_rate(&self) -> f64 {
        let total = self.victory_count + self.defeat_count + self.error_count;
        if total > 0 {
            (self.victory_count as f64 / total as f64) * 100.0
        } else {
            0.0
        }
    }

    /// 把界面设置打包成运行配置
    fn build_runtime_config(&self) -> RuntimeConfig {
        RuntimeConfig {
            place_speed: self.place_speed,
        }
    }

    /// 当前地图清单 + 打乱开关的"指纹"
    fn plan_key(&self) -> String {
        let mut key = format!(
            "{}|{}|",
            self.run_mode == RunMode::MultiMap,
            self.shuffle_maps
        );
        for (map, count) in &self.multi_maps {
            key.push_str(map);
            key.push(':');
            key.push_str(&count.to_string());
            key.push(';');
        }
        key
    }

    /// 需要时重算执行顺序（界面每帧调用一次）
    ///
    /// 三种情况不重算：
    /// - 不是多地图模式（单地图就一张图，没有顺序可言）
    /// - 正在跑（手上这份就是正在执行的，中途改配置不能让显示对不上）
    /// - 指纹没变（否则每帧都重洗一次牌）
    fn refresh_plan_if_needed(&mut self) {
        if self.run_mode != RunMode::MultiMap {
            self.plan_preview.clear();
            self.preview_key.clear();
            return;
        }

        if self.is_running {
            return;
        }

        let key = self.plan_key();
        if key != self.preview_key {
            self.preview_key = key;
            self.plan_preview = build_multi_map_plan(&self.multi_maps, self.shuffle_maps);
        }
    }

    /// 需要时重算"这几张图要用哪些陷阱"（界面每帧调用一次）
    ///
    /// 和 [`Self::refresh_plan_if_needed`] 一样先对指纹：选的地图没变就什么都不做，
    /// 不然每帧都要把配置目录里的 json 重读一遍。
    fn refresh_trap_hint_if_needed(&mut self) {
        // 单地图看当前选中的那张，多地图看整张清单
        let files: Vec<String> = if self.run_mode == RunMode::MultiMap {
            self.multi_maps.iter().map(|(map, _)| map.clone()).collect()
        } else {
            vec![self.selected_map.clone()]
        };

        let key = files.join("|");
        if key == self.trap_hint_key {
            return;
        }
        self.trap_hint_key = key;
        self.trap_hint = union_map_traps(&files);
    }

    /// 重新洗一次牌（点"重新打乱"按钮）
    fn reroll_plan(&mut self) {
        self.plan_preview = build_multi_map_plan(&self.multi_maps, self.shuffle_maps);
        // 同步指纹，免得下一帧又被当成"原料变了"再洗一次
        self.preview_key = self.plan_key();
    }

    /// 把这次的执行顺序写进日志（局数太多时只列前面一部分）
    fn log_plan_order(&mut self, params: &AutomationParams) {
        const MAX_SHOW: usize = 20;

        let labels: Vec<String> = params
            .game_plan
            .iter()
            .map(|g| g.map_label.clone())
            .collect();

        let text = if labels.len() <= MAX_SHOW {
            labels.join(" → ")
        } else {
            format!(
                "{} → …（后面还有 {} 局）",
                labels[..MAX_SHOW].join(" → "),
                labels.len() - MAX_SHOW
            )
        };

        self.add_log(format!("执行顺序（共{}局）: {}", labels.len(), text));
    }

    /// 按当前界面选项组装任务参数
    ///
    /// 返回 Err 时附带原因（比如"没选地图"），界面会把原因写进日志。
    fn build_params(&self) -> Result<AutomationParams, String> {
        let device_id = self.device_id.trim();
        if device_id.is_empty() {
            return Err("先选一台手机（插好 USB 或连上 Wi-Fi）".to_string());
        }

        match self.run_mode {
            RunMode::SingleMap => {
                if self.selected_map.is_empty() {
                    return Err(format!(
                        "没有选择地图，请先在 {} 目录放入地图配置文件",
                        map_dir()
                    ));
                }
                Ok(AutomationParams::single_map(
                    &self.selected_map,
                    self.repeat_count,
                    device_id,
                    self.failure_strategy,
                ))
            }
            RunMode::MultiMap => {
                if self.multi_maps.is_empty() {
                    return Err("多地图模式至少要添加一张地图".to_string());
                }

                // 用界面上已经给用户看过的那份顺序，不再重新洗牌。
                let plan = if self.plan_preview.is_empty() {
                    build_multi_map_plan(&self.multi_maps, self.shuffle_maps)
                } else {
                    self.plan_preview.clone()
                };

                Ok(AutomationParams::from_plan(
                    plan,
                    device_id,
                    RunMode::MultiMap,
                    self.failure_strategy,
                ))
            }
        }
    }
}

impl Default for AppState {
    fn default() -> Self {
        Self::new()
    }
}

// ============================================================
// 进度回调（后台线程 → 界面）
// ============================================================

/// 把后台进度写回界面状态
///
/// 每条回调都只短暂地锁一下状态，写完立刻松手。
struct GuiProgress {
    state: Arc<Mutex<AppState>>,
}

impl GuiProgress {
    /// 短暂加锁执行一段操作
    fn with_state<F: FnOnce(&mut AppState)>(&self, f: F) {
        if let Ok(mut state) = self.state.lock() {
            f(&mut state);
        }
    }
}

impl Progress for GuiProgress {
    fn on_plan_ready(&self, total_games: u32, map_labels: &[String]) {
        self.with_state(|state| {
            state.total_games = total_games;
            state.add_log(format!(
                "任务开始：共{}局，涉及{}张地图（{}）",
                total_games,
                map_labels.len(),
                map_labels.join("、")
            ));
        });
    }

    fn on_game_start(&self, index: u32, total: u32, map_label: &str) {
        self.with_state(|state| {
            state.current_game = index;
            state.total_games = total;
            state.current_map = map_label.to_string();
        });
    }

    fn on_game_end(&self, _index: u32, _result: &str, stats: &RunStats) {
        self.with_state(|state| {
            state.victory_count = stats.victory;
            state.defeat_count = stats.defeat;
            state.error_count = stats.error;
        });
    }

    fn on_finish(&self, stats: &RunStats, stopped: bool) {
        self.with_state(|state| {
            state.victory_count = stats.victory;
            state.defeat_count = stats.defeat;
            state.error_count = stats.error;

            if stopped {
                state.add_log(format!(
                    "任务已停止：已执行{}局（胜利{}，失败{}，错误{}）",
                    stats.finished(),
                    stats.victory,
                    stats.defeat,
                    stats.error
                ));
            } else {
                state.add_log(format!(
                    "任务完成：计划{}局，已执行{}局（胜利{}，失败{}，错误{}，成功率{:.1}%）",
                    stats.total,
                    stats.finished(),
                    stats.victory,
                    stats.defeat,
                    stats.error,
                    stats.win_rate()
                ));
            }
        });
    }
}

// ============================================================
// GUI 应用
// ============================================================

/// GUI 应用
pub struct App {
    state: Arc<Mutex<AppState>>,
    /// 设备扫描线程只启动一次
    device_watch_started: bool,
}

impl App {
    pub fn new(state: Arc<Mutex<AppState>>) -> Self {
        App {
            state,
            device_watch_started: false,
        }
    }

    /// 定期扫描 adb 设备，插上手机后界面自动出现
    fn start_device_watch(&mut self) {
        if self.device_watch_started {
            return;
        }
        self.device_watch_started = true;

        let state = self.state.clone();
        std::thread::spawn(move || loop {
            let result = crate::input::adb_devices::list_devices();

            if let Ok(mut s) = state.lock() {
                match result {
                    Ok(list) => {
                        s.devices_error = None;
                        s.devices = list.clone();
                        auto_pick_device(&mut s, &list);
                    }
                    Err(e) => s.devices_error = Some(e),
                }
            }

            std::thread::sleep(std::time::Duration::from_secs(2));
        });
    }

    /// 启动自动化任务（在后台线程中运行）
    fn start_automation(&self, params: AutomationParams) {
        let state = self.state.clone();

        std::thread::spawn(move || {
            let progress = GuiProgress {
                state: state.clone(),
            };

            let result = automation::run(&params, &progress);

            // 任务结束了，全局停止快捷键退出待命：
            // 免得跑完之后你在别的软件里按 F12，还在我们这儿插一面"停止"的旗子
            run_cfg::set_hotkey_armed(false);

            // 收尾：无论成功、失败还是被停止，都要把界面状态复位
            if let Ok(mut s) = state.lock() {
                s.is_running = false;
                s.is_paused = false;
                s.is_stopping = false;

                if let Err(e) = &result {
                    if matches!(e, AppError::Interrupted { .. }) {
                        s.add_log("任务已停止".to_string());
                    } else {
                        s.add_log(format!("任务异常结束: {}", e));
                    }
                }
            }
        });
    }
}

/// 当前设备不在列表里时，只有一个手机就自动选它
fn auto_pick_device(state: &mut AppState, devices: &[crate::input::adb_devices::AdbDevice]) {
    let current = state.device_id.trim().to_string();
    if !current.is_empty() && devices.iter().any(|d| d.serial == current && d.online()) {
        return;
    }

    let phones: Vec<_> = devices
        .iter()
        .filter(|d| d.online() && !d.is_emulator())
        .collect();

    if phones.len() == 1 {
        state.device_id = phones[0].serial.clone();
    }
}

/// 把 IP 和端口拼成 `IP:端口`；IP 里已经带端口就原样用
fn wifi_address(ip: &str, port: u16) -> Option<String> {
    let ip = ip.trim();
    if ip.is_empty() {
        return None;
    }
    if ip.contains(':') {
        Some(ip.to_string())
    } else {
        Some(format!("{}:{}", ip, port))
    }
}

/// 找一个 USB 连着、可以直接做 `adb tcpip` 的设备
fn selected_usb_serial(state: &AppState) -> Option<String> {
    let current = state.device_id.trim();
    if !current.is_empty()
        && !current.contains(':')
        && !current.starts_with("emulator-")
        && state
            .devices
            .iter()
            .any(|d| d.serial == current && d.online())
    {
        return Some(current.to_string());
    }

    state
        .devices
        .iter()
        .find(|d| d.online() && !d.is_wifi() && !d.is_emulator())
        .map(|d| d.serial.clone())
}

/// 在后台执行 Wi-Fi 连接/断开，结果写回界面状态
fn start_wifi_request(state: Arc<Mutex<AppState>>, request: WifiRequest) {
    std::thread::spawn(move || {
        if let Ok(mut s) = state.lock() {
            s.wifi_busy = true;
            s.wifi_status = Some((true, "正在处理…".to_string()));
        }

        let (result, address) = match request {
            WifiRequest::Enable { serial, port } => {
                let result = crate::input::adb_devices::enable_wifi(&serial, port);
                let addr = result.as_ref().ok().cloned();
                (result.map(|a| format!("已连接 {}", a)), addr)
            }
            WifiRequest::Connect { addr } => {
                let result = crate::input::adb_devices::connect(&addr);
                (result.map(|_| format!("已连接 {}", addr)), Some(addr))
            }
            WifiRequest::Disconnect { addr } => (
                crate::input::adb_devices::disconnect(&addr)
                    .map(|_| format!("已断开 {}", addr)),
                None,
            ),
            WifiRequest::ResetDisplay { serial } => (
                crate::input::adb_devices::reset_display(&serial)
                    .map(|_| "已恢复手机原来的分辨率和密度".to_string()),
                None,
            ),
            WifiRequest::SetDisplay { serial, fast } => (
                crate::input::adb_devices::ensure_recording_display(&serial, fast)
                    .map(|adjust| format!("显示已切换：{}", adjust.after)),
                None,
            ),
        };

        let devices = crate::input::adb_devices::list_devices();

        if let Ok(mut s) = state.lock() {
            s.wifi_busy = false;

            match result {
                Ok(message) => {
                    s.wifi_status = Some((true, message.clone()));
                    s.add_log(format!("连接/显示：{}", message));

                    if let Some(addr) = address {
                        s.device_id = addr.clone();
                        if let Some((ip, _)) = addr.rsplit_once(':') {
                            s.wifi_ip = ip.to_string();
                        }
                    }
                }
                Err(e) => {
                    s.wifi_status = Some((false, e.clone()));
                    s.add_log(format!("连接/显示失败：{}", e));
                }
            }

            if let Ok(list) = devices {
                s.devices = list.clone();
                auto_pick_device(&mut s, &list);
            }
        }
    });
}

impl eframe::App for App {
    fn update(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
        self.start_device_watch();
        // 把后台线程产生的日志搬到界面上来
        {
            let incoming = crate::gui_log::drain();
            if !incoming.is_empty() {
                if let Ok(mut state) = self.state.lock() {
                    for line in incoming {
                        state.log_messages.push(line);
                    }
                    if state.log_messages.len() > 2000 {
                        let overflow = state.log_messages.len() - 2000;
                        state.log_messages.drain(0..overflow);
                    }
                }
            }
        }

        let mut state = self.state.lock().unwrap();
        self.draw_ui(ctx, &mut state);

        // 界面上的 Wi-Fi 按钮只"下单"，真正跑 adb 的线程在这里启动，
        // 免得 adb connect 卡几秒把界面冻住。
        let wifi_request = state.wifi_request.take();

        // 按需要刷新，**不要**写成无条件的 `ctx.request_repaint()`。
        //
        // 那句等于命令界面"画完这一帧，立刻再画下一帧"，永远不停。
        // 结果是窗口一开着就烧满一个 CPU 核心；窗口被别的程序挡住时更凶
        // （挡住之后系统不再按屏幕刷新率限速，界面会全速空转），
        // 实测能吃掉两个核心，把整台机器的画面拖到 1 帧，
        // 只有鼠标箭头不受影响（它由硬件单独绘制，不排队）。
        //
        // 现在是"跑任务时 10 次/秒、空闲时 1 次/秒、Wi-Fi 操作时 5 次/秒"：
        // 该看到的照样看得到，空闲时占用几乎为零。
        let interval = if state.wifi_busy {
            std::time::Duration::from_millis(200)
        } else if state.is_running || state.is_stopping {
            RUNNING_REPAINT_INTERVAL
        } else {
            IDLE_REPAINT_INTERVAL
        };
        ctx.request_repaint_after(interval);
        drop(state);

        if let Some(request) = wifi_request {
            // 立刻显示"处理中"，避免连着点两下
            if let Ok(mut s) = self.state.lock() {
                s.wifi_busy = true;
                s.wifi_status = Some((true, "正在处理…".to_string()));
            }
            start_wifi_request(self.state.clone(), request);
        }
    }
}

/// 从地图配置文件里读出"这张图要用到哪些陷阱"
///
/// 三个来源，缺一不可：
/// - 顶层的 `traps`：开局第一次进商城时要选的陷阱
/// - 各波次里的 `select_traps`：打到中途一键清空后重新选的陷阱
/// - 第九波 `variants.left/right` 里的 `select_traps`：左右方案各自的陷阱
///
/// 按出场顺序去重，同一张陷阱出现几次只留一个。
/// 文件读不了或格式不对就返回空——这只是给用户看的一行提示，
/// 不该因为一张坏文件把整个界面拖住。
fn read_map_traps(config_file: &str) -> Vec<String> {
    let path = format!("{}/{}", map_dir(), config_file);
    let Ok(text) = std::fs::read_to_string(&path) else {
        log::warn!("读不到地图配置，陷阱提示跳过: {}", path);
        return Vec::new();
    };
    parse_map_traps(&text)
}

/// 地图配置文件放在哪个目录
///
/// 端游一套、手游一套，两边格式不一样，所以分开摆。
fn map_dir() -> &'static str {
    // 目录只有 automation 那一处说了算：界面列表、陷阱提示、真正去读文件
    // 三个地方必须指向同一个目录，各写一份早晚会有一处忘了改
    automation::map_dir()
}

/// 把几张图要用的陷阱合成一行名单
///
/// 按图的先后顺序排，同一张陷阱在多张图里都要用的话只写一遍。
fn union_map_traps(files: &[String]) -> String {
    let mut names: Vec<String> = Vec::new();
    for file in files {
        for name in read_map_traps(file) {
            if !names.contains(&name) {
                names.push(name);
            }
        }
    }
    names.join("、")
}

/// [`read_map_traps`] 的正文，单独拆出来是为了能拿一段现成的 json 直接测
fn parse_map_traps(text: &str) -> Vec<String> {
    let Ok(json) = serde_json::from_str::<serde_json::Value>(text) else {
        log::warn!("地图配置格式不对，陷阱提示跳过");
        return Vec::new();
    };

    let mut names = Vec::new();
    collect_trap_names(&json["traps"], &mut names);

    if let Some(waves) = json["waves"].as_array() {
        for wave in waves {
            collect_trap_names(&wave["select_traps"], &mut names);

            // 最后一波如果写了左右出口两套方案，两边的 select_traps 都要算
            if let Some(variants) = wave.get("variants") {
                for side in ["left", "right"] {
                    if let Some(plan) = variants.get(side) {
                        collect_trap_names(&plan["select_traps"], &mut names);
                    }
                }
            }
        }
    }

    names
}

/// 把一段 `[{"name": "..."}, ...]` 里的名字收进 `out`，重的不要
fn collect_trap_names(list: &serde_json::Value, out: &mut Vec<String>) {
    let Some(items) = list.as_array() else {
        return;
    };
    for item in items {
        if let Some(name) = item["name"].as_str() {
            if !out.iter().any(|n| n == name) {
                out.push(name.to_string());
            }
        }
    }
}

/// 中央配置区的占位情况
///
/// 只给测试用：内容是"配置区里所有东西加起来有多高"，
/// 可用是"窗口里给配置区留了多高"。内容超过可用，用户就得上下滚动才能看全。
struct ConfigAreaFit {
    content_height: f32,
    available_height: f32,
    content_width: f32,
    available_width: f32,
}

impl ConfigAreaFit {
    /// 配置区是不是放不下、需要滚动才看得全
    fn needs_scrolling(&self) -> bool {
        self.content_height > self.available_height
    }

    /// 有没有东西横着顶出窗口
    ///
    /// 横向溢出比纵向更阴——纵向至少还有滚动条兜底，
    /// 横向是直接裁掉，用户看到的就是"控件少了几个"，还查不出原因。
    fn overflows_horizontally(&self) -> bool {
        self.content_width > self.available_width
    }
}

impl App {
    /// 画出整个界面
    ///
    /// 从 `update` 里搬出来的，为的是让测试能把整套界面真跑一遍：
    /// `update` 需要一个 `eframe::Frame`（只有真实窗口才给得出来），测试里造不出来。
    ///
    /// 它是 `App` 的方法而不是一个普通函数，因为"开始"按钮要调用
    /// `self.start_automation` 把任务丢到后台线程去。
    fn draw_ui(&self, ctx: &egui::Context, state: &mut AppState) -> ConfigAreaFit {
        // 地图清单或打乱开关有变动时，重算一遍执行顺序
        state.refresh_plan_if_needed();

        // 换了地图就重新算一遍"这张图要用哪些陷阱"
        state.refresh_trap_hint_if_needed();

        // 顶部面板：状态栏
        egui::TopBottomPanel::top("status_bar").show(ctx, |ui| {
            ui.horizontal(|ui| {
                let status = if state.is_stopping {
                    "停止中…"
                } else if state.is_running {
                    if state.is_paused {
                        "已暂停"
                    } else {
                        "运行中"
                    }
                } else {
                    "就绪"
                };
                ui.label(format!("状态: {}", status));

                if state.is_running {
                    ui.separator();
                    ui.label(format!("第 {}/{} 局", state.current_game, state.total_games));
                    ui.separator();
                    ui.label(format!("地图: {}", state.current_map));

                    // 下一局是哪张图（current_game 从 1 开始算，所以正好是列表里的下一项）
                    if let Some(next) = state.plan_preview.get(state.current_game as usize) {
                        ui.separator();
                        ui.label(format!("下一局: {}", next.map_label));
                    }
                }

                // 右上角常驻"紧急停止按哪个键"，一眼就能看到
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    ui.label(
                        egui::RichText::new(format!(
                            "紧急停止: {}",
                            crate::hotkey::STOP_KEY_NAME
                        ))
                        .weak(),
                    );
                });
            });
        });

        // 底部面板：日志输出
        egui::TopBottomPanel::bottom("log_panel")
            .resizable(true)
            .default_height(LOG_PANEL_H)
            .show(ctx, |ui| {
                ui.horizontal(|ui| {
                    ui.label("日志输出");
                    if ui.button("清空日志").clicked() {
                        state.log_messages.clear();
                    }
                    if ui.button("导出日志").clicked() {
                        match export_logs(&state.log_messages) {
                            Ok(path) => state.add_log(format!("日志已导出: {}", path)),
                            Err(e) => state.add_log(format!("日志导出失败: {}", e)),
                        }
                    }

                    // 统计数字挤进这一行，给上面的配置区腾出一行的高度。
                    // 小一号字 + 靠右，不跟"日志输出"那几个按钮抢地方。
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        ui.label(
                            egui::RichText::new(format!(
                                "胜利 {} │ 失败 {} │ 错误 {} │ 成功率 {:.1}%",
                                state.victory_count,
                                state.defeat_count,
                                state.error_count,
                                state.win_rate()
                            ))
                            .weak()
                            .small(),
                        );
                    });
                });

                // 只画"看得见的那几行"，不要 2000 行全都排一遍。
                //
                // 日志最多留 2000 行，而这个面板高 132 像素、一次也就显示
                // 十行左右。原来用 `show` 是"每一行都排版，排完再把看不见的裁掉"，
                // 于是日志攒得越久、每一帧越贵。
                //
                // `show_rows` 是按固定行高算的：先把整块内容的高度报给滚动条
                // （2000 行有多高），然后**只**把当前窗口里那十来行交给 egui 排版。
                // 代价从"跟日志行数成正比"变成固定的一点点，看一天日志也还是这么多。
                //
                // 前提是每一行必须真的只占一行高，所以下面的文字关掉了自动换行
                // （`truncate`）：太长的一行会在右边以"…"收尾，点"导出日志"能看到全文。
                // 留着自动换行的话，一行会变成两行高，行高算不准，滚动位置就会错位。
                let row_height = ui.text_style_height(&egui::TextStyle::Monospace);
                egui::ScrollArea::vertical()
                    .auto_shrink([false, false])
                    .stick_to_bottom(true)
                    .show_rows(ui, row_height, state.log_messages.len(), |ui, row_range| {
                        for i in row_range {
                            ui.add(
                                egui::Label::new(
                                    egui::RichText::new(&state.log_messages[i]).monospace(),
                                )
                                .truncate(),
                            );
                        }
                    });
            });

        // 中央面板：配置和控制
        let mut fit = ConfigAreaFit {
            content_height: 0.0,
            available_height: 0.0,
            content_width: 0.0,
            available_width: 0.0,
        };
        egui::CentralPanel::default().show(ctx, |ui| {
            // 行距收紧：窗口只有 540 高，省下来的每一行都算数。
            // 从 4 一路收到 2：按钮下面新添了那行陷阱提示，多地图模式的配置区
            // 本来就正好占满一屏，这几个像素只能从行距里匀。
            // 收得再紧就有别的代价了（下面的小列表要少显示一行），2 是权衡下来的位置。
            ui.spacing_mut().item_spacing.y = 2.0;

            // 兜底用的滚动条：照现在的排法一屏刚好放得下（测试盯着这件事），
            // 万一将来往上加东西放不下了，用户还能滚动看全，而不是直接看不见
            let scrolled = egui::ScrollArea::vertical()
                .auto_shrink([false, false])
                .show(ui, |ui| {
                    // 上面并排两块：设备配置（左）｜任务配置（右）
                    ui.columns(2, |cols| {
                        draw_device_config(&mut cols[0], state);
                        draw_task_config(&mut cols[1], state);
                    });

                    ui.add_space(2.0);

                    // 拟人化设置（整行）
                    draw_human_like_config(ui, state);

                    ui.add_space(2.0);

                    // 多地图配置（整行，只有多地图模式才出现）
                    if state.run_mode == RunMode::MultiMap {
                        draw_multi_map_config(ui, state);

                        ui.add_space(2.0);
                    }

                    // 控制按钮
                    ui.horizontal(|ui| {
                        let start_enabled = !state.is_running;
                        let stop_enabled = state.is_running && !state.is_stopping;
                        let pause_enabled = state.is_running && !state.is_stopping;

                        if ui
                            .add_enabled(start_enabled, egui::Button::new("▶ 开始"))
                            .clicked()
                        {
                            // 按最新的地图清单把执行顺序定下来（点开始前最后确认一次）
                            state.refresh_plan_if_needed();

                            match state.build_params() {
                                Ok(params) => {
                                    {
                                        // 1. 把界面配置写进全局运行配置
                                        run_cfg::set_runtime_config(state.build_runtime_config());

                                        // 顺手把这次的执行顺序写进日志，方便事后对照日志文件
                                        state.log_plan_order(&params);

                                        // 2. 清掉上一次任务残留的停止标记
                                        run_cfg::reset_control();

                                        // 让全局停止快捷键进入待命：从现在起，F12 就能停
                                        run_cfg::set_hotkey_armed(true);

                                        // 3. 复位统计数字
                                        state.is_running = true;
                                        state.is_paused = false;
                                        state.is_stopping = false;
                                        state.current_game = 0;
                                        state.total_games = params.total_games();
                                        state.victory_count = 0;
                                        state.defeat_count = 0;
                                        state.error_count = 0;
                                        state.add_log("开始执行...".to_string());

                                        // 4. 丢到后台线程去跑
                                        self.start_automation(params);
                                    }
                                }
                                Err(reason) => {
                                    state.add_log(format!("无法开始: {}", reason));
                                }
                            }
                        }

                        if ui
                            .add_enabled(pause_enabled, egui::Button::new("⏸ 暂停"))
                            .clicked()
                        {
                            state.is_paused = !state.is_paused;
                            run_cfg::set_paused(state.is_paused);
                            if state.is_paused {
                                state.add_log("已暂停（做完当前这一步后停住）".to_string());
                            } else {
                                state.add_log("已恢复".to_string());
                            }
                        }

                        if ui
                            .add_enabled(
                                stop_enabled,
                                egui::Button::new(format!(
                                    "■ 停止 ({})",
                                    crate::hotkey::STOP_KEY_NAME
                                )),
                            )
                            .clicked()
                        {
                            state.is_stopping = true;
                            state.is_paused = false;
                            run_cfg::set_paused(false);
                            run_cfg::request_stop();
                            state.add_log(format!(
                                "正在停止…（等当前动作做完；也可以直接按 {}）",
                                crate::hotkey::STOP_KEY_NAME
                            ));
                        }
                    });

                    // 按钮下面那行红字：这张图要用到哪些陷阱
                    //
                    // 最多占两行，再多就在这一小块里自己滚。
                    // 不封顶的话，多地图选的图一多、名单一长，就会把内容顶高，
                    // 上面那排按钮跟着被顶出屏幕——那正是这条排版测试防的事。
                    if !state.trap_hint.is_empty() {
                        ui.add_space(2.0);
                        let hint_max_h =
                            ui.text_style_height(&egui::TextStyle::Body) * TRAP_HINT_MAX_LINES;
                        egui::ScrollArea::vertical()
                            .id_salt("trap_hint")
                            .max_height(hint_max_h)
                            // 这块滚动区是套在外层配置区滚动区里的。egui 默认给
                            // "滚动区里的滚动区"垫了个 64 像素的地板（怕嵌套时被压成 0），
                            // 不把这层地板撤掉，`max_height` 就形同虚设，整块会被撑到 64 高
                            .min_scrolled_height(0.0)
                            .auto_shrink([false, true])
                            .show(ui, |ui| {
                                ui.label(
                                    egui::RichText::new(format!(
                                        "本图所需陷阱: {}",
                                        state.trap_hint
                                    ))
                                    .color(egui::Color32::RED),
                                );
                            });
                    }
                });

            // 量一下配置区："内容多高"和"留给它的地方多高"。
            // 内容比地方高，就说明用户得滚动才看得全——测试盯着这个数。
            fit = ConfigAreaFit {
                content_height: scrolled.content_size.y,
                available_height: scrolled.inner_rect.height(),
                content_width: scrolled.content_size.x,
                available_width: scrolled.inner_rect.width(),
            };
        });

        // 万一以后界面加东西加过头了，这里留一句痕迹，
        // 免得用户只能说"感觉要往下滚"，我们还得到处猜是哪块变高了
        if fit.needs_scrolling() {
            log::debug!(
                "配置区一屏放不下了：内容高 {:.0}，可用高 {:.0}",
                fit.content_height,
                fit.available_height
            );
        }

        fit
    }
}

/// 导出日志到文件
///
/// 文件名带时间戳，多次导出不会互相覆盖。
fn export_logs(messages: &[String]) -> Result<String, std::io::Error> {
    let now = chrono::Local::now();
    let file_name = format!("logs/gui_{}.log", now.format("%Y%m%d_%H%M%S"));

    if let Some(parent) = std::path::Path::new(&file_name).parent() {
        std::fs::create_dir_all(parent)?;
    }

    std::fs::write(&file_name, messages.join("\n"))?;
    Ok(file_name)
}

// ============================================================
// 启动 GUI
// ============================================================

/// 启动 GUI 应用
pub fn run_gui(state: Arc<Mutex<AppState>>) -> Result<(), eframe::Error> {
    // 先安排"值班员"盯住全局停止键。
    // 放在这里而不是界面建好之后，是因为脚本随时可能已经跑起来了。
    spawn_stop_hotkey_listener(state.clone());

    let options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_inner_size([WINDOW_W, WINDOW_H])
            // 固定大小：边框不能拖、右上角的最大化按钮也去掉。
            // 两个都要写：只写 resizable(false) 的话，边框确实拖不动了，
            // 但最大化按钮还留在那儿，点一下窗口还是会被撑满屏幕。
            .with_resizable(false)
            .with_maximize_button(false),
        ..Default::default()
    };

    eframe::run_native(
        "控制面板",
        options,
        Box::new(|cc| {
            setup_chinese_font(&cc.egui_ctx);
            Ok(Box::new(App::new(state)))
        }),
    )
}

// ============================================================
// 全局停止快捷键
// ============================================================

/// 安排一个"值班员"：按下全局停止键 = 帮你点了"■ 停止"
///
/// 只有任务真正在跑的时候才理这个键（见 [`run_cfg::set_hotkey_armed`]）——
/// 空闲时你在别的软件里按 F12（很多软件拿它当截图键），
/// 不该在我们这里留下任何动静。
///
/// 停止动作分两步，顺序很重要：
/// 1. 先插旗（`request_stop`）。这一步只碰一个开关，不碰界面数据，
///    所以**绝不会被界面卡住**——紧急停止的可靠性全压在这一步上。
/// 2. 再改界面显示（"停止中…"和日志）。这一步拿不到界面锁就跳过，
///    顶多界面上少显示一句话，停止本身照常生效。
fn spawn_stop_hotkey_listener(state: Arc<Mutex<AppState>>) {
    log::info!(
        "全局停止快捷键已就绪：{}（在任何窗口下按一下都能停）",
        crate::hotkey::STOP_KEY_NAME
    );

    crate::hotkey::spawn_listener(move || handle_stop_hotkey(&state));
}

/// 按下全局停止键之后要做的事
///
/// 和界面上的"■ 停止"按钮做的是同一件事，只是按的人换成了键盘。
/// 单独拆成一个函数，是为了让测试能直接把"按下之后发生什么"跑一遍——
/// "到底有没有按键"那一步依赖系统接口，测试里造不出来。
fn handle_stop_hotkey(state: &Mutex<AppState>) {
    // 任务没在跑的时候不理它：免得你在别的软件里按 F12 也在这儿留下动静
    if !run_cfg::is_hotkey_armed() {
        return;
    }

    // 先插旗。这一步不碰界面数据，绝不会被界面卡住，
    // 所以哪怕后面界面没更新上，停止也照样生效。
    run_cfg::request_stop();

    // 再改界面显示。界面正忙（正在刷新某一帧）就先不写，不影响停止本身。
    if let Ok(mut s) = state.try_lock() {
        s.is_stopping = true;
        s.is_paused = false;
        s.add_log(format!(
            "按下全局快捷键 {}，正在停止…（等当前动作做完）",
            crate::hotkey::STOP_KEY_NAME
        ));
    }
}

/// 设置中文字体
pub fn setup_chinese_font(ctx: &egui::Context) {
    // 尝试加载系统中文字体
    let font_paths = [
        "C:\\Windows\\Fonts\\msyh.ttc",   // 微软雅黑
        "C:\\Windows\\Fonts\\simhei.ttf", // 黑体
        "C:\\Windows\\Fonts\\simsun.ttc", // 宋体
        "C:\\Windows\\Fonts\\msyhbd.ttc", // 微软雅黑粗体
    ];

    for font_path in &font_paths {
        if let Ok(font_data) = std::fs::read(font_path) {
            let mut fonts = egui::FontDefinitions::default();
            fonts
                .font_data
                .insert("chinese".to_owned(), egui::FontData::from_owned(font_data));

            // 将中文字体添加到所有字体族的末尾
            for family in [egui::FontFamily::Proportional, egui::FontFamily::Monospace] {
                fonts
                    .families
                    .entry(family)
                    .or_default()
                    .push("chinese".to_owned());
            }

            ctx.set_fonts(fonts);
            log::info!("已加载中文字体: {}", font_path);
            return;
        }
    }

    log::warn!("未找到中文字体，界面可能显示方块");
}

// ============================================================
// 界面上的四块配置
// ============================================================
//
// 拆成一个个小函数，好处有两个：
// 1. `draw_ui` 里少一大坨，看得清楚哪块是哪块
// 2. 测试能单独把某一块拖出来真画一遍。界面代码光"编译通过"说明不了什么，
//    有些毛病（比如控件编号撞车）只有真画一次才会炸出来
//
// 窗口宽度是定死的 700，所以这里的排版都按"两块并排、每块约 340 宽"来安排。

/// 设备配置（左上那块）
fn draw_device_config(ui: &mut egui::Ui, state: &mut AppState) {
    ui.group(|ui| {
        ui.strong("设备配置");

        ui.horizontal(|ui| {
            ui.label("运行平台");
            ui.label(egui::RichText::new("手游（ADB 控制）").strong());
        });

        {
            // 设备号不再手抄：后台每 2 秒扫一次 adb，插上手机/连上 Wi-Fi 会自动出现
            let devices = state.devices.clone();
            let current = state.device_id.trim().to_string();
            let selected_text = devices
                .iter()
                .find(|d| d.serial == current)
                .map(|d| d.short_label())
                .unwrap_or_else(|| {
                    if current.is_empty() {
                        "选择设备".to_string()
                    } else {
                        current.clone()
                    }
                });

            ui.horizontal(|ui| {
                ui.label("设备号");
                egui::ComboBox::from_id_salt("mobile_device_select")
                    .width(200.0)
                    .selected_text(selected_text)
                    .show_ui(ui, |ui| {
                        if devices.is_empty() {
                            ui.label("没检测到设备");
                        }
                        for device in &devices {
                            let response = ui.selectable_label(
                                device.serial == current,
                                device.short_label(),
                            );
                            let response = if device.model.is_empty() {
                                response
                            } else {
                                response.on_hover_text(format!("型号：{}", device.model))
                            };
                            if response.clicked() {
                                state.device_id = device.serial.clone();
                            }
                        }
                    });

                if ui.small_button("刷新").clicked() {
                    match crate::input::adb_devices::list_devices() {
                        Ok(list) => {
                            state.devices_error = None;
                            state.devices = list.clone();
                            auto_pick_device(state, &list);
                        }
                        Err(e) => state.devices_error = Some(e),
                    }
                }
            });

            if let Some(error) = &state.devices_error {
                ui.colored_label(
                    egui::Color32::from_rgb(0xc0, 0x39, 0x2b),
                    format!("设备列表：{}", error),
                );
            } else if state.devices.is_empty() {
                ui.label(
                    egui::RichText::new("插好数据线或连上 Wi-Fi 后会自动出现")
                        .weak()
                        .small(),
                );
            }
        }

        {
            // 当前设备号本身就是 Wi-Fi 地址时，把 IP 填进来，方便掉线后一键重连
            if state.wifi_ip.trim().is_empty() {
                if let Some((ip, _)) = state.device_id.trim().rsplit_once(':') {
                    state.wifi_ip = ip.to_string();
                }
            }

            let title = if state.wifi_busy {
                "Wi-Fi / 显示（处理中…）"
            } else {
                "Wi-Fi / 显示"
            };

            egui::CollapsingHeader::new(title)
                .default_open(false)
                .show(ui, |ui| {
                    ui.horizontal(|ui| {
                        ui.label("IP");
                        ui.add(
                            egui::TextEdit::singleline(&mut state.wifi_ip)
                                .desired_width(105.0)
                                .hint_text("192.168.1.5"),
                        );
                        ui.label("端口");
                        ui.add(
                            egui::TextEdit::singleline(&mut state.wifi_port)
                                .desired_width(42.0)
                                .hint_text("5555"),
                        );
                    });

                    ui.horizontal(|ui| {
                        let busy = state.wifi_busy;
                        let port = state.wifi_port.trim().parse::<u16>().unwrap_or(5555);
                        let usb_serial = selected_usb_serial(state);

                        if ui
                            .add_enabled(
                                !busy && usb_serial.is_some(),
                                egui::Button::new("USB 开启无线"),
                            )
                            .on_disabled_hover_text("先用 USB 连上手机")
                            .clicked()
                        {
                            if let Some(serial) = usb_serial {
                                state.wifi_request =
                                    Some(WifiRequest::Enable { serial, port });
                            }
                        }

                        if ui
                            .add_enabled(!busy, egui::Button::new("连接"))
                            .clicked()
                        {
                            match wifi_address(&state.wifi_ip, port) {
                                Some(addr) => {
                                    state.wifi_request = Some(WifiRequest::Connect { addr })
                                }
                                None => {
                                    state.wifi_status =
                                        Some((false, "先填手机 IP".to_string()))
                                }
                            }
                        }

                        if ui
                            .add_enabled(!busy, egui::Button::new("断开"))
                            .clicked()
                        {
                            match wifi_address(&state.wifi_ip, port) {
                                Some(addr) => {
                                    state.wifi_request = Some(WifiRequest::Disconnect { addr })
                                }
                                None => {
                                    state.wifi_status =
                                        Some((false, "先填手机 IP".to_string()))
                                }
                            }
                        }
                    });

                    match &state.wifi_status {
                        Some((true, message)) => {
                            ui.colored_label(
                                egui::Color32::from_rgb(0x2e, 0x9e, 0x55),
                                message,
                            );
                        }
                        Some((false, message)) => {
                            ui.colored_label(
                                egui::Color32::from_rgb(0xc0, 0x39, 0x2b),
                                message,
                            );
                        }
                        None => {
                            ui.label(
                                egui::RichText::new(
                                    "首次用 USB 连一次，点「USB 开启无线」后可以拔线",
                                )
                                .weak()
                                .small(),
                            );
                        }
                    }

                    ui.label(
                        egui::RichText::new("显示（选中后立即生效，不是点开始才改）")
                            .weak()
                            .small(),
                    );

                    let busy = state.wifi_busy;
                    let serial = state.device_id.trim().to_string();
                    let enabled = !busy && !serial.is_empty();
                    let mut mode = state.display_mode;

                    ui.add_enabled_ui(enabled, |ui| {
                        ui.horizontal(|ui| {
                            ui.radio_value(&mut mode, DisplayMode::Original, "手机原样");
                            ui.radio_value(
                                &mut mode,
                                DisplayMode::Standard,
                                "标准 2400×1080",
                            );
                            ui.radio_value(&mut mode, DisplayMode::Fast, "快速 1600×720");
                        });
                    });

                    if mode != state.display_mode {
                        state.display_mode = mode;
                        if !serial.is_empty() {
                            state.wifi_request = Some(match mode {
                                DisplayMode::Original => {
                                    WifiRequest::ResetDisplay { serial: serial.clone() }
                                }
                                DisplayMode::Standard => WifiRequest::SetDisplay {
                                    serial: serial.clone(),
                                    fast: false,
                                },
                                DisplayMode::Fast => WifiRequest::SetDisplay {
                                    serial: serial.clone(),
                                    fast: true,
                                },
                            });
                        }
                    }

                    ui.horizontal(|ui| {
                        if ui
                            .add_enabled(enabled, egui::Button::new("恢复原显示"))
                            .clicked()
                        {
                            state.display_mode = DisplayMode::Original;
                            state.wifi_request =
                                Some(WifiRequest::ResetDisplay { serial });
                        }

                        ui.label(
                            egui::RichText::new(
                                "快速模式截图约减半、锁屏保持正常；断线用 tools/restore_display.py 恢复",
                            )
                            .weak()
                            .small(),
                        );
                    });
                });
        }

    });
}

/// 任务配置（右上那块）
fn draw_task_config(ui: &mut egui::Ui, state: &mut AppState) {
    ui.group(|ui| {
        ui.strong("任务配置");

        ui.horizontal(|ui| {
            ui.radio_value(&mut state.run_mode, RunMode::SingleMap, "单地图");
            ui.radio_value(&mut state.run_mode, RunMode::MultiMap, "多地图");
        });

        // 单地图才要在这里挑地图和填局数；
        // 多地图用的是下面"多地图配置"里那张清单。
        if state.run_mode == RunMode::SingleMap {
            ui.horizontal(|ui| {
                ui.label("地图:");
                let selected = state.selected_map.clone();
                let maps = state.available_maps.clone();
                egui::ComboBox::from_id_salt("map_select")
                    .selected_text(selected)
                    .show_ui(ui, |ui| {
                        for map in maps {
                            ui.selectable_value(&mut state.selected_map, map.clone(), map);
                        }
                    });
            });

            ui.horizontal(|ui| {
                ui.label("执行局数:");
                ui.add(egui::DragValue::new(&mut state.repeat_count).range(1..=9999));
                ui.label("局");
            });
        }

        ui.horizontal(|ui| {
            ui.label("失败策略:");
            ui.radio_value(&mut state.failure_strategy, FailureStrategy::Continue, "继续");
            ui.radio_value(&mut state.failure_strategy, FailureStrategy::Stop, "停止");
            ui.radio_value(&mut state.failure_strategy, FailureStrategy::Retry, "重试");
        });

        if state.failure_strategy == FailureStrategy::Retry {
            ui.label(
                egui::RichText::new("重试：同一局最多自动重跑 2 次")
                    .weak()
                    .small(),
            );
        }
    });
}

/// 拟人化设置（整行那块）
///
/// 七个开关排成两行——第一行三个、第二行四个。排成一列要占七行，
/// 540 高的窗口根本放不下，按钮就被挤到屏幕外面去了。
///
/// 多出来的那个（"鼠标过冲回拉"）塞在第二行：第二行三个开关的字都短，
/// 一排四个也放得下；塞第一行的话"贝塞尔曲线移动"那格就挤了。
fn draw_human_like_config(ui: &mut egui::Ui, state: &mut AppState) {
    ui.group(|ui| {
        ui.strong("安放速度");
        ui.label(
            egui::RichText::new("管安放、升级、拆除之间的停顿；运行中改动下一局生效")
                .weak()
                .small(),
        );
        ui.horizontal(|ui| {
            ui.label("安放建筑速度:");
            ui.add(
                egui::Slider::new(&mut state.place_speed, 0.2..=3.0)
                    .fixed_decimals(2)
                    .suffix("x"),
            );
            ui.label(format!("等待时间 × {:.0}%", 100.0 / state.place_speed));
        });
    });
}

/// 多地图配置（整行，只有多地图模式才出现）
///
/// 上面一行是"加地图、改局数、要不要打乱"的工具条，
/// 下面一行并排两块：左边是地图清单（可以改局数、删掉），右边是执行顺序。
/// 两个清单各自有固定的高度、自己在里面滚动，所以地图加到十张八张，
/// 这一块的整体高度也不会变，按钮不会被顶出去。
fn draw_multi_map_config(ui: &mut egui::Ui, state: &mut AppState) {
    ui.group(|ui| {
        ui.strong("多地图配置");

        ui.horizontal(|ui| {
            let maps = state.available_maps.clone();
            egui::ComboBox::from_id_salt("add_map")
                .selected_text("＋ 添加地图")
                .show_ui(ui, |ui| {
                    for map in maps {
                        if ui.selectable_label(false, &map).clicked() {
                            state.multi_maps.push((map, 5));
                        }
                    }
                });

            let planned: u32 = state.multi_maps.iter().map(|(_, c)| *c).sum();
            ui.label(
                egui::RichText::new(format!(
                    "共 {} 张，合计 {} 局",
                    state.multi_maps.len(),
                    planned
                ))
                .weak()
                .small(),
            );

            ui.separator();
            ui.checkbox(&mut state.shuffle_maps, "打乱执行顺序");

            // 只有开着打乱、且没在跑的时候，才需要"再洗一次"
            if state.shuffle_maps && !state.is_running && ui.button("🎲 重新打乱").clicked() {
                state.reroll_plan();
                state.add_log("已重新打乱执行顺序".to_string());
            }
        });

        ui.columns(2, |cols| {
            draw_map_list(&mut cols[0], &mut state.multi_maps);
            draw_plan_order(
                &mut cols[1],
                &state.plan_preview,
                state.current_game,
                state.is_running,
            );
        });
    });
}

/// 画出"地图清单"（左边那块，可以改局数、点 × 删掉）
fn draw_map_list(ui: &mut egui::Ui, maps: &mut Vec<(String, u32)>) {
    ui.label(egui::RichText::new("地图清单").weak().small());

    let mut remove_index = None;

    egui::ScrollArea::vertical()
        .id_salt("multi_map_list")
        .max_height(SMALL_LIST_H)
        .auto_shrink([false, true])
        .show(ui, |ui| {
            for (i, (map, count)) in maps.iter_mut().enumerate() {
                ui.horizontal(|ui| {
                    ui.label(format!("{}.", i + 1));
                    ui.label(crate::automation::strip_map_label(map));
                    ui.add(egui::DragValue::new(count).range(1..=100));
                    ui.label("局");
                    if ui.button("×").clicked() {
                        remove_index = Some(i);
                    }
                });
            }
        });

    if let Some(index) = remove_index {
        maps.remove(index);
    }
}

/// 画出"执行顺序"列表（右边那块，多地图模式下才出现）
///
/// 这是"开跑前先看顺序"这个需求的主角：点开始之前，用户就能在这里
/// 看到每一局是哪张图、是这张图的第几局；跑起来之后，
/// 已经打完的会打勾 ✓、正在跑的标个绿箭头 ▶，一眼看出进行到哪了。
fn draw_plan_order(
    ui: &mut egui::Ui,
    plan: &[PlannedGame],
    current_game: u32,
    is_running: bool,
) {
    ui.label(
        egui::RichText::new(format!(
            "执行顺序（{}局{}）",
            plan.len(),
            if is_running { "，进行中" } else { "" }
        ))
        .weak()
        .small(),
    );

    if plan.is_empty() {
        ui.label(egui::RichText::new("还没添加地图").weak().small());
        return;
    }

    egui::ScrollArea::vertical()
        .id_salt("plan_order_list")
        .max_height(SMALL_LIST_H)
        .auto_shrink([false, true])
        .show(ui, |ui| {
            for (i, item) in plan.iter().enumerate() {
                let seq = i as u32 + 1;

                // 跑起来之后，已完成的打勾、正在跑的标箭头、还没到的标圆点
                let (mark, color) = if !is_running {
                    ("·", egui::Color32::GRAY)
                } else if seq < current_game {
                    ("✓", egui::Color32::GRAY)
                } else if seq == current_game {
                    ("▶", egui::Color32::from_rgb(60, 180, 60))
                } else {
                    ("·", egui::Color32::from_gray(120))
                };

                // 同一张图会连着出现好几局，所以标成"第2/4局"，
                // 一眼知道这张图总共要打几遍、现在这是第几遍
                let total_of_this_map = plan
                    .iter()
                    .filter(|g| g.map_label == item.map_label)
                    .count();

                ui.label(
                    egui::RichText::new(format!(
                        "{} {:>2}. {} 第{}/{}局",
                        mark, seq, item.map_label, item.game_index, total_of_this_map
                    ))
                    .color(color),
                );
            }
        });
}

// ============================================================
// 单元测试
// ============================================================
#[cfg(test)]
mod tests {
    use super::*;

    /// 造一个"多地图 + 三张图"的界面状态
    ///
    /// 故意凑到 9 局：局数越多，排列组合越多，
    /// "顺序没变"的测试才不会被巧合蒙混过关。
    fn multi_map_state() -> AppState {
        let mut state = AppState::new();
        state.run_mode = RunMode::MultiMap;
        state.shuffle_maps = true;
        state.multi_maps = vec![
            ("空间站.json".to_string(), 2),
            ("失落游轮.json".to_string(), 3),
            ("联盟大厦.json".to_string(), 4),
        ];
        state
    }

    /// 取当前预览里的 (地图, 局号) 清单
    fn preview_tuples(state: &AppState) -> Vec<(String, u32)> {
        state
            .plan_preview
            .iter()
            .map(|g| (g.map_label.clone(), g.game_index))
            .collect()
    }

    /// 预览顺序必须稳定：设置没动，反复刷新界面不能把顺序洗来洗去
    ///
    /// 如果这条坏了，用户会看到顺序每秒钟变一次，根本没法看。
    #[test]
    fn test_plan_preview_is_stable() {
        let mut state = multi_map_state();

        state.refresh_plan_if_needed();
        let first = preview_tuples(&state);
        assert_eq!(first.len(), 9, "三张图共 2+3+4=9 局");

        // 模拟界面连续刷新好几帧
        state.refresh_plan_if_needed();
        state.refresh_plan_if_needed();
        state.refresh_plan_if_needed();

        assert_eq!(first, preview_tuples(&state), "设置没变，顺序就不该变");
    }

    /// 改地图清单之后，预览要跟着重算（不然看到的是过时的计划）
    #[test]
    fn test_plan_preview_follows_map_list() {
        let mut state = multi_map_state();
        state.refresh_plan_if_needed();
        assert_eq!(state.plan_preview.len(), 9);

        // 再加一张图、3 局
        state.multi_maps.push(("银河战舰.json".to_string(), 3));
        state.refresh_plan_if_needed();

        assert_eq!(state.plan_preview.len(), 12);
    }

    /// "重新打乱"只换顺序，一局都不能丢
    #[test]
    fn test_reroll_keeps_all_games() {
        let mut state = multi_map_state();
        state.refresh_plan_if_needed();

        let mut before = preview_tuples(&state);
        state.reroll_plan();
        let mut after = preview_tuples(&state);

        before.sort();
        after.sort();
        assert_eq!(before, after, "重新打乱后局数组合必须一模一样");

        // 打乱后指纹要同步，否则下一帧会被误判成"原料变了"又洗一次
        let snapshot = preview_tuples(&state);
        state.refresh_plan_if_needed();
        assert_eq!(snapshot, preview_tuples(&state), "重洗之后不该自己再洗一遍");
    }

    /// 跑起来之后预览要"冻住"
    ///
    /// 正在执行的就是手上这份计划，中途改地图清单不能让界面显示对不上。
    #[test]
    fn test_plan_preview_frozen_while_running() {
        let mut state = multi_map_state();
        state.refresh_plan_if_needed();
        let frozen = preview_tuples(&state);

        state.is_running = true;
        state.multi_maps.push(("银河战舰.json".to_string(), 3));
        state.refresh_plan_if_needed();

        assert_eq!(frozen, preview_tuples(&state), "运行中预览不该重算");
        assert_eq!(state.plan_preview.len(), 9);
    }

    /// 单地图模式不需要顺序列表
    #[test]
    fn test_no_preview_in_single_map_mode() {
        let mut state = multi_map_state();
        state.refresh_plan_if_needed();
        assert!(!state.plan_preview.is_empty());

        state.run_mode = RunMode::SingleMap;
        state.refresh_plan_if_needed();

        assert!(state.plan_preview.is_empty());
    }

    /// 点"开始"交给自动化的，必须就是界面上显示的那份顺序
    ///
    /// 这是整个改动最核心的一条：菜单上写什么，端上来的就是什么。
    #[test]
    fn test_build_params_uses_preview_order() {
        let mut state = multi_map_state();
        state.refresh_plan_if_needed();

        // 手动把预览改成一份"刻意反常"的顺序（蔷薇的第 3 局排最前）
        state.plan_preview = vec![
            PlannedGame {
                config_path: "config/mobile/map/失落游轮.json".to_string(),
                game_index: 3,
                map_label: "失落游轮".to_string(),
            },
            PlannedGame {
                config_path: "config/mobile/map/空间站.json".to_string(),
                game_index: 1,
                map_label: "空间站".to_string(),
            },
        ];

        let params = state.build_params().expect("多地图配置齐全，应该能组装成功");

        assert_eq!(params.total_games(), 2);
        assert_eq!(params.game_plan[0].map_label, "失落游轮");
        assert_eq!(params.game_plan[0].game_index, 3);
        assert_eq!(params.game_plan[1].map_label, "空间站");
    }

    /// 真正把"执行顺序"这段界面代码画一遍，确认不会崩
    ///
    /// egui 可以脱开窗口运行：给它一块空白画布让它画，画完就丢。
    /// 这样界面代码里的"运行时炸弹"（比如控件编号撞车）在测试里就能发现，
    /// 不用等人工点开界面才暴露。
    #[test]
    fn test_draw_plan_order_renders() {
        let mut state = multi_map_state();
        state.refresh_plan_if_needed();

        let ctx = egui::Context::default();

        // 空闲状态：全部标圆点
        draw_two_frames(&ctx, &state);

        // 运行中：前面的打勾、第 5 局标箭头、后面的标圆点
        state.is_running = true;
        state.current_game = 5;
        draw_two_frames(&ctx, &state);

        // 只剩最后一局：箭头应该落在末尾，不能越界
        state.current_game = 9;
        draw_two_frames(&ctx, &state);
    }

    // ------------------------------------------------------------
    // 按钮下面那行"本图所需陷阱"
    // ------------------------------------------------------------

    /// 一张图要用哪些陷阱：顶层 `traps` 和波次里的 `select_traps` 都要算上
    ///
    /// 只取其中一个来源都会漏：前者是开局第一次进商城选的，
    /// 后者是打到中途清空重选时才用到的，缺了任何一边提示都不全。
    #[test]
    fn test_map_traps_covers_both_sources() {
        let text = r#"{
            "map_name": "测试图",
            "traps": [
                {"name": "净水大炮", "category": "地面"},
                {"name": "激光箭", "category": "屋顶"}
            ],
            "waves": [
                {"wave": 1, "traps": []},
                {"wave": 2, "select_traps": [{"name": "天启陷阱", "category": "地面"}]},
                {"wave": 3, "select_traps": [{"name": "防空导弹", "category": "地面"}]}
            ]
        }"#;

        let names = parse_map_traps(text);

        for wanted in ["净水大炮", "激光箭", "天启陷阱", "防空导弹"] {
            assert!(
                names.contains(&wanted.to_string()),
                "「{}」没被收进来，实际收到的是 {:?}",
                wanted,
                names
            );
        }
    }

    /// 第九波左右方案里的 select_traps 也要出现在「本图所需陷阱」里
    #[test]
    fn test_map_traps_include_boss_side_variants() {
        let text = r#"{
            "map_name": "蔷薇庄园",
            "traps": [
                {"name": "净水大炮", "category": "地面"}
            ],
            "waves": [
                {"wave": 8, "select_traps": [{"name": "自修复基地", "category": "地面"}]},
                {"wave": 9, "variants": {
                    "left": {"select_traps": [{"name": "天启陷阱", "category": "地面"}]},
                    "right": {"select_traps": [{"name": "天网陷阱", "category": "墙壁"}]}
                }}
            ]
        }"#;

        let names = parse_map_traps(text);
        for wanted in ["净水大炮", "自修复基地", "天启陷阱", "天网陷阱"] {
            assert!(
                names.contains(&wanted.to_string()),
                "「{}」没被收进来，实际收到的是 {:?}",
                wanted,
                names
            );
        }
    }

    /// 同一张陷阱在顶层和波次里都出现时，名单里只能有一个
    #[test]
    fn test_map_traps_are_deduplicated() {
        let text = r#"{
            "traps": [
                {"name": "自修复磁暴塔", "category": "地面"},
                {"name": "净水大炮", "category": "地面"}
            ],
            "waves": [
                {"wave": 1, "select_traps": [{"name": "自修复磁暴塔", "category": "地面"}]},
                {"wave": 2, "select_traps": [{"name": "自修复磁暴塔", "category": "地面"}]}
            ]
        }"#;

        let names = parse_map_traps(text);

        assert_eq!(
            names,
            vec!["自修复磁暴塔".to_string(), "净水大炮".to_string()],
            "同一张陷阱重复出现时只该留一个，而且保持出场顺序"
        );
    }

    /// 配置缺字段、格式坏掉都不该炸：这是给用户看的一行提示，不是跑任务
    #[test]
    fn test_map_traps_survive_broken_config() {
        assert!(parse_map_traps("").is_empty());
        assert!(parse_map_traps("{ not json").is_empty());
        assert!(parse_map_traps(r#"{"map_name": "没有陷阱字段"}"#).is_empty());
        // 有 waves 但这一波没有 select_traps
        assert!(parse_map_traps(r#"{"waves": [{"wave": 1}]}"#).is_empty());
        // 名字不是字符串的，跳过就好
        assert!(parse_map_traps(r#"{"traps": [{"name": 3}, {"no_name": 1}]}"#).is_empty());
    }

    /// 多张图的陷阱合成一行：重的只写一遍
    ///
    /// 拿仓库里真实存在的地图来测——这正是用户会在界面上看到的名单。
    #[test]
    fn test_trap_hint_over_all_real_maps_has_no_duplicates() {
        let files = AppState::new().available_maps;
        assert!(
            files.len() > 1,
            "config/mobile/map 里至少要有两张图才测得出合并逻辑"
        );

        let hint = union_map_traps(&files);
        assert!(!hint.is_empty(), "真图的陷阱名单不该是空的");

        let names: Vec<&str> = hint.split('、').collect();
        for (i, name) in names.iter().enumerate() {
            assert!(
                !names[..i].contains(name),
                "陷阱「{}」在提示里出现了不止一次：{}",
                name,
                hint
            );
        }
    }

    /// 每张真图都能读出一份非空的陷阱名单
    ///
    /// 哪张图的配置改了字段名，这里会第一个红，而不是等用户在界面上发现提示是空的。
    #[test]
    fn test_every_real_map_yields_traps() {
        for file in AppState::new().available_maps {
            let names = read_map_traps(&file);
            assert!(!names.is_empty(), "{} 没读出任何陷阱", file);
        }
    }

    /// 连画两帧（有些问题第二帧才暴露）
    fn draw_two_frames(ctx: &egui::Context, state: &AppState) {
        for _ in 0..2 {
            let _ = ctx.run(egui::RawInput::default(), |ctx| {
                egui::CentralPanel::default().show(ctx, |ui| {
                    draw_plan_order(
                        ui,
                        &state.plan_preview,
                        state.current_game,
                        state.is_running,
                    );
                });
            });
        }
    }

    /// 多地图模式下没加地图，应该给出能看懂的提示而不是直接开跑
    #[test]
    fn test_build_params_rejects_empty_multi_map() {
        let mut state = AppState::new();
        state.run_mode = RunMode::MultiMap;
        state.multi_maps.clear();

        assert!(state.build_params().is_err());
    }

    // ------------------------------------------------------------
    // 窗口大小：700×540 一屏能不能放得下
    // ------------------------------------------------------------

    /// 把所有常见情况都用 700×540 画一遍，确认配置区不用滚动
    ///
    /// 窗口锁死成 700×540 之后，"放不下"就意味着按钮被挤到看不见的地方，
    /// 而用户还没法把窗口拉大——所以这件事必须由测试来盯，
    /// 不能靠"我这儿看着还行"。以后谁往界面上加控件，加多了这条会当场红。
    #[test]
    fn test_config_area_fits_without_scrolling() {
        // 窗口尺寸就是这两条数字。改了它们，等于重新排版，
        // 所以这里先把它钉住：改了这句就会失败，提醒你重新确认一遍。
        assert_eq!((WINDOW_W, WINDOW_H), (700.0, 540.0), "窗口尺寸变了，请重新确认排版");

        // 单地图（默认设置）
        check_fits("单地图", AppState::new());

        // 选中一台 Wi-Fi 设备
        let mut state = AppState::new();
        state.device_id = "192.168.1.5:5555".to_string();
        check_fits("单地图+Wi-Fi设备", state);

        // 单地图 + 重试策略（多一行小字说明）
        let mut state = AppState::new();
        state.failure_strategy = FailureStrategy::Retry;
        check_fits("单地图+重试", state);

        // 多地图（3 张图共 9 局）
        check_fits("多地图", multi_map_state());

        // 多地图 + 仓库里全部真图：按钮下面那行陷阱提示是所有图加起来的长名单
        let mut state = AppState::new();
        state.run_mode = RunMode::MultiMap;
        state.multi_maps = state
            .available_maps
            .iter()
            .map(|m| (m.clone(), 1))
            .collect();
        state.refresh_trap_hint_if_needed();
        assert!(
            !state.trap_hint.is_empty(),
            "真图的陷阱名单不该是空的，否则下面这条测的不是真实情况"
        );
        check_fits("多地图+全部真图", state);

        // 提示再长也不能把按钮顶出去
        let mut state = AppState::new();
        state.trap_hint = "陷阱名".repeat(200);
        state.trap_hint_key = state.selected_map.clone();
        check_fits("单地图+超长陷阱提示", state);

        let mut state = multi_map_state();
        state.trap_hint = "陷阱名".repeat(200);
        state.trap_hint_key = state
            .multi_maps
            .iter()
            .map(|(m, _)| m.clone())
            .collect::<Vec<_>>()
            .join("|");
        check_fits("多地图+超长陷阱提示", state);

        // 多地图加到 8 张图：清单再长也只在自己那一小块里滚动
        let mut state = multi_map_state();
        for i in 0..5 {
            state.multi_maps.push((format!("测试地图{}.json", i), 3));
        }
        check_fits("多地图+8张图", state);

        // 运行中：状态栏会多出"第 x/y 局""下一局"两个字段
        let mut state = multi_map_state();
        state.refresh_plan_if_needed();
        state.is_running = true;
        state.current_game = 3;
        state.current_map = "失落游轮".to_string();
        check_fits("多地图+运行中", state);
    }

    /// 画一遍并检查：配置区放得下吗
    fn check_fits(label: &str, state: AppState) {
        let fit = render_whole_ui(state);
        assert!(
            !fit.needs_scrolling(),
            "[{}] 配置区一屏放不下，用户得滚动才能看全：内容高 {:.0}，可用高 {:.0}",
            label,
            fit.content_height,
            fit.available_height
        );
        assert!(
            !fit.overflows_horizontally(),
            "[{}] 有东西横着顶出窗口，右边会被裁掉：内容宽 {:.0}，可用宽 {:.0}",
            label,
            fit.content_width,
            fit.available_width
        );
    }

    // ------------------------------------------------------------
    // 全局停止快捷键
    // ------------------------------------------------------------

    /// 按下全局停止键之后，必须和点"■ 停止"按钮一个效果
    ///
    /// 这是"紧急停止真的管用"的核心逻辑，所以单独盯一条。
    /// 真正"有没有按键"那一步依赖系统接口，测试里造不出来，
    /// 由 `hotkey::EdgeDetector` 的测试来盯。
    #[test]
    fn test_stop_hotkey_matches_stop_button() {
        // 停止/暂停/待命 都是全局开关，先排队，别和别的测试抢
        let _guard = run_cfg::lock_test_guard();

        let state = Arc::new(Mutex::new(multi_map_state()));

        // 1. 没在跑的时候按：不该有任何动静
        run_cfg::reset_control();
        run_cfg::set_hotkey_armed(false);
        handle_stop_hotkey(&state);

        assert!(!run_cfg::is_stop_requested(), "空闲时按键不该请求停止");
        assert!(
            !state.lock().unwrap().is_stopping,
            "空闲时按键不该改界面状态"
        );

        // 2. 跑起来了：按一下必须停，而且顺带解除暂停
        run_cfg::reset_control();
        run_cfg::set_hotkey_armed(true);
        {
            let mut s = state.lock().unwrap();
            s.is_running = true;
            s.is_paused = true;
        }

        handle_stop_hotkey(&state);

        assert!(run_cfg::is_stop_requested(), "运行中按键必须请求停止");
        {
            let s = state.lock().unwrap();
            assert!(s.is_stopping, "界面上要显示成停止中");
            assert!(!s.is_paused, "停止优先于暂停，应该顺带解除暂停");
        }

        // 收尾：全局开关还给别人一个干净的状态
        run_cfg::set_hotkey_armed(false);
        run_cfg::reset_control();
    }

    /// 把整套界面真画一遍（脱开窗口，用一块 700×540 的假画布）
    ///
    /// 连画两帧：有些毛病第一帧看不出来，第二帧才暴露。
    fn render_whole_ui(state: AppState) -> ConfigAreaFit {
        let shared = Arc::new(Mutex::new(state));
        let app = App::new(shared.clone());
        let ctx = egui::Context::default();

        let mut last = None;

        for _ in 0..2 {
            let mut raw = egui::RawInput::default();
            // 告诉 egui"窗口就这么大"。不设置的话它默认给一块
            // 10000×10000 的画布，量出来的高矮毫无意义。
            raw.screen_rect = Some(egui::Rect::from_min_size(
                egui::Pos2::ZERO,
                egui::vec2(WINDOW_W, WINDOW_H),
            ));

            let _ = ctx.run(raw, |ctx| {
                let mut guard = shared.lock().unwrap();
                last = Some(app.draw_ui(ctx, &mut guard));
            });
        }

        last.unwrap()
    }
}
