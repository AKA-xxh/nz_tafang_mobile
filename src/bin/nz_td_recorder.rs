//! 地图坐标录制器（手游）
//!
//! 和主程序共用 ADB、截图、坐标换算和配置校验，但单独一个 exe。
//! 目标是把“录一波又一波、回车敲到吐、录完再拆 JSON”变成：
//! 打开已有地图 → 点波次 → 在画面上点/拖 → 保存。
//!
//! 第一版只做安放坐标和滚动，其余字段提供 JSON 源码面板兜底。

#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{channel, Receiver, TryRecvError};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};

use eframe::egui;
use image::RgbaImage;
use nz_td_mobile::capture::frame_source::FrameSource;
use nz_td_mobile::capture::screen_capture::ScreenCapture;
use nz_td_mobile::core::mobile::config::MobileMapConfig;
use nz_td_mobile::core::mobile::deploy::{drag_map_once, scroll_delta};
use nz_td_mobile::input::adb::AdbInput;
use nz_td_mobile::input::adb_devices;
use serde_json::{json, Value};

const CLIENT_W: u32 = 1904;
const CLIENT_H: u32 = 857;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum EditTarget {
    Buildings,
    DeployLoop,
    Dismantles,
}

impl EditTarget {
    fn name(self) -> &'static str {
        match self {
            EditTarget::Buildings => "安放点",
            EditTarget::DeployLoop => "后期补建点",
            EditTarget::Dismantles => "拆除点",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Side {
    Left,
    Right,
}

impl Side {
    fn key(self) -> &'static str {
        match self {
            Side::Left => "left",
            Side::Right => "right",
        }
    }
    fn name(self) -> &'static str {
        match self {
            Side::Left => "左侧",
            Side::Right => "右侧",
        }
    }
}

/// 后台抓图线程：主线程只拿最新一帧，不阻塞界面
struct PreviewWorker {
    latest: Arc<Mutex<Option<(u64, Arc<RgbaImage>)>>>,
    last_error: Arc<Mutex<Option<String>>>,
    request: Arc<AtomicBool>,
    stop: Arc<AtomicBool>,
}

impl PreviewWorker {
    fn start(frames: Arc<FrameSource>) -> Self {
        let latest = Arc::new(Mutex::new(None));
        let last_error = Arc::new(Mutex::new(None));
        let request = Arc::new(AtomicBool::new(true));
        let stop = Arc::new(AtomicBool::new(false));

        let latest_for_thread = latest.clone();
        let error_for_thread = last_error.clone();
        let request_for_thread = request.clone();
        let stop_for_thread = stop.clone();

        thread::Builder::new()
            .name("recorder-preview".to_string())
            .spawn(move || {
                let capture = ScreenCapture::from_frame_source(frames, CLIENT_W as i32, CLIENT_H as i32);
                let mut seq = 0u64;
                let mut last = Instant::now() - Duration::from_secs(10);
                while !stop_for_thread.load(Ordering::Relaxed) {
                    let forced = request_for_thread.swap(false, Ordering::Relaxed);
                    let idle = last.elapsed() >= Duration::from_millis(700);
                    if forced || idle {
                        match capture.capture_full_client() {
                            Ok(image) => {
                                seq += 1;
                                *latest_for_thread.lock().unwrap_or_else(|e| e.into_inner()) =
                                    Some((seq, Arc::new(image)));
                                *error_for_thread.lock().unwrap_or_else(|e| e.into_inner()) = None;
                            }
                            Err(e) => {
                                *error_for_thread.lock().unwrap_or_else(|e| e.into_inner()) =
                                    Some(e.to_string());
                            }
                        }
                        last = Instant::now();
                    }
                    thread::sleep(Duration::from_millis(40));
                }
            })
            .ok();

        Self {
            latest,
            last_error,
            request,
            stop,
        }
    }

    fn request_refresh(&self) {
        self.request.store(true, Ordering::Relaxed);
    }

    fn latest_if_new(&self, last_seq: u64) -> Option<(u64, Arc<RgbaImage>)> {
        let guard = self.latest.lock().unwrap_or_else(|e| e.into_inner());
        match guard.as_ref() {
            Some((seq, image)) if *seq != last_seq => Some((*seq, image.clone())),
            _ => None,
        }
    }

    fn error(&self) -> Option<String> {
        self.last_error
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone()
    }
}

impl Drop for PreviewWorker {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
    }
}

/// 当前选中点的只读快照，给右侧属性面板用
#[derive(Clone, Debug)]
struct PointView {
    index: usize,
    slot: u32,
    x: i32,
    y: i32,
    double_click: bool,
    finish: bool,
    delay: Option<u64>,
    note: Option<String>,
    scrolls: Value,
}

#[derive(Clone, Debug)]
struct TrapRow {
    slot: u32,
    name: String,
    category: String,
}

impl Default for TrapRow {
    fn default() -> Self {
        Self {
            slot: 1,
            name: String::new(),
            category: "地面".to_string(),
        }
    }
}

#[derive(Clone, Debug)]
struct UpgradeRow {
    slot: u32,
    times: u32,
}

impl Default for UpgradeRow {
    fn default() -> Self {
        Self { slot: 1, times: 1 }
    }
}

#[derive(Clone, Debug, Default)]
struct WaveForm {
    switch_level: u32,
    entrance_enabled: bool,
    entrance_x: i32,
    entrance_y: i32,
    clear_all: bool,
    clear_traps: [bool; 4],
    select_traps: Vec<TrapRow>,
    upgrades: Vec<UpgradeRow>,
    skip_boss_set: bool,
    skip_boss: bool,
    deploy_enabled: bool,
    deploy_interval: u32,
    check_interval: u32,
}

#[derive(Clone, Debug, Default)]
struct MapInfoForm {
    map_name: String,
    difficulty: String,
    boss_name: String,
    final_wave: u32,
    level: u32,
    repeat_count: u32,
    on_failure: String,
    traps: Vec<TrapRow>,
}

struct RecorderApp {
    serial: String,
    devices: Vec<adb_devices::AdbDevice>,
    adb: Option<Arc<AdbInput>>,
    preview: Option<PreviewWorker>,
    connecting: bool,
    connect_rx: Option<Receiver<Result<AdbInput, String>>>,
    busy: bool,
    action_rx: Option<Receiver<(String, Result<(), String>)>>,
    preview_seq: u64,
    texture: Option<egui::TextureHandle>,
    preview_error: Option<String>,

    map_dir: String,
    map_files: Vec<String>,
    selected_file: String,
    map_path: Option<PathBuf>,
    map: Value,
    current_wave: u32,
    side: Side,
    target: EditTarget,
    selected: Option<usize>,
    slot: u32,
    pending_scrolls: Vec<Value>,
    scroll_offset: i32,
    undo_stack: Vec<Value>,
    redo_stack: Vec<Value>,
    json_text: String,
    status: String,

    map_info_open: bool,
    map_info: MapInfoForm,
    wave_form_open: bool,
    wave_form: WaveForm,
    wave_form_key: Option<(u32, Side)>,
    new_dialog: bool,
    new_file: String,
    new_name: String,
    new_final_wave: u32,
    new_overwrite: bool,
}

impl RecorderApp {
    fn new() -> Self {
        let map_dir = nz_td_mobile::automation::map_dir().to_string();
        let map_files = scan_maps(&map_dir);
        let selected_file = map_files.first().cloned().unwrap_or_default();

        let mut app = Self {
            serial: String::new(),
            devices: Vec::new(),
            adb: None,
            preview: None,
            connecting: false,
            connect_rx: None,
            busy: false,
            action_rx: None,
            preview_seq: 0,
            texture: None,
            preview_error: None,

            map_dir,
            map_files,
            selected_file,
            map_path: None,
            map: json!({
                "map_name": "新地图",
                "difficulty": "炼狱",
                "final_wave": 9,
                "traps": [],
                "waves": []
            }),
            current_wave: 1,
            side: Side::Left,
            target: EditTarget::Buildings,
            selected: None,
            slot: 1,
            pending_scrolls: Vec::new(),
            scroll_offset: 0,
            undo_stack: Vec::new(),
            redo_stack: Vec::new(),
            json_text: String::new(),
            status: "先连接手机，再打开地图".to_string(),

            map_info_open: false,
            map_info: MapInfoForm::default(),
            wave_form_open: false,
            wave_form: WaveForm::default(),
            wave_form_key: None,
            new_dialog: false,
            new_file: "新地图.json".to_string(),
            new_name: "新地图".to_string(),
            new_final_wave: 9,
            new_overwrite: false,
        };
        app.refresh_devices();
        if !app.selected_file.is_empty() {
            app.load_map();
        }
        app.refresh_json_text();
        app
    }

