//! 雷电模拟器（LDPlayer）窗口抓图
//!
//! 为什么不用 adb 截图：实测雷电 9 的 `screencap` 一张要 18~45 秒，
//! 而直接 BitBlt 它的渲染子窗口只要 2~3 毫秒。模拟器方案必须走窗口抓图，
//! 输入仍然走 ADB，两件事互不影响。
//!
//! 窗口关系：
//! - 顶层：类名 `LDPlayerMainFrame`，带标题栏
//! - 渲染子窗口：类名 `RenderWindow`，标题 `TheRender`，里面才是游戏画面
//!
//! 多开时用 `ldconsole list2` 把实例序号对到窗口句柄：
//! `序号,名字,顶层句柄,渲染句柄,运行中,pid,vboxpid,宽,高,dpi`
//! 雷电的实例序号和 ADB 串号是固定关系：0 → emulator-5554，1 → emulator-5556。

use std::path::Path;
use std::process::Command;

use image::RgbaImage;
use winapi::shared::minwindef::{BOOL, DWORD, LPARAM, TRUE};
use winapi::shared::windef::{HWND, RECT};
use winapi::um::errhandlingapi::GetLastError;
use winapi::um::wingdi::{
    BitBlt, CreateCompatibleBitmap, CreateCompatibleDC, DeleteDC, DeleteObject, GetDIBits,
    SelectObject, BITMAPINFO, BITMAPINFOHEADER, BI_RGB, DIB_RGB_COLORS, SRCCOPY,
};
use winapi::um::winuser::{
    EnumChildWindows, EnumWindows, GetClassNameW, GetClientRect, GetDC, IsIconic, IsWindow,
    ReleaseDC,
};

#[cfg(windows)]
use std::os::windows::process::CommandExt;

#[cfg(windows)]
const CREATE_NO_WINDOW: u32 = 0x0800_0000;

const MAIN_CLASS: &str = "LDPlayerMainFrame";
const RENDER_CLASS: &str = "RenderWindow";

/// 找到的模拟器画面
pub struct EmulatorWindow {
    pub hwnd: HWND,
    pub width: i32,
    pub height: i32,
}

/// 按 ADB 串号找雷电实例的渲染窗口
pub fn find_ldplayer_render(serial: &str) -> Option<EmulatorWindow> {
    let index = index_from_serial(serial)?;
    let hwnd = find_render_hwnd(index)?;
    let (width, height) = client_size(hwnd)?;
    Some(EmulatorWindow {
        hwnd,
        width,
        height,
    })
}

/// emulator-5554 → 0，emulator-5556 → 1
fn index_from_serial(serial: &str) -> Option<u32> {
    let port: u32 = serial.strip_prefix("emulator-")?.parse().ok()?;
    if port >= 5554 && (port - 5554) % 2 == 0 {
        Some((port - 5554) / 2)
    } else {
        None
    }
}

fn find_render_hwnd(index: u32) -> Option<HWND> {
    if let Some(ldconsole) = find_ldconsole() {
        if let Some(hwnd) = render_from_list2(&ldconsole, index) {
            log::info!("雷电窗口：用 ldconsole 找到渲染句柄 {}", hwnd as usize);
            return Some(hwnd);
        }
    }

    // 兜底：只有一个雷电窗口时，默认它就是 0 号实例
    let mut mains = Vec::new();
    unsafe {
        EnumWindows(Some(enum_main), &mut mains as *mut _ as LPARAM);
    }
    if mains.len() == 1 && index == 0 {
        let child = find_child_render(mains[0]);
        if child.is_some() {
            log::info!("雷电窗口：只有一个实例，用它的渲染子窗口");
        }
        return child;
    }

    log::warn!(
        "找到 {} 个雷电窗口，但没对上实例 {}（缺 ldconsole 或有多个实例）",
        mains.len(),
        index
    );
    None
}

