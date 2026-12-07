//! 手游（QtScrcpy 投屏）专用的游戏流程
//!
//! 为什么单独一套：手游和端游的"手脚"完全不同。
//!
//! | 要做的事 | 端游 | 手游 |
//! | --- | --- | --- |
//! | 选陷阱 | 按键盘 4/5/6/7 | 点陷阱栏那四张卡片 |
//! | 切上下层 | 按键盘 1/2 | 点左侧「1层」「2层」 |
//! | 开商城 | 按 N | 点购物车 |
//! | 开上帝视角 | 按 O | 点投屏画面上那个圆按钮 |
//! | 看波次 | 按 Tab 开面板 | 左上角一直写着，直接认字 |
//! | 拖地图 | 鼠标拖动 | 一样拖（投屏把拖动翻译成单指滑动） |
//!
//! 骨架上其实是一回事：进游戏 → 选陷阱 → 摆视角 → 按波次放陷阱 → 等结算。
//! 所以这里照着端游那套的流程走，只是每一步都换成点击。
//!
//! 端游那套代码一行没动。底层能力（截图、发鼠标、认字）两边共用。

pub mod boss;
pub mod boss_side;
pub mod config;
pub mod deploy;
pub mod lobby;
pub mod run;
pub mod shop;
pub mod ui_coords;
pub mod view;
pub mod wave;

use crate::error::AppResult;
use crate::input::{GameKey, InputProvider};
use std::sync::Arc;
use std::thread;
use std::time::Duration;

/// 按完 `~` 等多久再干下一件事
const MAPPING_KEY_WAIT_MS: u64 = 300;

/// 手游这边的"手"：按名字点按钮
///
/// 端游发的是按键（按 4 选第一个陷阱），手游全得点坐标。
/// 这个结构把"按钮名字 → 坐标 → 点下去"串起来，
/// 上层只管说"点商城按钮"，不用关心坐标是多少、在哪儿量出来的。
#[derive(Clone)]
pub struct MobileUi {
    /// 界面按钮坐标表
    pub coords: ui_coords::UiCoords,
    /// 发鼠标用的（和端游共用同一套输入）
    pub sim: Arc<dyn InputProvider>,
}

impl MobileUi {
    /// 建一个（顺便把坐标表和当前窗口大小对一下账）
    pub fn new(coords: ui_coords::UiCoords, sim: Arc<dyn InputProvider>) -> Self {
        MobileUi { coords, sim }
    }

    /// 取按钮坐标
    pub fn point(&self, name: &str) -> AppResult<(i32, i32)> {
        self.coords.button(name)
    }

    /// 点一下某个按钮
    pub fn click(&self, name: &str) -> AppResult<()> {
        let (x, y) = self.point(name)?;
        log::debug!("点「{}」({}, {})", name, x, y);
        self.sim.click(x, y)
    }

    /// 双击某个按钮（手游拆陷阱要双击）
    pub fn double_click(&self, name: &str) -> AppResult<()> {
        let (x, y) = self.point(name)?;
        log::debug!("双击「{}」({}, {})", name, x, y);
        self.sim.double_click(x, y)
    }

    /// 按住某个按钮一会儿再松手
    ///
    /// 手游跳过入场动画就是"按住画面别动"。
    pub fn long_press(&self, name: &str, hold_ms: u64) -> AppResult<()> {
        let (x, y) = self.point(name)?;
        self.long_press_at(x, y, hold_ms)
    }

    /// 进/出"键盘鼠标映射模式"
    ///
    /// 手游的键盘操作得靠投屏的映射才转得到手机上：按一下 `~` 进去，
    /// 这时候电脑的按键才会被当成手机上的键，再按一下出来。
    ///
    /// 进和出是同一个键、同一个动作，所以两边都调这一个函数。
    /// **忘了出来是最要命的**：后面所有点击拖动都会走映射，
    /// 表现是"点哪儿都不对"，而且很难联想到是这里没退出。
    pub fn toggle_mapping_mode(&self) -> AppResult<()> {
        log::debug!("切换键盘鼠标映射模式（~）");
        self.sim.press_key(GameKey::Tilde)?;
        thread::sleep(Duration::from_millis(MAPPING_KEY_WAIT_MS));
        Ok(())
    }

    /// 按住某个位置一会儿再松手
    ///
    /// 用来跳过入场动画这类"按住别动"的操作。
    /// 移动走的是**精确**那条路：普通移动会走弧线、落点还带随机偏移，
    /// 那一路的中间过程在游戏看来是"手指在滑"，就不是长按了。
    pub fn long_press_at(&self, x: i32, y: i32, hold_ms: u64) -> AppResult<()> {
        log::debug!("按住 ({}, {}) {}ms", x, y, hold_ms);

        self.sim.move_mouse_exact(x, y)?;
        // 挪过去之后稍微停一下，让游戏先看见"手指落在这儿了"，
        // 紧接着就按下的话，有些游戏会把这两步并成一串拖动
        thread::sleep(Duration::from_millis(120));

        self.sim.left_down()?;

        // 按住的过程中光标一直待着不动，一挪就成滑动而不是长按了
        thread::sleep(Duration::from_millis(hold_ms));

        self.sim.left_up()
    }
}