    fn refresh_maps(&mut self) {
        self.map_files = scan_maps(&self.map_dir);
        if !self.map_files.iter().any(|f| f == &self.selected_file) {
            self.selected_file = self.map_files.first().cloned().unwrap_or_default();
        }
    }

    fn refresh_devices(&mut self) {
        match adb_devices::list_devices() {
            Ok(devices) => {
                self.devices = devices.into_iter().filter(|d| d.online()).collect();
                if self.serial.is_empty() {
                    if let Some(first) = self.devices.first() {
                        self.serial = first.serial.clone();
                    }
                }
            }
            Err(e) => self.status = format!("读取设备列表失败: {}", e),
        }
    }

    fn connect(&mut self) {
        if self.connecting || self.adb.is_some() {
            return;
        }
        if self.serial.trim().is_empty() {
            self.status = "设备号是空的".to_string();
            return;
        }

        self.connecting = true;
        self.status = "正在连接 ADB 控制通道...".to_string();
        let serial = self.serial.trim().to_string();
        let (tx, rx) = channel();
        self.connect_rx = Some(rx);
        thread::spawn(move || {
            let result = AdbInput::connect(&serial, CLIENT_W as i32, CLIENT_H as i32, 100)
                .map_err(|e| e.to_string());
            let _ = tx.send(result);
        });
    }

    fn poll_connect(&mut self) {
        let Some(rx) = &self.connect_rx else {
            return;
        };
        match rx.try_recv() {
            Ok(Ok(adb)) => {
                let frames = adb.frame_source();
                self.adb = Some(Arc::new(adb));
                self.preview = Some(PreviewWorker::start(frames));
                self.preview_seq = 0;
                self.texture = None;
                self.connecting = false;
                self.connect_rx = None;
                self.status = "已连接".to_string();
            }
            Ok(Err(e)) => {
                self.connecting = false;
                self.connect_rx = None;
                self.status = format!("连接失败: {}", e);
            }
            Err(TryRecvError::Empty) => {}
            Err(TryRecvError::Disconnected) => {
                self.connecting = false;
                self.connect_rx = None;
                self.status = "连接线程异常退出".to_string();
            }
        }
    }

    fn disconnect(&mut self) {
        if self.busy {
            self.status = "正在发送操作，等它结束再断开".to_string();
            return;
        }
        self.adb = None;
        self.preview = None;
        self.texture = None;
        self.preview_error = None;
        self.status = "已断开".to_string();
    }

    fn poll_action(&mut self) {
        let Some(rx) = &self.action_rx else {
            return;
        };
        match rx.try_recv() {
            Ok((direction, result)) => {
                self.busy = false;
                self.action_rx = None;
                match result {
                    Ok(()) => {
                        self.pending_scrolls
                            .push(json!({"direction": direction, "times": 1}));
                        if let Some(delta) = scroll_delta(&direction) {
                            self.scroll_offset += delta;
                        }
                        if let Some(preview) = &self.preview {
                            preview.request_refresh();
                        }
                        self.status = format!("已滚动：{}", direction);
                    }
                    Err(e) => self.status = format!("滚动失败: {}", e),
                }
            }
            Err(TryRecvError::Empty) => {}
            Err(TryRecvError::Disconnected) => {
                self.busy = false;
                self.action_rx = None;
                self.status = "滚动线程异常退出".to_string();
            }
        }
    }

    fn scroll(&mut self, direction: &str) {
        if self.busy {
            return;
        }
        let Some(adb) = &self.adb else {
            self.status = "还没连接手机".to_string();
            return;
        };
        let adb = adb.clone();
        let direction = direction.to_string();
        let (tx, rx) = channel();
        self.action_rx = Some(rx);
        self.busy = true;
        self.status = format!("滚动中：{}", direction);
        thread::spawn(move || {
            let result = drag_map_once(adb.as_ref(), &direction).map_err(|e| e.to_string());
            let _ = tx.send((direction, result));
        });
    }

    fn poll_preview(&mut self, ctx: &egui::Context) {
        let Some(preview) = &self.preview else {
            return;
        };
        if let Some(err) = preview.error() {
            self.preview_error = Some(err);
        }
        if let Some((seq, image)) = preview.latest_if_new(self.preview_seq) {
            self.preview_seq = seq;
            let color = egui::ColorImage::from_rgba_unmultiplied(
                [image.width() as usize, image.height() as usize],
                image.as_raw(),
            );
            self.texture = Some(ctx.load_texture(
                format!("preview-{}", seq),
                color,
                egui::TextureOptions::LINEAR,
            ));
            self.preview_error = None;
        }
    }

    fn load_map(&mut self) {
        let name = self.selected_file.trim().to_string();
        if name.is_empty() {
            self.status = "先选一个地图文件".to_string();
            return;
        }
        let path = Path::new(&self.map_dir).join(&name);
        match std::fs::read_to_string(&path) {
            Ok(text) => match serde_json::from_str::<Value>(&text) {
                Ok(value) => {
                    self.map = value;
                    self.map_path = Some(path);
                    self.current_wave = 1;
                    self.side = Side::Left;
                    self.selected = None;
                    self.pending_scrolls.clear();
                    self.scroll_offset = 0;
                    self.undo_stack.clear();
                    self.redo_stack.clear();
                    self.wave_form_key = None;
                    self.refresh_json_text();
                    self.status = format!("已打开 {}", name);
                }
                Err(e) => self.status = format!("地图 JSON 读不懂: {}", e),
            },
            Err(e) => self.status = format!("读不到 {}: {}", path.display(), e),
        }
    }

    fn save_map(&mut self) {
        let Some(path) = self.map_path.clone() else {
            self.status = "还没打开地图文件".to_string();
            return;
        };

        match save_map_file(&path, &self.map) {
            Ok(backup) => {
                self.refresh_json_text();
                self.refresh_maps();
                self.status = format!(
                    "已保存 {}（备份 {}）",
                    path.display(),
                    backup.display()
                );
            }
            Err(e) => self.status = format!("保存失败: {}", e),
        }
    }

    fn sync_map_info(&mut self) {
        self.map_info = MapInfoForm {
            map_name: self
                .map
                .get("map_name")
                .and_then(Value::as_str)
                .unwrap_or("新地图")
                .to_string(),
            difficulty: self
                .map
                .get("difficulty")
                .and_then(Value::as_str)
                .unwrap_or("炼狱")
                .to_string(),
            boss_name: self
                .map
                .get("boss_name")
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_string(),
            final_wave: self.final_wave(),
            level: self.map.get("level").and_then(Value::as_u64).unwrap_or(0) as u32,
            repeat_count: self
                .map
                .get("repeat_count")
                .and_then(Value::as_u64)
                .unwrap_or(1) as u32,
            on_failure: self
                .map
                .get("on_failure")
                .and_then(Value::as_str)
                .unwrap_or("continue")
                .to_string(),
            traps: self
                .map
                .get("traps")
                .and_then(Value::as_array)
                .map(|items| {
                    items
                        .iter()
                        .map(|item| TrapRow {
                            slot: item.get("slot").and_then(Value::as_u64).unwrap_or(1) as u32,
                            name: item
                                .get("name")
                                .and_then(Value::as_str)
                                .unwrap_or("")
                                .to_string(),
                            category: item
                                .get("category")
                                .and_then(Value::as_str)
                                .unwrap_or("地面")
                                .to_string(),
                        })
                        .collect()
                })
                .unwrap_or_default(),
        };
    }