fn render_from_list2(ldconsole: &str, index: u32) -> Option<HWND> {
    let mut cmd = Command::new(ldconsole);
    cmd.arg("list2");
    #[cfg(windows)]
    cmd.creation_flags(CREATE_NO_WINDOW);

    let out = cmd.output().ok()?;
    let text = String::from_utf8_lossy(&out.stdout);

    for line in text.lines() {
        let parts: Vec<&str> = line.split(',').collect();
        if parts.len() < 10 {
            continue;
        }

        let idx: u32 = match parts[0].trim().parse() {
            Ok(v) => v,
            Err(_) => continue,
        };
        if idx != index {
            continue;
        }

        // 从右往左数，避免实例名字里带逗号把字段顶歪：
        // ...,渲染句柄,运行中,pid,vboxpid,宽,高,dpi
        let top: usize = match parts[parts.len() - 8].trim().parse() {
            Ok(v) => v,
            Err(_) => continue,
        };
        let render: usize = match parts[parts.len() - 7].trim().parse() {
            Ok(v) => v,
            Err(_) => continue,
        };

        let render_hwnd = render as HWND;
        unsafe {
            if IsWindow(render_hwnd) != 0 && window_class(render_hwnd) == RENDER_CLASS {
                return Some(render_hwnd);
            }
        }

        let child = find_child_render(top as HWND);
        if child.is_some() {
            return child;
        }
    }

    None
}

fn find_ldconsole() -> Option<String> {
    let candidates = [
        "D:/leidian/LDPlayer9/ldconsole.exe",
        "C:/LDPlayer/LDPlayer9/ldconsole.exe",
        "C:/Program Files/LDPlayer/LDPlayer9/ldconsole.exe",
        "E:/leidian/LDPlayer9/ldconsole.exe",
    ];
    for path in candidates {
        if Path::new(path).exists() {
            return Some(path.to_string());
        }
    }

    // 注册表里找安装目录，兼容装在别处的情况
    for key in [
        r"HKCU\Software\ChangZhi\LDPlayer9",
        r"HKLM\SOFTWARE\WOW6432Node\ChangZhi\LDPlayer9",
        r"HKLM\SOFTWARE\ChangZhi\LDPlayer9",
    ] {
        let mut cmd = Command::new("reg");
        cmd.args(["query", key, "/v", "InstallDir"]);
        #[cfg(windows)]
        cmd.creation_flags(CREATE_NO_WINDOW);

        if let Ok(out) = cmd.output() {
            let text = String::from_utf8_lossy(&out.stdout);
            for line in text.lines() {
                if let Some(pos) = line.find("REG_SZ") {
                    let dir = line[pos + 6..].trim();
                    if dir.is_empty() {
                        continue;
                    }
                    let path = format!("{}/ldconsole.exe", dir.replace('\\', "/"));
                    if Path::new(&path).exists() {
                        return Some(path);
                    }
                }
            }
        }
    }

    None
}

unsafe extern "system" fn enum_main(hwnd: HWND, lparam: LPARAM) -> BOOL {
    if window_class(hwnd) == MAIN_CLASS && IsWindow(hwnd) != 0 {
        let list = &mut *(lparam as *mut Vec<HWND>);
        list.push(hwnd);
    }
    TRUE
}

unsafe extern "system" fn enum_child(hwnd: HWND, lparam: LPARAM) -> BOOL {
    if window_class(hwnd) == RENDER_CLASS {
        let slot = &mut *(lparam as *mut Option<HWND>);
        *slot = Some(hwnd);
        return 0; // 找到一个就够了
    }
    TRUE
}

fn find_child_render(parent: HWND) -> Option<HWND> {
    let mut found: Option<HWND> = None;
    unsafe {
        EnumChildWindows(
            parent,
            Some(enum_child),
            &mut found as *mut _ as LPARAM,
        );
    }
    found
}

fn window_class(hwnd: HWND) -> String {
    let mut buf = [0u16; 256];
    let len = unsafe { GetClassNameW(hwnd, buf.as_mut_ptr(), buf.len() as i32) };
    if len <= 0 {
        return String::new();
    }
    String::from_utf16_lossy(&buf[..len as usize])
}

fn client_size(hwnd: HWND) -> Option<(i32, i32)> {
    let mut rect: RECT = unsafe { std::mem::zeroed() };
    let ok = unsafe { GetClientRect(hwnd, &mut rect) };
    if ok == 0 {
        return None;
    }
    let w = rect.right - rect.left;
    let h = rect.bottom - rect.top;
    if w <= 0 || h <= 0 {
        None
    } else {
        Some((w, h))
    }
}

