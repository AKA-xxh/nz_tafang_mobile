//! ADB 设备发现与 Wi-Fi 连接
//!
//! 界面上"设备号"不用再手动抄：这里定期跑 `adb devices -l`，
//! 把当前插着的手机、已经连上的 Wi-Fi 设备、模拟器都列出来。
//!
//! Wi-Fi 的流程（首次需要 USB 连一次）：
//! 1. 读手机的 Wi-Fi IP（`ip route` / `ip addr` / 老系统的 dhcp 属性）
//! 2. `adb tcpip 5555` 让手机上的 adbd 开始监听 TCP
//! 3. `adb connect IP:5555`
//! 之后设备号就是 `IP:5555`，USB 只用来充电。

use std::path::Path;
use std::process::Command;
use std::thread;
use std::time::Duration;

#[cfg(windows)]
use std::os::windows::process::CommandExt;

#[cfg(windows)]
const CREATE_NO_WINDOW: u32 = 0x0800_0000;

/// 一台 adb 设备
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AdbDevice {
    pub serial: String,
    /// device / offline / unauthorized / no permissions ...
    pub state: String,
    pub model: String,
    pub product: String,
}

impl AdbDevice {
    pub fn online(&self) -> bool {
        self.state == "device"
    }

    pub fn is_wifi(&self) -> bool {
        self.serial.contains(':')
    }

    pub fn is_emulator(&self) -> bool {
        self.serial.starts_with("emulator-")
    }

    /// 下拉框里显示的一行：串号 + 连接方式（状态不正常时也标出来）
    pub fn short_label(&self) -> String {
        let kind = if self.is_emulator() {
            "模拟器"
        } else if self.is_wifi() {
            "Wi-Fi"
        } else {
            "USB"
        };

        if self.online() {
            format!("{}（{}）", self.serial, kind)
        } else {
            format!("{}（{}·{}）", self.serial, kind, state_label(&self.state))
        }
    }
}

fn state_label(state: &str) -> &str {
    match state {
        "device" => "在线",
        "offline" => "离线",
        "unauthorized" => "未授权",
        "no permissions" => "无权限",
        other => other,
    }
}

/// 找 adb，顺序和输入层保持一致
pub fn find_adb() -> String {
    let mut candidates: Vec<String> = Vec::new();
    if let Ok(exe) = std::env::current_exe() {
        if let Some(dir) = exe.parent() {
            candidates.push(
                dir.join("tools")
                    .join("adb.exe")
                    .to_string_lossy()
                    .into_owned(),
            );
        }
    }
    candidates.push("tools/adb.exe".to_string());
    candidates.push("E:/QtScrcpy-Plus/adb.exe".to_string());
    candidates.push("D:/leidian/LDPlayer9/adb.exe".to_string());
    candidates.push("C:/LDPlayer/LDPlayer9/adb.exe".to_string());
    candidates.push("C:/Program Files/LDPlayer/LDPlayer9/adb.exe".to_string());

    for c in candidates {
        if Path::new(&c).exists() {
            return c;
        }
    }
    "adb".to_string()
}

fn adb_output(args: &[&str]) -> Result<(bool, String), String> {
    let adb = find_adb();
    let mut cmd = Command::new(&adb);
    cmd.args(args);
    #[cfg(windows)]
    cmd.creation_flags(CREATE_NO_WINDOW);

    let out = cmd
        .output()
        .map_err(|e| format!("执行 adb 失败（{}）：{}", adb, e))?;

    let mut text = String::from_utf8_lossy(&out.stdout).to_string();
    let err = String::from_utf8_lossy(&out.stderr);
    let err = err.trim();
    if !err.is_empty() {
        if !text.is_empty() && !text.ends_with('\n') {
            text.push('\n');
        }
        text.push_str(err);
    }

    Ok((out.status.success(), text))
}

/// 当前所有 adb 设备
pub fn list_devices() -> Result<Vec<AdbDevice>, String> {
    let (ok, text) = adb_output(&["devices", "-l"])?;
    if !ok && !text.contains("List of devices") {
        return Err(format!("adb devices 失败：{}", text.trim()));
    }
    Ok(parse_devices(&text))
}