    fn apply_map_info(&mut self) {
        let name = self.map_info.map_name.trim().to_string();
        if name.is_empty() {
            self.status = "地图名不能为空".to_string();
            return;
        }
        self.snapshot();
        if let Some(obj) = self.map.as_object_mut() {
            obj.insert("map_name".to_string(), json!(name));
            obj.insert("difficulty".to_string(), json!(self.map_info.difficulty));
            if self.map_info.boss_name.trim().is_empty() {
                obj.remove("boss_name");
            } else {
                obj.insert("boss_name".to_string(), json!(self.map_info.boss_name.trim()));
            }
            obj.insert("final_wave".to_string(), json!(self.map_info.final_wave.max(1)));
            obj.insert("level".to_string(), json!(self.map_info.level));
            obj.insert("repeat_count".to_string(), json!(self.map_info.repeat_count.max(1)));
            obj.insert("on_failure".to_string(), json!(self.map_info.on_failure));

            let traps: Vec<Value> = self
                .map_info
                .traps
                .iter()
                .map(|trap| {
                    json!({
                        "slot": trap.slot.clamp(1, 4),
                        "name": trap.name,
                        "category": trap.category
                    })
                })
                .collect();
            obj.insert("traps".to_string(), Value::Array(traps));
        }
        self.current_wave = self.current_wave.min(self.final_wave()).max(1);
        self.refresh_json_text();
        self.status = "地图信息已应用".to_string();
    }

    fn sync_wave_form(&mut self) {
        let plan = self.current_plan().cloned().unwrap_or_else(|| json!({}));
        let mut clear_traps = [false; 4];
        if let Some(items) = plan.get("clear_traps").and_then(Value::as_array) {
            for item in items {
                if let Some(slot) = item.as_u64() {
                    if (1..=4).contains(&slot) {
                        clear_traps[slot as usize - 1] = true;
                    }
                }
            }
        }
        let entrance = plan.get("switch_entrance");
        let deploy = plan.get("deploy_loop");

        self.wave_form = WaveForm {
            switch_level: plan
                .get("switch_level")
                .and_then(Value::as_u64)
                .unwrap_or(0) as u32,
            entrance_enabled: entrance.is_some(),
            entrance_x: entrance
                .and_then(|e| e.get("x"))
                .and_then(Value::as_i64)
                .unwrap_or(0) as i32,
            entrance_y: entrance
                .and_then(|e| e.get("y"))
                .and_then(Value::as_i64)
                .unwrap_or(0) as i32,
            clear_all: plan
                .get("clear_all")
                .and_then(Value::as_bool)
                .unwrap_or(false),
            clear_traps,
            select_traps: plan
                .get("select_traps")
                .and_then(Value::as_array)
                .map(|items| {
                    items
                        .iter()
                        .map(|item| TrapRow {
                            slot: item.get("slot").and_then(Value::as_u64).unwrap_or(1) as u32,
                            name: item
                                .get("name")
                                .and_then(Value::as_str)
                                .unwrap_or("")
                                .to_string(),
                            category: item
                                .get("category")
                                .and_then(Value::as_str)
                                .unwrap_or("地面")
                                .to_string(),
                        })
                        .collect()
                })
                .unwrap_or_default(),
            upgrades: plan
                .get("upgrades")
                .and_then(Value::as_array)
                .map(|items| {
                    items
                        .iter()
                        .map(|item| UpgradeRow {
                            slot: item.get("slot").and_then(Value::as_u64).unwrap_or(1) as u32,
                            times: item.get("times").and_then(Value::as_u64).unwrap_or(1) as u32,
                        })
                        .collect()
                })
                .unwrap_or_default(),
            skip_boss_set: plan.get("skip_boss_entrance").is_some(),
            skip_boss: plan
                .get("skip_boss_entrance")
                .and_then(Value::as_bool)
                .unwrap_or(false),
            deploy_enabled: deploy
                .and_then(|d| d.get("enabled"))
                .and_then(Value::as_bool)
                .unwrap_or(false),
            deploy_interval: deploy
                .and_then(|d| d.get("deploy_interval_ms"))
                .and_then(Value::as_u64)
                .unwrap_or(5000) as u32,
            check_interval: deploy
                .and_then(|d| d.get("check_interval_ms"))
                .and_then(Value::as_u64)
                .unwrap_or(5000) as u32,
        };
        self.wave_form_key = Some((self.current_wave, self.side));
    }

    fn apply_wave_form(&mut self) {
        let wave = self.current_wave;
        let side = self.side;
        self.snapshot();
        self.ensure_wave(wave);

        let select_traps: Vec<Value> = self
            .wave_form
            .select_traps
            .iter()
            .map(|trap| {
                json!({
                    "slot": trap.slot.clamp(1, 4),
                    "name": trap.name,
                    "category": trap.category
                })
            })
            .collect();
        let upgrades: Vec<Value> = self
            .wave_form
            .upgrades
            .iter()
            .map(|upgrade| {
                json!({
                    "slot": upgrade.slot.clamp(1, 4),
                    "times": upgrade.times.max(1)
                })
            })
            .collect();
        let clear_traps: Vec<u32> = self
            .wave_form
            .clear_traps
            .iter()
            .enumerate()
            .filter_map(|(index, checked)| checked.then_some(index as u32 + 1))
            .collect();

        if let Some(plan) = Self::plan_mut(&mut self.map, wave, side) {
            let Some(obj) = plan.as_object_mut() else {
                return;
            };
            if self.wave_form.switch_level > 0 {
                obj.insert("switch_level".to_string(), json!(self.wave_form.switch_level));
            } else {
                obj.remove("switch_level");
            }

            if self.wave_form.entrance_enabled {
                obj.insert(
                    "switch_entrance".to_string(),
                    json!({
                        "x": self.wave_form.entrance_x,
                        "y": self.wave_form.entrance_y
                    }),
                );
            } else {
                obj.remove("switch_entrance");
            }

            obj.insert("clear_all".to_string(), json!(self.wave_form.clear_all));
            obj.insert("clear_traps".to_string(), json!(clear_traps));
            obj.insert("select_traps".to_string(), Value::Array(select_traps));
            obj.insert("upgrades".to_string(), Value::Array(upgrades));

            if self.wave_form.skip_boss_set {
                obj.insert(
                    "skip_boss_entrance".to_string(),
                    json!(self.wave_form.skip_boss),
                );
            } else {
                obj.remove("skip_boss_entrance");
            }

            if obj.get("deploy_loop").is_some() || self.wave_form.deploy_enabled {
                let deploy = obj
                    .entry("deploy_loop")
                    .or_insert_with(|| json!({"buildings": []}));
                if let Some(deploy_obj) = deploy.as_object_mut() {
                    deploy_obj.insert(
                        "enabled".to_string(),
                        json!(self.wave_form.deploy_enabled),
                    );
                    deploy_obj.insert(
                        "deploy_interval_ms".to_string(),
                        json!(self.wave_form.deploy_interval),
                    );
                    deploy_obj.insert(
                        "check_interval_ms".to_string(),
                        json!(self.wave_form.check_interval),
                    );
                    deploy_obj
                        .entry("buildings".to_string())
                        .or_insert_with(|| json!([]));
                }
            } else {
                obj.remove("deploy_loop");
            }
        }

        self.refresh_json_text();
        self.status = "波次公共字段已应用".to_string();
    }

    fn open_new_dialog(&mut self) {
        self.new_dialog = true;
        self.new_file = "新地图.json".to_string();
        self.new_name = "新地图".to_string();
        self.new_final_wave = 9;
        self.new_overwrite = false;
    }