/// 抓一帧渲染窗口画面
///
/// 窗口最小化或被别的程序完全盖住时可能抓到全黑，这里会报错让上层提示用户。
pub fn capture(hwnd: HWND) -> Result<RgbaImage, String> {
    if unsafe { IsIconic(hwnd) } != 0 {
        return Err("模拟器窗口被最小化了，请还原后再跑".to_string());
    }

    let (width, height) = client_size(hwnd).ok_or_else(|| "模拟器窗口尺寸不对".to_string())?;

    unsafe {
        let hdc = GetDC(hwnd);
        if hdc.is_null() {
            return Err("拿不到模拟器窗口的画布".to_string());
        }

        let mem_dc = CreateCompatibleDC(hdc);
        if mem_dc.is_null() {
            ReleaseDC(hwnd, hdc);
            return Err("创建内存画布失败".to_string());
        }

        let bitmap = CreateCompatibleBitmap(hdc, width, height);
        if bitmap.is_null() {
            DeleteDC(mem_dc);
            ReleaseDC(hwnd, hdc);
            return Err("创建位图失败".to_string());
        }

        let old = SelectObject(mem_dc, bitmap as _);
        let copied = BitBlt(mem_dc, 0, 0, width, height, hdc, 0, 0, SRCCOPY);

        let mut info: BITMAPINFO = std::mem::zeroed();
        info.bmiHeader = BITMAPINFOHEADER {
            biSize: std::mem::size_of::<BITMAPINFOHEADER>() as DWORD,
            biWidth: width,
            biHeight: -height,
            biPlanes: 1,
            biBitCount: 32,
            biCompression: BI_RGB,
            biSizeImage: 0,
            biXPelsPerMeter: 0,
            biYPelsPerMeter: 0,
            biClrUsed: 0,
            biClrImportant: 0,
        };

        let mut buffer = vec![0u8; width as usize * height as usize * 4];
        let lines = if copied != 0 {
            GetDIBits(
                mem_dc,
                bitmap,
                0,
                height as u32,
                buffer.as_mut_ptr() as _,
                &mut info,
                DIB_RGB_COLORS,
            )
        } else {
            0
        };

        SelectObject(mem_dc, old);
        DeleteObject(bitmap as _);
        DeleteDC(mem_dc);
        ReleaseDC(hwnd, hdc);

        if copied == 0 {
            return Err(format!("抓取模拟器画面失败，错误码 {}", GetLastError()));
        }
        if lines == 0 {
            return Err(format!("读取模拟器画面失败，错误码 {}", GetLastError()));
        }

        // BGRA → RGBA
        for chunk in buffer.chunks_exact_mut(4) {
            let b = chunk[0];
            chunk[0] = chunk[2];
            chunk[2] = b;
        }

        // 全黑多半是窗口被最小化/遮挡，直接报出来，别让识别拿着黑图瞎认
        let mut sum = 0u32;
        let mut count = 0u32;
        for chunk in buffer.chunks_exact(4).step_by(37) {
            sum += chunk[0] as u32 + chunk[1] as u32 + chunk[2] as u32;
            count += 3;
        }
        if count > 0 && sum / count < 3 {
            return Err("模拟器画面是全黑的，窗口可能被最小化或完全遮挡".to_string());
        }

        RgbaImage::from_raw(width as u32, height as u32, buffer)
            .ok_or_else(|| "模拟器画面转图片失败".to_string())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 真机验证：找雷电窗口并抓一帧
    ///
    /// 需要雷电模拟器开着、设备号是 emulator-5554：
    /// `cargo test test_find_ldplayer_window -- --ignored --nocapture`
    #[test]
    #[ignore]
    fn test_find_ldplayer_window() {
        let window = find_ldplayer_render("emulator-5554").expect("没找到雷电窗口");
        println!("窗口句柄 {}，画面 {}x{}", window.hwnd as usize, window.width, window.height);

        let image = capture(window.hwnd).expect("抓图失败");
        println!("抓到 {}x{}", image.width(), image.height());
        image.save("E:/tmp/ld_rust_capture.png").expect("保存截图");
        println!("已保存 E:/tmp/ld_rust_capture.png");
    }
}
