//! # 全局停止快捷键
//!
//! 界面上的"■ 停止"按钮，只有在**界面窗口是当前窗口**时才点得到。
//! 可脚本一跑起来，人多半切到游戏窗口去了，这时候想停就得先用鼠标点回界面、
//! 再点那个按钮——紧急情况下太慢，甚至会手忙脚乱点错。
//!
//! 所以这里安排一个"值班员"：不管你的焦点在哪个窗口，只要按下 F12，
//! 它就等于替你按了那个停止按钮。
//!
//! ## 值班员怎么知道键被按了
//!
//! Windows 提供了一个"查岗"接口（`GetAsyncKeyState`）：问它一句
//! "这个键此刻是不是按着"，它马上回答是或否。值班员每 50 毫秒问一次。
//!
//! 这个接口只回答"现在按着没有"，不回答"刚刚有没有被按下过"。
//! 如果直接拿它的回答当信号，按住不放就会每 50 毫秒触发一次
//! （像门铃卡住了响个不停）。所以 [`EdgeDetector`] 记住上一次的答案，
//! 只在"上一次没按、这一次按着"的那一下才算数——
//! 也就是只认"刚按下去"的那一瞬间，松开再按才会再触发一次。
//!
//! ## 为什么挑 F12
//!
//! 一、脚本自己只用 WASD、空格、数字 1-7、Tab、ESC 这几个键，
//! 从头到尾不碰 F12，所以不会自己把自己停掉（测试里有一条专门盯着这件事）。
//!
//! 二、F12 在键盘最上面那一排，单手一根手指就能够到，紧急时最快。

use std::thread;
use std::time::Duration;
use winapi::um::winuser::{GetAsyncKeyState, VK_F12};

// ============================================================
// 停止键
// ============================================================

/// 停止键的"号码"（Windows 给每个键编的号，F12 是 0x7B）
pub const STOP_KEY_VK: i32 = VK_F12;

/// 停止键叫什么（界面上显示给用户看）
pub const STOP_KEY_NAME: &str = "F12";

/// 值班员多久问一次系统"键按着没有"
///
/// 50 毫秒 = 每秒问 20 次。人手按一下至少也要 80 毫秒，
/// 所以不会漏掉；问一次的开销比眨一下眼还小得多。
const POLL_INTERVAL: Duration = Duration::from_millis(50);

// ============================================================
// "刚按下"的判定
// ============================================================

/// "刚按下"的判定器
///
/// 系统只会回答"此刻按着没有"，这个小盒子负责把它翻译成
/// "刚刚按下去的那一下"。不这么做的话，按住不放会变成每 50 毫秒
/// 发一次停止请求。
pub struct EdgeDetector {
    /// 上一次问的时候，键是不是按着的
    was_down: bool,
}

impl EdgeDetector {
    pub fn new() -> Self {
        Self { was_down: false }
    }

    /// 喂进"此刻是否按着"，返回 true 表示"这一下是刚按下去的"
    pub fn is_new_press(&mut self, is_down: bool) -> bool {
        let fresh_press = is_down && !self.was_down;
        self.was_down = is_down;
        fresh_press
    }
}

impl Default for EdgeDetector {
    fn default() -> Self {
        Self::new()
    }
}

// ============================================================
// 值班员
// ============================================================

/// 安排一个值班员：以后每次按下停止键，都会调用一次 `on_press`
///
/// 值班员活在独立的线程里，一直在后台转，直到程序退出。
/// 起不来的话只写一条警告日志，不影响主程序——
/// 快捷键是"锦上添花"，不能因为它让整个软件打不开。
pub fn spawn_listener<F>(mut on_press: F)
where
    F: FnMut() + Send + 'static,
{
    let spawned = thread::Builder::new()
        .name("stop-hotkey".to_string())
        .spawn(move || {
            let mut detector = EdgeDetector::new();
            loop {
                if detector.is_new_press(key_is_down(STOP_KEY_VK)) {
                    on_press();
                }
                thread::sleep(POLL_INTERVAL);
            }
        });

    if let Err(e) = spawned {
        log::warn!("全局快捷键没能启用（{}），只能用界面上的停止按钮", e);
    }
}

/// 问系统一句：这个键此刻按着没有
///
/// 返回值是个 16 位整数，最高位（0x8000）为 1 表示"此刻按着"。
/// 最低位的意思是"自上次查询以来被按过"，但它记在所有程序共用的地方，
/// 别的程序一查就把它抹掉了，靠不住——所以这里只看最高位，
/// "刚按下去的那一下"由我们自己的 [`EdgeDetector`] 判断。
fn key_is_down(vk: i32) -> bool {
    unsafe { (GetAsyncKeyState(vk) as u16 & 0x8000) != 0 }
}