    fn create_new_map(&mut self) {
        let mut file = self.new_file.trim().to_string();
        let name = self.new_name.trim().to_string();
        if name.is_empty() {
            self.status = "地图名不能为空".to_string();
            return;
        }
        if file.is_empty() {
            self.status = "文件名不能为空".to_string();
            return;
        }
        if !file.to_lowercase().ends_with(".json") {
            file.push_str(".json");
        }
        if file.contains('/') || file.contains('\\') {
            self.status = "文件名里不要带路径".to_string();
            return;
        }

        let path = Path::new(&self.map_dir).join(&file);
        if path.exists() && !self.new_overwrite {
            self.status = format!("{} 已存在，勾选覆盖或换个名字", path.display());
            return;
        }

        self.map = json!({
            "map_name": name,
            "difficulty": "炼狱",
            "final_wave": self.new_final_wave.max(1),
            "level": 0,
            "repeat_count": 1,
            "on_failure": "continue",
            "traps": [],
            "waves": []
        });
        self.map_path = Some(path);
        self.selected_file = file;
        self.current_wave = 1;
        self.side = Side::Left;
        self.target = EditTarget::Buildings;
        self.selected = None;
        self.pending_scrolls.clear();
        self.scroll_offset = 0;
        self.undo_stack.clear();
        self.redo_stack.clear();
        self.wave_form_key = None;
        self.new_dialog = false;
        self.sync_map_info();
        self.refresh_json_text();
        self.status = "已创建空白地图，保存后才会写入文件".to_string();
    }

    fn refresh_json_text(&mut self) {
        self.json_text = serde_json::to_string_pretty(&self.map).unwrap_or_default();
    }

    fn apply_json_text(&mut self) {
        match serde_json::from_str::<Value>(&self.json_text) {
            Ok(value) => {
                self.snapshot();
                self.map = value;
                self.current_wave = self.current_wave.max(1);
                self.selected = None;
                self.pending_scrolls.clear();
                self.wave_form_key = None;
                self.status = "已从源码应用".to_string();
            }
            Err(e) => self.status = format!("JSON 解析失败: {}", e),
        }
    }

    fn final_wave(&self) -> u32 {
        self.map
            .get("final_wave")
            .and_then(Value::as_u64)
            .unwrap_or(9) as u32
    }

    fn wave_value(&self, wave: u32) -> Option<&Value> {
        self.map
            .get("waves")?
            .as_array()?
            .iter()
            .find(|w| w.get("wave").and_then(Value::as_u64) == Some(wave as u64))
    }

    fn wave_has_variants(&self, wave: u32) -> bool {
        self.wave_value(wave)
            .and_then(|w| w.get("variants"))
            .is_some()
    }

    fn current_plan(&self) -> Option<&Value> {
        let wave = self.wave_value(self.current_wave)?;
        if wave.get("variants").is_some() {
            wave.get("variants")?.get(self.side.key())
        } else {
            Some(wave)
        }
    }

    fn current_points(&self) -> Vec<PointView> {
        let Some(plan) = self.current_plan() else {
            return Vec::new();
        };
        let items = match self.target {
            EditTarget::Buildings => plan.get("buildings").and_then(Value::as_array),
            EditTarget::DeployLoop => plan
                .get("deploy_loop")
                .and_then(|d| d.get("buildings"))
                .and_then(Value::as_array),
            EditTarget::Dismantles => plan.get("dismantles").and_then(Value::as_array),
        };
        let Some(items) = items else {
            return Vec::new();
        };
        items
            .iter()
            .enumerate()
            .filter_map(|(index, item)| {
                Some(PointView {
                    index,
                    slot: item.get("slot").and_then(Value::as_u64).unwrap_or(1) as u32,
                    x: item.get("map_x").and_then(Value::as_i64).unwrap_or(0) as i32,
                    y: item.get("map_y").and_then(Value::as_i64).unwrap_or(0) as i32,
                    double_click: item
                        .get("double_click")
                        .and_then(Value::as_bool)
                        .unwrap_or(false),
                    finish: item.get("finish").and_then(Value::as_bool).unwrap_or(false),
                    delay: item.get("place_delay").and_then(Value::as_u64),
                    note: item
                        .get("note")
                        .and_then(Value::as_str)
                        .map(str::to_string),
                    scrolls: item
                        .get("scrolls")
                        .cloned()
                        .unwrap_or_else(|| json!([])),
                })
            })
            .collect()
    }

    fn snapshot(&mut self) {
        self.undo_stack.push(self.map.clone());
        if self.undo_stack.len() > 100 {
            self.undo_stack.remove(0);
        }
        self.redo_stack.clear();
    }

    fn undo(&mut self) {
        let Some(previous) = self.undo_stack.pop() else {
            return;
        };
        self.redo_stack.push(self.map.clone());
        self.map = previous;
        self.selected = None;
        self.wave_form_key = None;
        self.refresh_json_text();
    }

    fn redo(&mut self) {
        let Some(next) = self.redo_stack.pop() else {
            return;
        };
        self.undo_stack.push(self.map.clone());
        self.map = next;
        self.selected = None;
        self.wave_form_key = None;
        self.refresh_json_text();
    }

    fn ensure_wave(&mut self, wave: u32) {
        let Some(obj) = self.map.as_object_mut() else {
            return;
        };
        let waves = obj.entry("waves").or_insert_with(|| json!([]));
        let Some(array) = waves.as_array_mut() else {
            return;
        };
        if !array
            .iter()
            .any(|w| w.get("wave").and_then(Value::as_u64) == Some(wave as u64))
        {
            array.push(json!({"wave": wave}));
            array.sort_by_key(|w| w.get("wave").and_then(Value::as_u64).unwrap_or(0));
        }
    }

    fn plan_mut(map: &mut Value, wave: u32, side: Side) -> Option<&mut Value> {
        let waves = map.get_mut("waves")?.as_array_mut()?;
        let wave_value = waves
            .iter_mut()
            .find(|w| w.get("wave").and_then(Value::as_u64) == Some(wave as u64))?;
        if wave_value.get("variants").is_some() {
            wave_value.get_mut("variants")?.get_mut(side.key())
        } else {
            Some(wave_value)
        }
    }

    fn point_array_mut(
        map: &mut Value,
        wave: u32,
        side: Side,
        target: EditTarget,
    ) -> Option<&mut Vec<Value>> {
        let plan = Self::plan_mut(map, wave, side)?;
        match target {
            EditTarget::Buildings => {
                if plan.get("buildings").is_none() {
                    plan.as_object_mut()?
                        .insert("buildings".to_string(), json!([]));
                }
                plan.get_mut("buildings")?.as_array_mut()
            }
            EditTarget::DeployLoop => {
                if plan.get("deploy_loop").is_none() {
                    plan.as_object_mut()?.insert(
                        "deploy_loop".to_string(),
                        json!({
                            "enabled": true,
                            "deploy_interval_ms": 5000,
                            "check_interval_ms": 5000,
                            "buildings": []
                        }),
                    );
                }
                let loop_value = plan.get_mut("deploy_loop")?;
                if loop_value.get("buildings").is_none() {
                    loop_value
                        .as_object_mut()?
                        .insert("buildings".to_string(), json!([]));
                }
                loop_value.get_mut("buildings")?.as_array_mut()
            }
            EditTarget::Dismantles => {
                if plan.get("dismantles").is_none() {
                    plan.as_object_mut()?
                        .insert("dismantles".to_string(), json!([]));
                }
                plan.get_mut("dismantles")?.as_array_mut()
            }
        }
    }

    fn add_point(&mut self, x: i32, y: i32) {
        if self.busy {
            self.status = "滚动还没结束，等它停稳再加点".to_string();
            return;
        }
        let wave = self.current_wave;
        let side = self.side;
        self.ensure_wave(wave);
        self.snapshot();

        let slot = self.slot;
        let target = self.target;
        let point = match target {
            EditTarget::Dismantles => json!({
                "map_x": x.clamp(0, CLIENT_W as i32 - 1),
                "map_y": y.clamp(0, CLIENT_H as i32 - 1),
                "scrolls": Value::Array(self.pending_scrolls.clone())
            }),
            _ => json!({
                "slot": slot,
                "map_x": x.clamp(0, CLIENT_W as i32 - 1),
                "map_y": y.clamp(0, CLIENT_H as i32 - 1),
                "scrolls": Value::Array(self.pending_scrolls.clone()),
                "double_click": target == EditTarget::DeployLoop
            }),
        };

        if let Some(array) = Self::point_array_mut(&mut self.map, wave, side, target) {
            array.push(point);
            self.selected = Some(array.len() - 1);
            self.pending_scrolls.clear();
            self.status = format!(
                "已添加第 {} 个{}：格子 {}，({}, {})",
                array.len(),
                target.name(),
                slot,
                x,
                y
            );
        }
        self.refresh_json_text();
    }

