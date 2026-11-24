//! # 输入模块（ADB 控制）
//!
//! 只保留 ADB 控制：直接给手机发触摸，电脑鼠标不动。
//!
//! 对外提供统一的 InputProvider trait，上层业务面向接口编程。

pub mod adb;
pub mod adb_devices;
pub mod scrcpy_control;

use crate::error::AppError;

// ============================================================
// 按键枚举
// ============================================================

/// 游戏中常用的按键
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum GameKey {
    O,
    N,
    S,
    W,
    A,
    D,
    E,
    G,
    Space,
    Tab,
    Num1,
    Num2,
    Num3,
    Num4,
    Num5,
    Num6,
    Num7,
    /// 键盘左上角那个 `~`（反引号）键
    ///
    /// 手游用它进/出"鼠标映射模式"：按下之后再滚滚轮，
    /// 投屏会把滚轮当成双指缩放发给游戏，再按一次退出。
    Tilde,
    Escape,
}

impl GameKey {
    /// 全部按键
    ///
    /// 这个清单是给"脚本会不会不小心按到全局停止键"那条检查用的：
    /// 漏掉一个按键，那条检查就瞎了一只眼。
    /// 所以新增按键时，下面的 `test_all_covers_every_key` 会编译不过，
    /// 提醒你把它也补进来。
    pub const ALL: [GameKey; 19] = [
        GameKey::O,
        GameKey::N,
        GameKey::S,
        GameKey::W,
        GameKey::A,
        GameKey::D,
        GameKey::E,
        GameKey::G,
        GameKey::Space,
        GameKey::Tab,
        GameKey::Num1,
        GameKey::Num2,
        GameKey::Num3,
        GameKey::Num4,
        GameKey::Num5,
        GameKey::Num6,
        GameKey::Num7,
        GameKey::Tilde,
        GameKey::Escape,
    ];

    /// 获取Windows虚拟键码（Virtual Key Code）
    pub fn vk_code(&self) -> u16 {
        match self {
            GameKey::O => 0x4F,
            GameKey::N => 0x4E,
            GameKey::S => 0x53,
            GameKey::W => 0x57,
            GameKey::A => 0x41,
            GameKey::D => 0x44,
            GameKey::E => 0x45,
            GameKey::G => 0x47,
            GameKey::Space => 0x20,
            GameKey::Tab => 0x09,
            GameKey::Num1 => 0x31,
            GameKey::Num2 => 0x32,
            GameKey::Num3 => 0x33,
            GameKey::Num4 => 0x34,
            GameKey::Num5 => 0x35,
            GameKey::Num6 => 0x36,
            GameKey::Num7 => 0x37,
            // VK_OEM_3：键盘左上角那个 ~ / ` 键
            GameKey::Tilde => 0xC0,
            GameKey::Escape => 0x1B,
        }
    }

    /// 获取按键的中文名称（用于日志）
    pub fn name(&self) -> &str {
        match self {
            GameKey::O => "O",
            GameKey::N => "N",
            GameKey::S => "S",
            GameKey::W => "W",
            GameKey::A => "A",
            GameKey::D => "D",
            GameKey::E => "E",
            GameKey::G => "G",
            GameKey::Space => "空格",
            GameKey::Tab => "Tab",
            GameKey::Num1 => "1",
            GameKey::Num2 => "2",
            GameKey::Num3 => "3",
            GameKey::Num4 => "4",
            GameKey::Num5 => "5",
            GameKey::Num6 => "6",
            GameKey::Num7 => "7",
            GameKey::Tilde => "~",
            GameKey::Escape => "ESC",
        }
    }
}

// ============================================================
// InputProvider trait（统一输入接口）
// ============================================================

/// 统一输入接口
///
/// 所有上层业务面向此接口编程，不依赖具体实现。
/// 目前只有 ADB 控制一种实现。
/// 添加 Send + Sync 约束以支持 Arc 共享。
pub trait InputProvider: Send + Sync {
    // === 低层API ===

    /// 鼠标绝对移动到屏幕像素坐标（客户区坐标，内部自动转换）
    fn move_to(&self, x: i32, y: i32) -> Result<(), AppError>;

    /// 鼠标绝对移动（精确版，无随机偏移）
    fn move_to_exact(&self, x: i32, y: i32) -> Result<(), AppError>;

    /// 获取当前鼠标位置（客户区坐标）
    fn get_cursor_position(&self) -> Result<(i32, i32), AppError>;

    /// 左键单击（不移动鼠标）
    fn left_click(&self) -> Result<(), AppError>;

    /// 右键单击（不移动鼠标）
    fn right_click(&self) -> Result<(), AppError>;

    /// 左键按下
    fn left_down(&self) -> Result<(), AppError>;