/// 解析 `adb devices -l` 的输出（单独拆出来，方便测试）
pub fn parse_devices(text: &str) -> Vec<AdbDevice> {
    let mut devices = Vec::new();

    for raw in text.lines() {
        let line = raw.trim();
        if line.is_empty()
            || line.starts_with("List of devices")
            || line.starts_with("* ")
            || line.starts_with("adb ")
        {
            continue;
        }

        let parts: Vec<&str> = line.split_whitespace().collect();
        if parts.len() < 2 {
            continue;
        }

        let serial = parts[0].to_string();
        let mut state = parts[1].to_string();
        let mut index = 2;

        // "no permissions" 占两个词
        if state == "no" && parts.get(2) == Some(&"permissions") {
            state = "no permissions".to_string();
            index = 3;
        }

        let mut model = String::new();
        let mut product = String::new();
        for part in &parts[index..] {
            if let Some(v) = part.strip_prefix("model:") {
                model = v.to_string();
            } else if let Some(v) = part.strip_prefix("product:") {
                product = v.to_string();
            }
        }

        devices.push(AdbDevice {
            serial,
            state,
            model,
            product,
        });
    }

    devices
}

pub fn get_state(serial: &str) -> Option<String> {
    let (ok, text) = adb_output(&["-s", serial, "get-state"]).ok()?;
    if !ok {
        return None;
    }
    let state = text.trim().lines().next().unwrap_or("").trim().to_string();
    if state.is_empty() {
        None
    } else {
        Some(state)
    }
}

pub fn connect(addr: &str) -> Result<String, String> {
    let (ok, text) = adb_output(&["connect", addr])?;
    let lower = text.to_lowercase();

    if ok && (lower.contains("connected to") || lower.contains("already connected")) {
        Ok(text.trim().to_string())
    } else if text.trim().is_empty() {
        Err(format!("adb connect {} 失败", addr))
    } else {
        Err(text.trim().to_string())
    }
}

pub fn disconnect(addr: &str) -> Result<(), String> {
    let (ok, text) = adb_output(&["disconnect", addr])?;
    if ok {
        Ok(())
    } else {
        Err(text.trim().to_string())
    }
}

/// 让手机上的 adbd 开始监听 TCP（之后就不会因为拔 USB 掉线）
pub fn enable_tcpip(serial: &str, port: u16) -> Result<(), String> {
    let port_text = port.to_string();
    let (ok, text) = adb_output(&["-s", serial, "tcpip", &port_text])?;
    if ok && (text.contains("restarting in TCP mode") || text.contains("TCP mode")) {
        Ok(())
    } else {
        Err(format!("开启无线调试失败：{}", text.trim()))
    }
}

/// 读手机的 Wi-Fi IP
pub fn wifi_ip(serial: &str) -> Result<String, String> {
    let probes = [
        "ip -f inet addr show wlan0",
        "ip addr show wlan0",
        "ip route",
        "ip -f inet addr",
    ];

    for probe in probes {
        if let Ok((ok, text)) = adb_output(&["-s", serial, "shell", probe]) {
            if !ok {
                continue;
            }
            if let Some(ip) = extract_wifi_ip(&text) {
                return Ok(ip);
            }
        }
    }

    // 很老的安卓才有这个属性
    if let Ok((ok, text)) = adb_output(&["-s", serial, "shell", "getprop dhcp.wlan0.ipaddress"]) {
        if ok {
            if let Some(ip) = extract_ipv4(text.trim()) {
                return Ok(ip);
            }
        }
    }

    Err("读不到手机 Wi-Fi IP：先让手机连上和电脑同一个 Wi-Fi".to_string())
}

/// 从 `ip addr` / `ip route` / getprop 的输出里挑出手机自己的 IPv4
fn extract_wifi_ip(text: &str) -> Option<String> {
    // ip addr: inet 192.168.1.5/24 ...
    for line in text.lines() {
        let line = line.trim();
        if let Some(rest) = line.strip_prefix("inet ") {
            if let Some(token) = rest.split_whitespace().next() {
                if let Some(ip) = extract_ipv4(token) {
                    if !ip.starts_with("127.") {
                        return Some(ip);
                    }
                }
            }
        }
    }

    // ip route: ... src 192.168.1.5 ...
    for line in text.lines() {
        let mut parts = line.split_whitespace();
        while let Some(part) = parts.next() {
            if part == "src" {
                if let Some(ip) = parts.next().and_then(extract_ipv4) {
                    if !ip.starts_with("127.") {
                        return Some(ip);
                    }
                }
            }
        }
    }

    None
}

fn extract_ipv4(token: &str) -> Option<String> {
    let token = token.trim_matches(|c: char| c == ',' || c == ';');
    // `inet 192.168.1.5/24`：斜杠后面是掩码，只要前面的地址
    let cleaned = token.split('/').next().unwrap_or(token);
    let octets: Vec<&str> = cleaned.split('.').collect();
    if octets.len() != 4 || !octets.iter().all(|p| p.parse::<u8>().is_ok()) {
        return None;
    }
    if cleaned == "0.0.0.0" || cleaned == "127.0.0.1" {
        return None;
    }
    Some(cleaned.to_string())
}