    fn remove_selected(&mut self) {
        let Some(index) = self.selected else {
            return;
        };
        let wave = self.current_wave;
        let side = self.side;
        let target = self.target;
        self.snapshot();
        if let Some(array) = Self::point_array_mut(&mut self.map, wave, side, target) {
            if index < array.len() {
                array.remove(index);
                self.selected = if array.is_empty() {
                    None
                } else {
                    Some(index.min(array.len() - 1))
                };
            }
        }
        self.refresh_json_text();
    }

    fn move_selected(&mut self, delta: isize) {
        let Some(index) = self.selected else {
            return;
        };
        let wave = self.current_wave;
        let side = self.side;
        let target = self.target;
        self.snapshot();
        if let Some(array) = Self::point_array_mut(&mut self.map, wave, side, target) {
            let new_index = index as isize + delta;
            if new_index < 0 || new_index >= array.len() as isize {
                return;
            }
            array.swap(index, new_index as usize);
            self.selected = Some(new_index as usize);
        }
        self.refresh_json_text();
    }

    fn duplicate_selected(&mut self) {
        let Some(index) = self.selected else {
            return;
        };
        let wave = self.current_wave;
        let side = self.side;
        let target = self.target;
        self.snapshot();
        if let Some(array) = Self::point_array_mut(&mut self.map, wave, side, target) {
            if let Some(item) = array.get(index).cloned() {
                array.insert(index + 1, item);
                self.selected = Some(index + 1);
            }
        }
        self.refresh_json_text();
    }

    fn set_point_field(&mut self, index: usize, key: &str, value: Value) {
        let wave = self.current_wave;
        let side = self.side;
        let target = self.target;
        self.snapshot();
        if let Some(item) = Self::point_array_mut(&mut self.map, wave, side, target)
            .and_then(|array| array.get_mut(index))
            .and_then(Value::as_object_mut)
        {
            if value.is_null() {
                item.remove(key);
            } else {
                item.insert(key.to_string(), value);
            }
        }
        self.refresh_json_text();
    }

    fn set_point_position(&mut self, index: usize, x: i32, y: i32) {
        let wave = self.current_wave;
        let side = self.side;
        let target = self.target;
        if let Some(item) = Self::point_array_mut(&mut self.map, wave, side, target)
            .and_then(|array| array.get_mut(index))
            .and_then(Value::as_object_mut)
        {
            item.insert("map_x".to_string(), json!(x.clamp(0, CLIENT_W as i32 - 1)));
            item.insert("map_y".to_string(), json!(y.clamp(0, CLIENT_H as i32 - 1)));
        }
    }

    fn apply_pending_to_selected(&mut self) {
        let Some(index) = self.selected else {
            return;
        };
        if self.pending_scrolls.is_empty() {
            self.status = "待用滚动是空的".to_string();
            return;
        }
        let pending = Value::Array(self.pending_scrolls.clone());
        self.set_point_field(index, "scrolls", pending);
        self.pending_scrolls.clear();
        self.status = "已把待用滚动应用到选中点".to_string();
    }

    fn draw_point_panel(&mut self, ui: &mut egui::Ui) {
        let points = self.current_points();
        ui.heading("当前方案的点");
        if points.is_empty() {
            ui.label("还没有点。连接手机后，在左边画面点一下即可添加。");
        }

        egui::ScrollArea::vertical()
            .max_height(240.0)
            .show(ui, |ui| {
                for point in &points {
                    let label = if self.target == EditTarget::Dismantles {
                        format!("#{}  ({}, {})", point.index + 1, point.x, point.y)
                    } else {
                        format!(
                            "#{}  格{}  ({}, {})",
                            point.index + 1,
                            point.slot,
                            point.x,
                            point.y
                        )
                    };
                    if ui
                        .selectable_label(self.selected == Some(point.index), label)
                        .clicked()
                    {
                        self.selected = Some(point.index);
                    }
                }
            });

        let Some(selected) = self.selected.and_then(|i| points.iter().find(|p| p.index == i).cloned()) else {
            return;
        };

        ui.separator();
        ui.heading("选中点属性");
        if self.target != EditTarget::Dismantles {
            let mut slot = selected.slot;
            let slot_changed = ui
                .horizontal(|ui| {
                    ui.label("陷阱格:");
                    ui.add(egui::DragValue::new(&mut slot).range(1..=4)).changed()
                })
                .inner;
            if slot_changed {
                self.set_point_field(selected.index, "slot", json!(slot));
            }
        }

        let mut x = selected.x;
        let mut y = selected.y;
        let moved = ui
            .horizontal(|ui| {
                let changed_x = ui
                    .add(egui::DragValue::new(&mut x).range(0..=CLIENT_W as i32 - 1).prefix("x "))
                    .changed();
                let changed_y = ui
                    .add(egui::DragValue::new(&mut y).range(0..=CLIENT_H as i32 - 1).prefix("y "))
                    .changed();
                changed_x || changed_y
            })
            .inner;
        if moved {
            self.snapshot();
            self.set_point_position(selected.index, x, y);
        }

        if self.target != EditTarget::Dismantles {
            let mut double_click = selected.double_click;
            if ui.checkbox(&mut double_click, "双击放置").changed() {
                self.set_point_field(selected.index, "double_click", json!(double_click));
            }
            let mut finish = selected.finish;
            if ui.checkbox(&mut finish, "放完跳过准备").changed() {
                self.set_point_field(selected.index, "finish", json!(finish));
            }

            let mut has_delay = selected.delay.is_some();
            let mut delay = selected.delay.unwrap_or(3000) as f64;
            if ui.checkbox(&mut has_delay, "安放前等待").changed() {
                if has_delay {
                    self.set_point_field(selected.index, "place_delay", json!(delay as u64));
                } else {
                    self.set_point_field(selected.index, "place_delay", Value::Null);
                }
            }
            if has_delay
                && ui
                    .add(
                        egui::DragValue::new(&mut delay)
                            .range(0.0..=60000.0)
                            .suffix(" ms"),
                    )
                    .changed()
            {
                self.set_point_field(selected.index, "place_delay", json!(delay as u64));
            }

            let mut note = selected.note.clone().unwrap_or_default();
            if ui.text_edit_singleline(&mut note).changed() {
                let value = if note.trim().is_empty() {
                    Value::Null
                } else {
                    json!(note)
                };
                self.set_point_field(selected.index, "note", value);
            }
        }

        ui.label(format!("滚动：{}", compact_json(&selected.scrolls)));
        ui.horizontal(|ui| {
            if ui.button("待用滚动应用到此处").clicked() {
                self.apply_pending_to_selected();
            }
            if ui.button("清空此点滚动").clicked() {
                self.set_point_field(selected.index, "scrolls", json!([]));
            }
        });

        ui.separator();
        if ui.button("删除这个点").clicked() {
            self.remove_selected();
        }
        ui.horizontal(|ui| {
            if ui.button("上移").clicked() {
                self.move_selected(-1);
            }
            if ui.button("下移").clicked() {
                self.move_selected(1);
            }
            if ui.button("复制").clicked() {
                self.duplicate_selected();
            }
        });
    }