// ============================================================
// 测试
// ============================================================

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Instant;
    use winapi::um::winuser::{keybd_event, KEYEVENTF_KEYUP, VK_F24};

    /// 按住不放只算一次，松开再按才算第二次
    #[test]
    fn test_edge_detector_fires_once_per_press() {
        let mut d = EdgeDetector::new();

        assert!(d.is_new_press(true), "第一次按下去应该触发");
        assert!(!d.is_new_press(true), "一直按着不能反复触发");
        assert!(!d.is_new_press(true), "一直按着不能反复触发");
        assert!(!d.is_new_press(false), "松开的那一下不该触发");
        assert!(!d.is_new_press(false), "松着不动不该触发");
        assert!(d.is_new_press(true), "松开之后再按，应该重新触发");
    }

    /// 一次都没按过，就不该有任何触发
    #[test]
    fn test_edge_detector_silent_when_untouched() {
        let mut d = EdgeDetector::new();
        for _ in 0..20 {
            assert!(!d.is_new_press(false));
        }
    }

    /// 连续快速点按，每一下都要算数
    #[test]
    fn test_edge_detector_counts_every_tap() {
        let mut d = EdgeDetector::new();
        let mut taps = 0;
        // 按、松、按、松……重复 5 轮
        for _ in 0..5 {
            if d.is_new_press(true) {
                taps += 1;
            }
            d.is_new_press(false);
        }
        assert_eq!(taps, 5, "按了 5 下就应该触发 5 次");
    }

    /// 真的调一次系统接口：确认这条路是通的、读回来的值也说得通
    ///
    /// 测试跑的时候 F12 基本不可能正被按着（那得有人一边跑测试一边按着它），
    /// 所以这里期望"没按着"。别看它简单，它能抓住两类要命的毛病：
    /// 一是接口根本调不通（函数签名或调用约定写错，会当场崩），
    /// 二是判断"看哪一位"写反了（把没按读成按着，那脚本一跑就自己被自己停掉）。
    #[test]
    fn test_reads_real_key_state() {
        assert!(!key_is_down(STOP_KEY_VK), "测试运行期间不该有人按着 F12");
    }

    /// 真的按一下键，看系统接口读不读得到
    ///
    /// 上面几条测的是"逻辑对不对"，这条测的是"线路通不通"：
    /// 真的往系统里塞一次按键，再问一句"这个键按着没有"。
    /// 停止键要是读不到，界面上一切正常、按下去却毫无反应，最难查。
    ///
    /// 用的是 **F24**：实体键盘上几乎没有这个键，也没有哪个软件会用它，
    /// 所以按它一下不会打扰你正在用的任何程序（比拿 F12 试安全得多）。
    ///
    /// 这条故意"宁可报错也不放过"：读不到就判失败，不做静默跳过。
    /// 因为读取这段要是坏的，"按了没反应"和"系统不让塞按键"从外表看一模一样，
    /// 一旦允许跳过，这条测试就会变成摆设——功能坏了它还一路绿灯。
    ///
    /// 等待窗口给到 10 秒（而不是几十毫秒）：整套测试是一起并行跑的，
    /// 识别那几条会同时起好几个吃满 CPU 的 Python 进程，机器一挤，
    /// 塞进去的按键要过一会儿才反映到"当前按着没有"上。
    /// 平时这一步是瞬间过的，只有机器忙的时候才会真的等——
    /// 宁可等久点，也不能因为机器忙就误报"功能坏了"。
    #[test]
    fn test_reads_injected_key_press() {
        let vk = VK_F24;
        let wait = Duration::from_secs(10);

        assert!(
            !key_is_down(vk),
            "F24 此刻本来就是按着的，没法测（是不是有宏软件在用它？）"
        );

        // 按下去
        unsafe { keybd_event(vk as u8, 0, 0, 0) };

        let seen = wait_until(wait, || key_is_down(vk));

        // 对照项：别的键不该跟着一起变成"按着"
        // （防的是"不管问哪个键都回答按着"这种坏法）
        let other_key_wrongly_down = key_is_down(STOP_KEY_VK);

        // 松开（无论读到没读到，都得松开，不能留个"按着不放"的键在系统里）
        unsafe { keybd_event(vk as u8, 0, KEYEVENTF_KEYUP, 0) };

        assert!(
            seen,
            "按下去的键没读到。两种可能：一是系统不接受模拟按键\
             （前台窗口是'以管理员身份运行'的会这样），二是读取这段代码坏了。\
             不管哪种，都得查清楚——停止键读不到，等于这个功能不存在。"
        );
        assert!(!other_key_wrongly_down, "问 F12 也说按着，说明读出来的状态是假的");

        // 松开之后也要能读到"没按着"，否则说明读到的状态是钉死的
        assert!(
            wait_until(wait, || !key_is_down(vk)),
            "松开了还一直读成'按着'，那按键状态就是假的"
        );
    }

    /// 反复试到条件成立，或者超过时限
    fn wait_until(limit: Duration, mut condition: impl FnMut() -> bool) -> bool {
        let deadline = Instant::now() + limit;
        loop {
            if condition() {
                return true;
            }
            if Instant::now() >= deadline {
                return false;
            }
            thread::sleep(Duration::from_millis(5));
        }
    }

    /// 脚本自己绝不能按到停止键
    ///
    /// 脚本要是哪天自己按了 F12，就会在跑的过程中把自己停掉，
    /// 而且现象很邪门：跑到一半无缘无故停了，日志里只有一句"已请求停止"，
    /// 查半天查不出原因。这条测试把这种可能钉死在这里。
    #[test]
    fn test_script_never_presses_stop_key() {
        for key in crate::input::GameKey::ALL {
            assert_ne!(
                key.vk_code() as i32,
                STOP_KEY_VK,
                "脚本会用到的 {} 键和全局停止键撞车了，换一个键当停止键",
                key.name()
            );
        }
    }
}