/// USB → Wi-Fi 的一键切换：读 IP → tcpip → connect
pub fn enable_wifi(serial: &str, port: u16) -> Result<String, String> {
    // 先读 IP：这时 USB 还稳着，最可靠
    let ip = wifi_ip(serial)?;

    enable_tcpip(serial, port)?;
    thread::sleep(Duration::from_millis(800));

    let addr = format!("{}:{}", ip, port);
    let mut last = String::new();

    for _ in 0..5 {
        match connect(&addr) {
            Ok(text) => last = text,
            Err(e) => last = e,
        }

        for _ in 0..10 {
            if get_state(&addr).as_deref() == Some("device") {
                return Ok(addr);
            }
            thread::sleep(Duration::from_millis(300));
        }
        thread::sleep(Duration::from_millis(500));
    }

    Err(format!("连不上 {}：{}", addr, last.trim()))
}

/// 任务开始前确认设备在线；Wi-Fi 设备掉线时自动重连一次
pub fn ensure_connected(serial: &str) -> Result<(), String> {
    for _ in 0..3 {
        if get_state(serial).as_deref() == Some("device") {
            return Ok(());
        }
        thread::sleep(Duration::from_millis(300));
    }

    if serial.contains(':') {
        connect(serial)?;
        for _ in 0..10 {
            if get_state(serial).as_deref() == Some("device") {
                return Ok(());
            }
            thread::sleep(Duration::from_millis(300));
        }
        Err(format!(
            "Wi-Fi 设备 {} 连上了但状态不是 device，检查手机和电脑是否在同一个 Wi-Fi",
            serial
        ))
    } else {
        Err(format!(
            "设备 {} 没连上：检查 USB 线、手机上是否点了「允许 USB 调试」",
            serial
        ))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_parse_devices() {
        let text = "List of devices attached\n\
381QYFD4225M8       device product:meizu_20_CN model:MEIZU_20 device:meizu20 transport_id:1\n\
192.168.1.5:5555    device product:meizu_20_CN model:MEIZU_20 device:meizu20 transport_id:3\n\
emulator-5554       device product:ASUS_AI2501_A model:ASUS_AI2501_A device:star2qltechn transport_id:47\n\
abc123              unauthorized usb:1-2 transport_id:9\n\
bad                 no permissions (user in plugdev group?); see [http://developer.android.com/tools/device.html] usb:1-3\n";

        let devices = parse_devices(text);
        assert_eq!(devices.len(), 5);
        assert_eq!(devices[0].serial, "381QYFD4225M8");
        assert!(devices[0].online());
        assert!(!devices[0].is_wifi());
        assert_eq!(devices[1].serial, "192.168.1.5:5555");
        assert!(devices[1].is_wifi());
        assert_eq!(devices[2].serial, "emulator-5554");
        assert!(devices[2].is_emulator());
        assert_eq!(devices[3].state, "unauthorized");
        assert_eq!(devices[4].state, "no permissions");
    }

    #[test]
    fn test_extract_wifi_ip_from_addr() {
        let text = "2: wlan0: <BROADCAST,MULTICAST,UP,LOWER_UP> mtu 1500\n\
    inet 192.168.1.5/24 brd 192.168.1.255 scope global wlan0\n\
    inet6 fe80::1234/64 scope link\n";
        assert_eq!(extract_wifi_ip(text).as_deref(), Some("192.168.1.5"));
    }

    #[test]
    fn test_extract_wifi_ip_from_route() {
        let text = "default via 192.168.1.1 dev wlan0 proto dhcp src 192.168.1.5 metric 3003\n\
192.168.1.0/24 dev wlan0 proto dhcp scope link src 192.168.1.5 metric 3003\n";
        assert_eq!(extract_wifi_ip(text).as_deref(), Some("192.168.1.5"));
    }

    /// 本机验证：列出当前 adb 设备
    ///
    /// `cargo test test_list_devices_on_this_pc -- --ignored --nocapture`
    #[test]
    #[ignore]
    fn test_list_devices_on_this_pc() {
        let devices = list_devices().expect("adb devices 失败");
        println!("找到 {} 台设备", devices.len());
        for device in devices {
            println!(
                "  {} 型号={} 状态={}",
                device.short_label(),
                device.model,
                device.state
            );
        }
    }
}