    fn draw_map_info_window(&mut self, ctx: &egui::Context) {
        let mut apply = false;
        let mut open = self.map_info_open;
        egui::Window::new("地图信息")
            .open(&mut open)
            .default_width(520.0)
            .show(ctx, |ui| {
                egui::Grid::new("map_info_grid")
                    .num_columns(2)
                    .spacing([12.0, 6.0])
                    .show(ui, |ui| {
                        ui.label("地图名:");
                        ui.text_edit_singleline(&mut self.map_info.map_name);
                        ui.end_row();
                        ui.label("难度:");
                        ui.text_edit_singleline(&mut self.map_info.difficulty);
                        ui.end_row();
                        ui.label("BOSS 名:");
                        ui.text_edit_singleline(&mut self.map_info.boss_name);
                        ui.end_row();
                        ui.label("最终波次:");
                        ui.add(egui::DragValue::new(&mut self.map_info.final_wave).range(1..=99));
                        ui.end_row();
                        ui.label("层:");
                        ui.add(egui::DragValue::new(&mut self.map_info.level).range(0..=2));
                        ui.end_row();
                        ui.label("重复局数:");
                        ui.add(egui::DragValue::new(&mut self.map_info.repeat_count).range(1..=9999));
                        ui.end_row();
                        ui.label("失败策略:");
                        egui::ComboBox::from_id_salt("on_failure")
                            .selected_text(&self.map_info.on_failure)
                            .show_ui(ui, |ui| {
                                for value in ["continue", "stop", "retry"] {
                                    ui.selectable_value(
                                        &mut self.map_info.on_failure,
                                        value.to_string(),
                                        value,
                                    );
                                }
                            });
                        ui.end_row();
                    });

                ui.separator();
                ui.heading("陷阱栏");
                let mut remove = None;
                for (index, trap) in self.map_info.traps.iter_mut().enumerate() {
                    ui.horizontal(|ui| {
                        ui.label(format!("#{}", index + 1));
                        ui.add(egui::DragValue::new(&mut trap.slot).range(1..=4));
                        ui.add(
                            egui::TextEdit::singleline(&mut trap.name)
                                .desired_width(180.0)
                                .hint_text("陷阱名"),
                        );
                        egui::ComboBox::from_id_salt(format!("cat{}", index))
                            .selected_text(&trap.category)
                            .show_ui(ui, |ui| {
                                for category in ["地面", "墙壁", "屋顶"] {
                                    ui.selectable_value(
                                        &mut trap.category,
                                        category.to_string(),
                                        category,
                                    );
                                }
                            });
                        if ui.button("删除").clicked() {
                            remove = Some(index);
                        }
                    });
                }
                if let Some(index) = remove {
                    self.map_info.traps.remove(index);
                }
                if ui.button("添加陷阱").clicked() {
                    let slot = (self.map_info.traps.len() as u32 + 1).clamp(1, 4);
                    self.map_info.traps.push(TrapRow {
                        slot,
                        ..TrapRow::default()
                    });
                }

                ui.separator();
                if ui.button("应用地图信息").clicked() {
                    apply = true;
                }
            });
        self.map_info_open = open;
        if apply {
            self.apply_map_info();
        }
    }

    fn draw_wave_form_window(&mut self, ctx: &egui::Context) {
        let mut open = self.wave_form_open;
        if open && self.wave_form_key != Some((self.current_wave, self.side)) {
            self.sync_wave_form();
        }
        let mut apply = false;
        egui::Window::new("波次公共字段")
            .open(&mut open)
            .default_width(620.0)
            .show(ctx, |ui| {
                ui.label(format!(
                    "第 {} 波 · {}",
                    self.current_wave,
                    if self.wave_has_variants(self.current_wave) {
                        self.side.name()
                    } else {
                        "共用"
                    }
                ));
                egui::ScrollArea::vertical().max_height(560.0).show(ui, |ui| {
                    ui.horizontal(|ui| {
                        ui.label("切层:");
                        egui::ComboBox::from_id_salt("wave_level")
                            .selected_text(match self.wave_form.switch_level {
                                1 => "1 层",
                                2 => "2 层",
                                _ => "不切",
                            })
                            .show_ui(ui, |ui| {
                                ui.selectable_value(&mut self.wave_form.switch_level, 0, "不切");
                                ui.selectable_value(&mut self.wave_form.switch_level, 1, "1 层");
                                ui.selectable_value(&mut self.wave_form.switch_level, 2, "2 层");
                            });
                    });

                    ui.horizontal(|ui| {
                        ui.checkbox(&mut self.wave_form.entrance_enabled, "切换出怪入口");
                        if self.wave_form.entrance_enabled {
                            ui.add(
                                egui::DragValue::new(&mut self.wave_form.entrance_x)
                                    .range(0..=CLIENT_W as i32 - 1)
                                    .prefix("x "),
                            );
                            ui.add(
                                egui::DragValue::new(&mut self.wave_form.entrance_y)
                                    .range(0..=CLIENT_H as i32 - 1)
                                    .prefix("y "),
                            );
                        }
                    });

                    ui.separator();
                    ui.horizontal(|ui| {
                        ui.checkbox(&mut self.wave_form.clear_all, "一键清空");
                        for (index, checked) in self.wave_form.clear_traps.iter_mut().enumerate() {
                            ui.checkbox(checked, format!("拆{}格", index + 1));
                        }
                    });

                    ui.separator();
                    ui.heading("清空后重选陷阱");
                    let mut remove_trap = None;
                    for (index, trap) in self.wave_form.select_traps.iter_mut().enumerate() {
                        ui.horizontal(|ui| {
                            ui.add(
                                egui::DragValue::new(&mut trap.slot)
                                    .range(1..=4)
                                    .prefix("格 "),
                            );
                            ui.add(
                                egui::TextEdit::singleline(&mut trap.name)
                                    .desired_width(180.0)
                                    .hint_text("陷阱名"),
                            );
                            egui::ComboBox::from_id_salt(format!("sel_cat{}", index))
                                .selected_text(&trap.category)
                                .show_ui(ui, |ui| {
                                    for category in ["地面", "墙壁", "屋顶"] {
                                        ui.selectable_value(
                                            &mut trap.category,
                                            category.to_string(),
                                            category,
                                        );
                                    }
                                });
                            if ui.button("删除").clicked() {
                                remove_trap = Some(index);
                            }
                        });
                    }
                    if let Some(index) = remove_trap {
                        self.wave_form.select_traps.remove(index);
                    }
                    if ui.button("添加重选陷阱").clicked() {
                        self.wave_form.select_traps.push(TrapRow {
                            slot: (self.wave_form.select_traps.len() as u32 + 1).clamp(1, 4),
                            ..TrapRow::default()
                        });
                    }

                    ui.separator();
                    ui.heading("升级");
                    let mut remove_upgrade = None;
                    for (index, upgrade) in self.wave_form.upgrades.iter_mut().enumerate() {
                        ui.horizontal(|ui| {
                            ui.add(
                                egui::DragValue::new(&mut upgrade.slot)
                                    .range(1..=4)
                                    .prefix("格 "),
                            );
                            ui.add(
                                egui::DragValue::new(&mut upgrade.times)
                                    .range(1..=20)
                                    .prefix("升 "),
                            );
                            if ui.button("删除").clicked() {
                                remove_upgrade = Some(index);
                            }
                        });
                    }
                    if let Some(index) = remove_upgrade {
                        self.wave_form.upgrades.remove(index);
                    }
                    if ui.button("添加升级").clicked() {
                        self.wave_form.upgrades.push(UpgradeRow::default());
                    }

                    ui.separator();
                    ui.horizontal(|ui| {
                        ui.checkbox(&mut self.wave_form.skip_boss_set, "显式设置跳 BOSS 动画");
                        if self.wave_form.skip_boss_set {
                            ui.checkbox(&mut self.wave_form.skip_boss, "跳过");
                        }
                    });

                    ui.separator();
                    ui.heading("后期部署参数");
                    ui.horizontal(|ui| {
                        ui.checkbox(&mut self.wave_form.deploy_enabled, "启用");
                        ui.add(
                            egui::DragValue::new(&mut self.wave_form.deploy_interval)
                                .range(500..=60000)
                                .suffix(" ms 补一轮"),
                        );
                        ui.add(
                            egui::DragValue::new(&mut self.wave_form.check_interval)
                                .range(500..=60000)
                                .suffix(" ms 查 BOSS"),
                        );
                    });
                    ui.small("补建点的坐标在左侧「补建点」里录。");
                });

                if ui.button("应用波次公共字段").clicked() {
                    apply = true;
                }
            });
        self.wave_form_open = open;
        if apply {
            self.apply_wave_form();
        }
    }