    /// 左键抬起
    fn left_up(&self) -> Result<(), AppError>;

    /// 右键按下
    fn right_down(&self) -> Result<(), AppError>;

    /// 右键抬起
    fn right_up(&self) -> Result<(), AppError>;

    /// 中键单击
    fn middle_click(&self) -> Result<(), AppError>;

    /// 中键按下
    fn middle_down(&self) -> Result<(), AppError>;

    /// 中键抬起
    fn middle_up(&self) -> Result<(), AppError>;

    /// 键盘按键（传入Windows标准VK码）
    fn key_press(&self, vk_code: u8) -> Result<(), AppError>;

    /// 键盘按下
    fn key_down(&self, vk_code: u8) -> Result<(), AppError>;

    /// 键盘抬起
    fn key_up(&self, vk_code: u8) -> Result<(), AppError>;

    /// 鼠标滚轮（正向上负向下）
    fn mouse_wheel(&self, delta: i32) -> Result<(), AppError>;

    /// 复位鼠标到屏幕左上角
    ///
    /// 注意：调用后鼠标会直接跳转至屏幕左上角，游戏场景下会触发视角偏移，
    /// 仅用于程序启动时坐标基准校准，禁止在业务运行逻辑中调用
    fn reset_mouse(&self) -> Result<(), AppError>;

    // === 高层API（业务代码使用）===

    /// 随机延时（基础时长 ± 10%）
    fn random_delay(&self);

    /// 指定范围的随机延时
    fn random_delay_range(&self, min_ms: u64, max_ms: u64);

    /// 移动鼠标到客户区坐标（带随机偏移）
    fn move_mouse(&self, x: i32, y: i32) -> Result<(), AppError>;

    /// 移动鼠标到客户区坐标（精确版）
    fn move_mouse_exact(&self, x: i32, y: i32) -> Result<(), AppError>;

    /// 鼠标左键单击（移动+点击）
    fn click(&self, x: i32, y: i32) -> Result<(), AppError>;

    /// 鼠标右键单击（移动+点击）
    fn right_click_at(&self, x: i32, y: i32) -> Result<(), AppError>;

    /// 鼠标左键双击
    fn double_click(&self, x: i32, y: i32) -> Result<(), AppError>;

    /// 鼠标左键单击（精确版，无随机偏移）
    fn click_exact(&self, x: i32, y: i32) -> Result<(), AppError>;

    /// 鼠标已经就位，直接点击（不再叠菲茨延迟）
    ///
    /// `click` 和 `click_exact` 都会按菲茨定律等一段"瞄准时间"，那段距离取的是
    /// **当前光标 → 目标**。调用方要是已经先用贝塞尔把光标挪到了目标上，
    /// 这个距离恒为 0，菲茨定律就退化成一段固定停顿（模块里最有依据的一条规律白写了）。
    ///
    /// 所以让"知道鼠标从哪儿来、路上花了多久"的调用方自己把时间付掉，
    /// 付完再来这里点——否则同一条规律会被算两遍，第二遍还是那个退化版本。
    ///
    /// - `precise=false`: 带 ±2px 随机抖动（普通波次）
    /// - `precise=true` : 精确落点（最后一波）
    ///
    /// 默认实现只用低层原语拼装（移动 → 按下 → 停顿 → 抬起），
    /// 硬件盒子和软件模拟因此自动共享同一套行为。
    fn click_settled(&self, x: i32, y: i32, precise: bool) -> Result<(), AppError> {
        if precise {
            self.move_mouse_exact(x, y)?;
        } else {
            self.move_mouse(x, y)?;
        }

        self.left_down()?;
        self.random_delay_range(80, 200);
        self.left_up()?;
        self.random_delay_range(100, 300);
        Ok(())
    }

    /// 鼠标左键双击（精确版）
    fn double_click_exact(&self, x: i32, y: i32) -> Result<(), AppError>;

    /// 鼠标左键三击
    fn triple_click(&self, x: i32, y: i32) -> Result<(), AppError>;

    /// 贝塞尔曲线移动鼠标
    fn move_mouse_bezier(&self, start_x: i32, start_y: i32, end_x: i32, end_y: i32) -> Result<(), AppError>;

    /// 屏幕分辨率（宽, 高）
    ///
    /// 用来把拟人化算出来的坐标（比如过冲点）夹进屏幕范围，
    /// 免得越界坐标喂到底层：软件版会被系统截断、硬件版可能直接报错。
    fn screen_size(&self) -> (i32, i32);