    fn draw_new_dialog(&mut self, ctx: &egui::Context) {
        let mut create = false;
        let mut open = self.new_dialog;
        egui::Window::new("新建空白地图")
            .open(&mut open)
            .default_width(420.0)
            .show(ctx, |ui| {
                ui.horizontal(|ui| {
                    ui.label("文件名:");
                    ui.add(
                        egui::TextEdit::singleline(&mut self.new_file)
                            .desired_width(240.0)
                            .hint_text("例如 新地图.json"),
                    );
                });
                ui.horizontal(|ui| {
                    ui.label("地图名:");
                    ui.add(
                        egui::TextEdit::singleline(&mut self.new_name).desired_width(240.0),
                    );
                });
                ui.horizontal(|ui| {
                    ui.label("最终波次:");
                    ui.add(egui::DragValue::new(&mut self.new_final_wave).range(1..=99));
                });
                let exists = Path::new(&self.map_dir).join(self.new_file.trim()).exists();
                if exists {
                    ui.colored_label(egui::Color32::from_rgb(220, 120, 40), "同名文件已存在");
                    ui.checkbox(&mut self.new_overwrite, "允许覆盖");
                }
                if ui.button("创建").clicked() {
                    create = true;
                }
            });
        self.new_dialog = open;
        if create {
            self.create_new_map();
        }
    }

    fn draw_map(&mut self, ui: &mut egui::Ui) {
        let points = self.current_points();
        let available = ui.available_size();
        let scale = (available.x / CLIENT_W as f32)
            .min(available.y / CLIENT_H as f32)
            .max(0.1);
        let size = egui::vec2(CLIENT_W as f32 * scale, CLIENT_H as f32 * scale);
        let (rect, response) = ui.allocate_exact_size(size, egui::Sense::click_and_drag());

        let painter = ui.painter_at(rect);
        painter.rect_filled(rect, 4.0, egui::Color32::from_rgb(24, 26, 30));
        if let Some(texture) = &self.texture {
            painter.image(
                texture.id(),
                rect,
                egui::Rect::from_min_max(egui::pos2(0.0, 0.0), egui::pos2(1.0, 1.0)),
                egui::Color32::WHITE,
            );
        } else {
            painter.text(
                rect.center(),
                egui::Align2::CENTER_CENTER,
                self.preview_error
                    .as_deref()
                    .unwrap_or("还没有画面；连接手机后这里会显示"),
                egui::FontId::proportional(16.0),
                egui::Color32::GRAY,
            );
        }

        let to_screen = |x: i32, y: i32| {
            egui::pos2(
                rect.min.x + x as f32 * scale,
                rect.min.y + y as f32 * scale,
            )
        };

        for point in &points {
            let p = to_screen(point.x, point.y);
            let selected = self.selected == Some(point.index);
            painter.circle_filled(
                p,
                if selected { 8.0 } else { 6.0 },
                if selected {
                    egui::Color32::YELLOW
                } else {
                    egui::Color32::from_rgb(80, 200, 255)
                },
            );
            let label = if self.target == EditTarget::Dismantles {
                format!("{}", point.index + 1)
            } else {
                format!("{}/{}", point.index + 1, point.slot)
            };
            painter.text(
                p + egui::vec2(9.0, -9.0),
                egui::Align2::LEFT_TOP,
                label,
                egui::FontId::proportional(12.0),
                egui::Color32::WHITE,
            );
        }

        if response.drag_started() {
            if let Some(pos) = response.interact_pointer_pos() {
                let nearest = nearest_point(&points, pos, &to_screen, 14.0);
                if let Some(index) = nearest {
                    self.snapshot();
                    self.selected = Some(index);
                    ui.memory_mut(|m| m.data.insert_temp(egui::Id::new("drag-index"), index));
                }
            }
        }

        if response.dragged() {
            let dragging: Option<usize> = ui.memory(|m| m.data.get_temp(egui::Id::new("drag-index")));
            if let (Some(index), Some(pos)) = (dragging, response.interact_pointer_pos()) {
                let x = ((pos.x - rect.min.x) / scale).round() as i32;
                let y = ((pos.y - rect.min.y) / scale).round() as i32;
                self.set_point_position(index, x, y);
            }
        }

        if response.drag_stopped() {
            ui.memory_mut(|m| m.data.remove::<usize>(egui::Id::new("drag-index")));
            self.refresh_json_text();
        }

        if response.clicked() {
            if let Some(pos) = response.interact_pointer_pos() {
                let nearest = nearest_point(&points, pos, &to_screen, 16.0);
                if let Some(index) = nearest {
                    self.selected = Some(index);
                } else if self.adb.is_some() {
                    let x = ((pos.x - rect.min.x) / scale).round() as i32;
                    let y = ((pos.y - rect.min.y) / scale).round() as i32;
                    self.add_point(x, y);
                } else {
                    self.status = "还没连接手机，先连接再录点".to_string();
                }
            }
        }
    }
}

/// 校验并保存整张地图；先备份旧文件
fn save_map_file(path: &Path, map: &Value) -> Result<PathBuf, String> {
    let config: MobileMapConfig =
        serde_json::from_value(map.clone()).map_err(|e| format!("保存前校验失败: {}", e))?;
    config
        .validate()
        .map_err(|e| format!("保存前校验失败: {}", e))?;

    let text = serde_json::to_string_pretty(map).map_err(|e| format!("生成 JSON 失败: {}", e))?;
    let backup = path.with_extension("json.bak");
    if path.exists() {
        std::fs::copy(path, &backup).map_err(|e| format!("备份失败: {}", e))?;
    }
    std::fs::write(path, text).map_err(|e| format!("写入失败: {}", e))?;
    Ok(backup)
}

fn compact_json(value: &Value) -> String {
    let text = serde_json::to_string(value).unwrap_or_default();
    if text.len() > 120 {
        format!("{}…", &text[..120])
    } else {
        text
    }
}

fn nearest_point(
    points: &[PointView],
    pos: egui::Pos2,
    to_screen: &impl Fn(i32, i32) -> egui::Pos2,
    radius: f32,
) -> Option<usize> {
    points
        .iter()
        .map(|p| {
            let screen = to_screen(p.x, p.y);
            ((screen - pos).length(), p.index)
        })
        .filter(|(distance, _)| *distance <= radius)
        .min_by(|a, b| a.0.total_cmp(&b.0))
        .map(|(_, index)| index)
}

fn scan_maps(dir: &str) -> Vec<String> {
    let mut files = Vec::new();
    if let Ok(entries) = std::fs::read_dir(dir) {
        for entry in entries.flatten() {
            let path = entry.path();
            if path.extension().and_then(|s| s.to_str()) == Some("json") {
                if let Some(name) = path.file_name().and_then(|s| s.to_str()) {
                    files.push(name.to_string());
                }
            }
        }
    }
    files.sort();
    files
}

impl eframe::App for RecorderApp {
    fn update(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
        self.poll_connect();
        self.poll_action();
        self.poll_preview(ctx);

        let ctrl_z = ctx.input(|i| i.modifiers.ctrl && i.key_pressed(egui::Key::Z));
        let ctrl_y = ctx.input(|i| i.modifiers.ctrl && i.key_pressed(egui::Key::Y));
        if ctrl_z {
            self.undo();
        }
        if ctrl_y {
            self.redo();
        }

        egui::TopBottomPanel::top("top").show(ctx, |ui| {
            ui.horizontal(|ui| {
                ui.label("设备:");
                egui::ComboBox::from_id_salt("device")
                    .selected_text(if self.serial.is_empty() {
                        "选设备".to_string()
                    } else {
                        self.serial.clone()
                    })
                    .show_ui(ui, |ui| {
                        for device in &self.devices {
                            if ui
                                .selectable_label(
                                    self.serial == device.serial,
                                    format!("{} {}", device.short_label(), device.serial),
                                )
                                .clicked()
                            {
                                self.serial = device.serial.clone();
                            }
                        }
                    });
                if ui.button("刷新设备").clicked() {
                    self.refresh_devices();
                }
                if self.adb.is_some() {
                    if ui.button("断开").clicked() {
                        self.disconnect();
                    }
                } else if ui
                    .add_enabled(!self.connecting, egui::Button::new("连接"))
                    .clicked()
                {
                    self.connect();
                }

                ui.separator();
                ui.label("地图:");
                egui::ComboBox::from_id_salt("map")
                    .selected_text(self.selected_file.clone())
                    .show_ui(ui, |ui| {
                        for file in &self.map_files {
                            if ui
                                .selectable_label(self.selected_file == *file, file)
                                .clicked()
                            {
                                self.selected_file = file.clone();
                            }
                        }
                    });
                if ui.button("刷新").clicked() {
                    self.refresh_maps();
                }
                if ui.button("新建").clicked() {
                    self.open_new_dialog();
                }
                if ui.button("地图信息").clicked() {
                    self.sync_map_info();
                    self.map_info_open = true;
                }
                if ui.button("波次配置").clicked() {
                    self.sync_wave_form();
                    self.wave_form_open = true;
                }
                if ui.button("打开").clicked() {
                    self.load_map();
                }
                if ui.add_enabled(self.map_path.is_some(), egui::Button::new("保存")).clicked() {
                    self.save_map();
                }
                if ui.button("撤销").clicked() {
                    self.undo();
                }
                if ui.button("重做").clicked() {
                    self.redo();
                }
            });
            ui.horizontal(|ui| {
                ui.label(&self.status);
                if self.busy {
                    ui.spinner();
                }
            });
        });

        egui::SidePanel::left("left").default_width(240.0).show(ctx, |ui| {
            ui.heading("波次");
            let final_wave = self.final_wave();
            ui.horizontal_wrapped(|ui| {
                for wave in 1..=final_wave {
                    if ui.selectable_label(self.current_wave == wave, format!("{}", wave)).clicked() {
                        self.current_wave = wave;
                        self.side = Side::Left;
                        self.selected = None;
                        self.pending_scrolls.clear();
                        self.scroll_offset = 0;
                    }
                }
            });

            if self.wave_has_variants(self.current_wave) {
                ui.separator();
                ui.heading("左右方案");
                ui.horizontal(|ui| {
                    ui.selectable_value(&mut self.side, Side::Left, "左侧");
                    ui.selectable_value(&mut self.side, Side::Right, "右侧");
                });
                ui.small("切换方案会清空待用滚动");
            }

            ui.separator();
            ui.heading("地图滚动");
            ui.horizontal_wrapped(|ui| {
                let enabled = self.adb.is_some() && !self.busy;
                if ui.add_enabled(enabled, egui::Button::new("上滚")).clicked() {
                    self.scroll("up");
                }
                if ui.add_enabled(enabled, egui::Button::new("下滚")).clicked() {
                    self.scroll("down");
                }
                if ui.add_enabled(enabled, egui::Button::new("上滚半格")).clicked() {
                    self.scroll("up_half");
                }
                if ui.add_enabled(enabled, egui::Button::new("下滚半格")).clicked() {
                    self.scroll("down_half");
                }
                if ui.add_enabled(enabled, egui::Button::new("左")).clicked() {
                    self.scroll("left");
                }
                if ui.add_enabled(enabled, egui::Button::new("右")).clicked() {
                    self.scroll("right");
                }
            });
            ui.label(format!("估算滚动偏移: {}", self.scroll_offset));

            ui.separator();
            ui.heading("待用滚动");
            ui.label(compact_json(&Value::Array(self.pending_scrolls.clone())));
            if ui.button("清空待用滚动").clicked() {
                self.pending_scrolls.clear();
            }

            ui.separator();
            ui.heading("编辑目标");
            let old_target = self.target;
            ui.horizontal(|ui| {
                ui.selectable_value(&mut self.target, EditTarget::Buildings, "安放点");
                ui.selectable_value(&mut self.target, EditTarget::DeployLoop, "补建点");
                ui.selectable_value(&mut self.target, EditTarget::Dismantles, "拆除点");
            });
            if old_target != self.target {
                self.selected = None;
                self.pending_scrolls.clear();
            }

            ui.separator();
            ui.heading("新点");
            ui.horizontal(|ui| {
                ui.label("陷阱格:");
                ui.add(egui::DragValue::new(&mut self.slot).range(1..=4));
            });
            ui.small("在左边预览画面上点一下，就把这个点加到当前波/当前方案。");
        });

        egui::SidePanel::right("right").default_width(340.0).show(ctx, |ui| {
            ui.heading(format!(
                "第 {} 波 · {} · {}",
                self.current_wave,
                if self.wave_has_variants(self.current_wave) {
                    self.side.name()
                } else {
                    "共用"
                },
                self.target.name()
            ));
            self.draw_point_panel(ui);

            ui.separator();
            ui.collapsing("高级：整张 JSON", |ui| {
                if ui.button("从内存刷新源码").clicked() {
                    self.refresh_json_text();
                }
                if ui.button("应用源码到内存").clicked() {
                    self.apply_json_text();
                }
                egui::ScrollArea::vertical()
                    .max_height(260.0)
                    .show(ui, |ui| {
                        ui.add(
                            egui::TextEdit::multiline(&mut self.json_text)
                                .desired_rows(18)
                                .code_editor(),
                        );
                    });
            });
        });

        egui::CentralPanel::default().show(ctx, |ui| {
            self.draw_map(ui);
        });

        self.draw_map_info_window(ctx);
        self.draw_wave_form_window(ctx);
        self.draw_new_dialog(ctx);

        ctx.request_repaint_after(Duration::from_millis(150));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_save_map_file_writes_and_backs_up() {
        let dir = std::env::temp_dir().join(format!(
            "nz_td_recorder_test_{}_{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("map.json");
        std::fs::write(&path, "旧内容").unwrap();

        let map = json!({
            "map_name": "测试图",
            "final_wave": 9,
            "traps": [],
            "waves": []
        });
        let backup = save_map_file(&path, &map).unwrap();
        assert_eq!(std::fs::read_to_string(&backup).unwrap(), "旧内容");

        let saved: Value = serde_json::from_str(&std::fs::read_to_string(&path).unwrap()).unwrap();
        assert_eq!(saved["map_name"], "测试图");

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn test_point_array_creates_missing_targets() {
        let mut map = json!({
            "waves": [{
                "wave": 9,
                "variants": {
                    "left": {},
                    "right": {}
                }
            }]
        });

        let buildings = RecorderApp::point_array_mut(
            &mut map,
            9,
            Side::Left,
            EditTarget::Buildings,
        )
        .unwrap();
        assert!(buildings.is_empty());

        let deploy = RecorderApp::point_array_mut(
            &mut map,
            9,
            Side::Left,
            EditTarget::DeployLoop,
        )
        .unwrap();
        assert!(deploy.is_empty());

        let left = &map["waves"][0]["variants"]["left"];
        assert_eq!(left["deploy_loop"]["enabled"], true);
    }

    #[test]
    fn test_save_map_file_rejects_invalid_slot() {
        let dir = std::env::temp_dir().join(format!(
            "nz_td_recorder_bad_{}_{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("map.json");
        let map = json!({
            "map_name": "测试图",
            "final_wave": 1,
            "traps": [{"slot": 5, "name": "某某", "category": "地面"}],
            "waves": []
        });
        assert!(save_map_file(&path, &map).is_err());
        assert!(!path.exists());
        let _ = std::fs::remove_dir_all(&dir);
    }
}

fn main() -> eframe::Result<()> {
    nz_td_mobile::gui_log::init("info");

    let options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_inner_size([1400.0, 900.0])
            .with_resizable(true),
        ..Default::default()
    };

    eframe::run_native(
        "nz_td 地图录制器",
        options,
        Box::new(|cc| {
            nz_td_mobile::gui::setup_chinese_font(&cc.egui_ctx);
            Ok(Box::new(RecorderApp::new()))
        }),
    )
}