    /// 过冲回拉：先沿原方向冲到 overshoot 点，再从那里回拉到目标点
    ///
    /// 默认实现组合两次 move_mouse_bezier，因此自动继承贝塞尔开关——
    /// 关掉贝塞尔时两段各自退化成直线，行为依然成立。
    fn move_mouse_overshoot(
        &self,
        start_x: i32,
        start_y: i32,
        overshoot_x: i32,
        overshoot_y: i32,
        end_x: i32,
        end_y: i32,
    ) -> Result<(), AppError> {
        self.move_mouse_bezier(start_x, start_y, overshoot_x, overshoot_y)?;
        self.move_mouse_bezier(overshoot_x, overshoot_y, end_x, end_y)?;
        Ok(())
    }

    /// 鼠标滚轮向上滚动
    fn scroll_up(&self, count: u32, interval_ms: u64) -> Result<(), AppError>;

    /// 鼠标滚轮向下滚动
    fn scroll_down(&self, count: u32, interval_ms: u64) -> Result<(), AppError>;

    /// 键盘按键（GameKey枚举）
    fn press_key(&self, key: GameKey) -> Result<(), AppError>;

    /// 按下并松开Tab键
    fn press_tab(&self) -> Result<(), AppError>;

    /// 长按指定按键
    fn hold_key(&self, key: GameKey, hold_ms: u64) -> Result<(), AppError>;

    /// 鼠标拖动
    fn drag(&self, start_x: i32, start_y: i32, end_x: i32, end_y: i32, steps: u32) -> Result<(), AppError>;

    /// 鼠标拖动（可自定义每步等待时间）
    fn drag_with_delay(&self, start_x: i32, start_y: i32, end_x: i32, end_y: i32, steps: u32, step_delay_ms: u64) -> Result<(), AppError>;

    /// 点击指定坐标并按指定键
    fn click_and_key(&self, x: i32, y: i32, key: GameKey) -> Result<(), AppError>;

    /// 快速连续点击
    fn rapid_click(&self, x: i32, y: i32, count: u32, interval_ms: u64) -> Result<(), AppError>;

    /// 发送键盘事件（底层）
    fn send_key_event(&self, vk_code: u16, key_up: bool) -> Result<(), AppError>;

    /// 手机画面来源（只有 ADB 无窗口模式有）
    ///
    /// 截图模块会优先用它；返回 None 就按老办法截窗口。
    fn frame_source(
        &self,
    ) -> Option<std::sync::Arc<crate::capture::frame_source::FrameSource>> {
        None
    }
}

// ============================================================
// 输入实例
// ============================================================

/// 创建 ADB 控制输入（本项目唯一的输入方式）
pub fn create_adb_input(
    wm: crate::window::window_manager::WindowManager,
    base_delay_ms: u64,
) -> Result<std::sync::Arc<dyn InputProvider>, AppError> {
    log::info!("创建 ADB 控制输入（不占用电脑鼠标）");
    let adb = adb::AdbInput::new(wm, base_delay_ms)?;
    log::info!("✓ ADB 控制输入创建成功");
    Ok(std::sync::Arc::new(adb))
}

// ============================================================
// 测试
// ============================================================

#[cfg(test)]
mod tests {
    use super::*;

    /// 按键清单必须一个不漏
    ///
    /// 下面这个 `match` 把每个按键都写了一遍，没有兜底分支：
    /// 将来谁往 `GameKey` 里加了新按键，这里会直接编译不过，
    /// 逼着他回头看 `GameKey::ALL` 要不要跟着改。
    ///
    /// 为什么要这么较真？因为 `ALL` 是"脚本会不会按到全局停止键"
    /// 那条检查的唯一依据，漏一个按键，那条检查就白做了。
    /// 这个 `match` 同时给每个按键编了号，编号必须和 `ALL` 里的位置一一对应，
    /// 所以它还顺带保证了 `ALL` 里没有重复、没漏项。
    #[test]
    fn test_all_covers_every_key() {
        fn index_of(key: &GameKey) -> usize {
            match key {
                GameKey::O => 0,
                GameKey::N => 1,
                GameKey::S => 2,
                GameKey::W => 3,
                GameKey::A => 4,
                GameKey::D => 5,
                GameKey::E => 6,
                GameKey::G => 7,
                GameKey::Space => 8,
                GameKey::Tab => 9,
                GameKey::Num1 => 10,
                GameKey::Num2 => 11,
                GameKey::Num3 => 12,
                GameKey::Num4 => 13,
                GameKey::Num5 => 14,
                GameKey::Num6 => 15,
                GameKey::Num7 => 16,
                GameKey::Tilde => 17,
                GameKey::Escape => 18,
            }
        }

        assert_eq!(
            GameKey::ALL.len(),
            index_of(&GameKey::Escape) + 1,
            "ALL 的长度和按键总数对不上"
        );

        for (position, key) in GameKey::ALL.iter().enumerate() {
            assert_eq!(
                index_of(key), position,
                "{:?} 在 ALL 里的位置不对（重复或者放错了）",
                key
            );
        }
    }

}
