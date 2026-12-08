//! 手游地图配置
//!
//! 和端游那份（`MapConfig`）长得像，但字段是按手游的做法来的：
//!
//! - 陷阱用**序号 1~4**，不是键盘 4/5/6/7
//!   （手游点的是陷阱栏那四张卡片，从左到右、从上到下数）
//! - 波次里记的是"第几个陷阱 + 放在地图哪个位置"
//! - 不用记"分类按钮在哪"：分类在全局的 `config/mobile/ui_coords.json` 里
//!
//! 这些坐标由 `tools/map_coord_recorder.py`（手游模式）量出来。

use crate::error::{AppError, AppResult};
use serde::Deserialize;

/// 手游的一张地图
#[derive(Debug, Clone, Deserialize)]
pub struct MobileMapConfig {
    /// 地图名（界面上显示用）
    pub map_name: String,
    /// 难度（手游目前只走炼狱）
    #[serde(default)]
    pub difficulty: String,
    /// BOSS 名字（用它判断这一局结束了没有）
    #[serde(default)]
    pub boss_name: Option<String>,
    /// 打到第几波算完
    pub final_wave: u32,
    /// 这局要切到第几层（0=不用切，1=一层，2=二层）
    #[serde(default)]
    pub level: u32,
    /// 连打几局
    #[serde(default = "default_repeat_count")]
    pub repeat_count: u32,
    /// 这局输了怎么办（continue/stop/retry）
    #[serde(default = "default_on_failure")]
    pub on_failure: String,
    /// 商城里要选的陷阱
    #[serde(default)]
    pub traps: Vec<MobileTrapPick>,
    /// 进场之后让角色做点什么（走两步、跳一下之类）
    ///
    /// 和端游那份配置一模一样：手游这边靠投屏的"键盘映射"把按键转给手机，
    /// 所以按键写法不变，只是外面要包一层进/出映射模式。
    #[serde(default)]
    pub character_actions: Vec<crate::core::character_action::ActionConfig>,
    /// 每一波往哪儿放什么
    #[serde(default)]
    pub waves: Vec<MobileWave>,

    /// 最后一波 BOSS 从左侧还是右侧出口出现（只有需要二选一的地图才写）
    #[serde(default)]
    pub boss_side: Option<BossSideConfig>,
}

/// 商城里要选的一个陷阱
#[derive(Debug, Clone, Deserialize)]
pub struct MobileTrapPick {
    /// 放进陷阱栏第几格（1~4）
    pub slot: u32,
    /// 陷阱名字（在商城里认这几个字）
    pub name: String,
    /// 属于哪个分类（地面/墙壁/屋顶）
    pub category: String,
}

/// 一波的配置
///
/// 字段和端游那份基本一一对应，动作顺序也一样（切层 → 切入口 → 清空重选
/// → 升级 → 放置 → 跳过准备 → 跳BOSS动画）。端游每一步是按键，手游是点坐标。
#[derive(Debug, Clone, Deserialize)]
pub struct MobileWave {
    /// 第几波
    pub wave: u32,

    /// 这一波要切到第几层（1=一层，2=二层，不填=不切）
    ///
    /// 端游按 1/2 键，手游点左边那两个「1层」「2层」按钮。
    #[serde(default)]
    pub switch_level: Option<u32>,

    /// 这一波切换出怪入口：点这个位置→往右挪一点点→再点一下
    #[serde(default)]
    pub switch_entrance: Option<MobilePoint>,

    /// 这一波要先清掉哪几格陷阱（1~4），清完用 select_traps 里的重新选
    ///
    /// 端游是开商店右键点陷阱图标；手游是开商店双击右侧那栏对应的卡片。
    #[serde(default)]
    pub clear_traps: Vec<u32>,

    /// 这一波走"一键清空"（点商店右下角那个按钮）
    ///
    /// 和 clear_traps 是两条路：一个是拆掉指定几格，一个是全拆。
    /// 手游这两个是不同的按钮，所以分开写。
    #[serde(default)]
    pub clear_all: bool,

    /// 清空之后重新选哪些陷阱（和顶层的 traps 写法一样）
    #[serde(default)]
    pub select_traps: Vec<MobileTrapPick>,

    /// 这一波要拆掉哪些建筑
    #[serde(default)]
    pub dismantles: Vec<MobileDismantle>,

    /// 这一波要升哪些建筑
    #[serde(default)]
    pub upgrades: Vec<MobileUpgrade>,

    /// 这一波要放的建筑
    #[serde(default)]
    pub buildings: Vec<MobileBuilding>,

    /// 这一波之后的持续补建（一般配在最后一波）
    #[serde(default)]
    pub deploy_loop: Option<MobileDeployLoop>,

    /// 这一波放完之后要不要跳一次 BOSS 入场动画
    ///
    /// 最后一波无条件跳（和端游一样）；其它波次填 true 才跳。
    #[serde(default)]
    pub skip_boss_entrance: Option<bool>,

    /// BOSS 左右随机出口的二选一方案
    ///
    /// 只有写了这个字段的波次才会先判断出口，再套用左边或右边的配置。
    /// 检测参数在地图根部的 `boss_side` 里。
    #[serde(default)]
    pub variants: Option<BossSideVariants>,
}

impl MobileWave {
    /// 把某一侧方案里写了的字段覆盖到这一波上
    ///
    /// 没写的字段保持原样；`variants` 自己会被清掉，避免运行时递归。
    pub fn apply_variant(&mut self, plan: &MobileWaveOverride) {
        if let Some(value) = plan.switch_level {
            self.switch_level = Some(value);
        }
        if let Some(value) = plan.switch_entrance {
            self.switch_entrance = Some(value);
        }
        if let Some(value) = &plan.clear_traps {
            self.clear_traps = value.clone();
        }
        if let Some(value) = plan.clear_all {
            self.clear_all = value;
        }
        if let Some(value) = &plan.select_traps {
            self.select_traps = value.clone();
        }
        if let Some(value) = &plan.dismantles {
            self.dismantles = value.clone();
        }
        if let Some(value) = &plan.upgrades {
            self.upgrades = value.clone();
        }
        if let Some(value) = &plan.buildings {
            self.buildings = value.clone();
        }
        if let Some(value) = &plan.deploy_loop {
            self.deploy_loop = Some(value.clone());
        }
        if let Some(value) = plan.skip_boss_entrance {
            self.skip_boss_entrance = Some(value);
        }
        self.variants = None;
    }
}

/// 最后一波左右出口的两套方案
#[derive(Debug, Clone, Deserialize)]
pub struct BossSideVariants {
    /// BOSS 从左边出口出现时用的方案
    pub left: MobileWaveOverride,
    /// BOSS 从右边出口出现时用的方案
    pub right: MobileWaveOverride,
}

/// 覆盖某一波的部分字段
///
/// 用 `Option` 是为了区分「没写」和「写了空数组/0/false」：
/// 没写的字段沿用基础波次，写了的字段才覆盖。
#[derive(Debug, Clone, Deserialize, Default)]
pub struct MobileWaveOverride {
    /// 波次号（只用来校验，确认两套方案没抄错波）
    #[serde(default)]
    pub wave: Option<u32>,
    #[serde(default)]
    pub switch_level: Option<u32>,
    #[serde(default)]
    pub switch_entrance: Option<MobilePoint>,
    #[serde(default)]
    pub clear_traps: Option<Vec<u32>>,
    #[serde(default)]
    pub clear_all: Option<bool>,
    #[serde(default)]
    pub select_traps: Option<Vec<MobileTrapPick>>,
    #[serde(default)]
    pub dismantles: Option<Vec<MobileDismantle>>,
    #[serde(default)]
    pub upgrades: Option<Vec<MobileUpgrade>>,
    #[serde(default)]
    pub buildings: Option<Vec<MobileBuilding>>,
    #[serde(default)]
    pub deploy_loop: Option<MobileDeployLoop>,
    #[serde(default)]
    pub skip_boss_entrance: Option<bool>,
}

/// BOSS 出口检测参数
#[derive(Debug, Clone, Deserialize)]
pub struct BossSideConfig {
    /// 开不开；写了 `variants` 就必须开
    #[serde(default)]
    pub enabled: bool,
    /// 连续看几帧
    #[serde(default = "default_boss_samples")]
    pub samples: u32,
    /// 每帧间隔（毫秒）
    #[serde(default = "default_boss_interval")]
    pub interval_ms: u64,
    /// 红色色块面积下限
    #[serde(default = "default_boss_min_area")]
    pub min_area: u32,
    /// 红色色块面积上限
    #[serde(default = "default_boss_max_area")]
    pub max_area: u32,
    /// 色块长宽比下限
    #[serde(default = "default_boss_min_aspect")]
    pub min_aspect: f32,
    /// 色块长宽比上限
    #[serde(default = "default_boss_max_aspect")]
    pub max_aspect: f32,
    /// 只看画面上方多大比例，避开底部 HUD
    #[serde(default = "default_boss_search_y")]
    pub search_y_ratio: f32,
    /// 赢的一侧至少是另一侧多少倍，避免模棱两可
    #[serde(default = "default_boss_win_margin")]
    pub win_margin: f32,
    /// 检测不出来时怎么办
    #[serde(default)]
    pub fallback: BossSideFallback,
    /// 测试用：强制走某一边，跳过检测
    #[serde(default)]
    pub force_side: Option<BossSide>,
}

/// BOSS 从哪一侧出口出现
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum BossSide {
    Left,
    Right,
}

impl BossSide {
    pub fn name(self) -> &'static str {
        match self {
            BossSide::Left => "左",
            BossSide::Right => "右",
        }
    }
}

/// 检测失败时的兜底策略
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize, Default)]
#[serde(rename_all = "lowercase")]
pub enum BossSideFallback {
    /// 停下来，不赌
    #[default]
    Stop,
    /// 强行按左边跑（不推荐）
    Left,
    /// 强行按右边跑（不推荐）
    Right,
}

fn default_boss_samples() -> u32 {
    3
}

fn default_boss_interval() -> u64 {
    250
}

fn default_boss_min_area() -> u32 {
    300
}

fn default_boss_max_area() -> u32 {
    4000
}

fn default_boss_min_aspect() -> f32 {
    0.5
}

fn default_boss_max_aspect() -> f32 {
    2.0
}

fn default_boss_search_y() -> f32 {
    0.7
}

fn default_boss_win_margin() -> f32 {
    1.5
}

/// 后期部署：最后一波之后的持续补建
///
/// 最后一波的 BOSS 会一路拆你的建筑，所以放完不能就撒手——得隔一会儿
/// 把被拆的补回来，一直补到 BOSS 倒下为止。和端游玩法一样。
#[derive(Debug, Clone, Deserialize)]
pub struct MobileDeployLoop {
    /// 开不开
    #[serde(default)]
    pub enabled: bool,
    /// 多久补一轮（毫秒）
    #[serde(default = "default_deploy_interval")]
    pub deploy_interval_ms: u64,
    /// 多久查一次 BOSS 还在不在（毫秒）
    ///
    /// 放建筑之前要查：BOSS 一倒下就该立刻停手，不然这一轮剩下的建筑
    /// 还会照放——等于对局都结束了还在往结算画面上点鼠标，容易误触。
    /// 但也不能每放一个都查，认一次字要一秒，太费时间。
    #[serde(default = "default_deploy_check_interval")]
    pub check_interval_ms: u64,
    /// 要反复补的建筑（位置和安放时那套一样）
    pub buildings: Vec<MobileBuilding>,
}

fn default_deploy_interval() -> u64 {
    5000
}

fn default_deploy_check_interval() -> u64 {
    5000
}

/// 拆掉一个建筑
///
/// 配置里记的是**建筑自己的位置**（和安放时用的那个坐标一样），
/// 红按钮的位置由脚本自己算——它就在建筑左下方一个固定距离处，
/// 不用另外量。
#[derive(Debug, Clone, Deserialize)]
pub struct MobileDismantle {
    /// 建筑的位置（客户区坐标）
    pub map_x: i32,
    /// 同上，纵坐标
    pub map_y: i32,
    /// 拆它之前要先把地图拖成什么样
    #[serde(default)]
    pub scrolls: Vec<ScrollStep>,
}

/// 一个位置（客户区坐标）
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
pub struct MobilePoint {
    /// 横坐标
    pub x: i32,
    /// 纵坐标
    pub y: i32,
}

/// 升级一格陷阱
#[derive(Debug, Clone, Deserialize)]
pub struct MobileUpgrade {
    /// 陷阱栏第几格（1~4）
    pub slot: u32,
    /// 升几次
    #[serde(default = "default_upgrade_times")]
    pub times: u32,
}

fn default_upgrade_times() -> u32 {
    1
}

/// 一次放置：把第几个陷阱放到地图的哪个位置
#[derive(Debug, Clone, Deserialize)]
pub struct MobileBuilding {
    /// 陷阱栏第几格（1~4）
    pub slot: u32,
    /// 地图坐标（相对全图左上角，含滚动偏移）
    pub map_x: i32,
    /// 同上，纵坐标
    pub map_y: i32,
    /// 放它之前要先把地图拖成什么样
    #[serde(default)]
    pub scrolls: Vec<ScrollStep>,
    /// 放下之前先等一会儿（毫秒）
    #[serde(default)]
    pub place_delay: Option<u64>,
    /// 放这个的时候要双击
    ///
    /// 手游里有些陷阱点一下只是"选中看一眼"，得再点一下才真放下去。
    /// 具体哪几格由记录工具在开头问一次，然后写进每一条里。
    #[serde(default)]
    pub double_click: bool,

    /// 放完这一个之后点一下"跳过准备时间"
    ///
    /// 端游是放完按 G 键（配置里那个 finish_key），手游没键盘可按，
    /// 改点画面中间那个固定的位置。
    ///
    /// 标了这个的话，这一波末尾那次统一的"跳过准备"就**不再点**了——
    /// 否则同一件事做两遍，多出来的那一下可能按到别的东西上。
    #[serde(default)]
    pub finish: bool,
    /// 备注（量坐标时随手写的，脚本不看）
    #[serde(default)]
    #[allow(dead_code)]
    pub note: Option<String>,
}

/// 拖一下地图
#[derive(Debug, Clone, Deserialize)]
pub struct ScrollStep {
    /// 往哪边滚
    ///
    /// - `down` / `up`：上下一整段
    /// - `down_half` / `up_half`：上下只走半段。一整段有时候滚过头，
    ///   想放的位置反而跑到屏幕外去了，用这个微调
    /// - `left` / `right`：左右滚（`left` 是往左滚、露出右半区，叫法和端游一致）
    pub direction: String,
    /// 拖几次
    #[serde(default = "default_scroll_times")]
    pub times: u32,
}

fn default_scroll_times() -> u32 {
    1
}

/// 陷阱栏只有 4 格，写别的一律拦下来
///
/// 这种错配到跑起来才知道的话，表现会是"点了半天没反应"，
/// 很难倒推回配置写错了。
fn check_slot(slot: u32, where_: &str, part: &str) -> AppResult<()> {
    if (1..=4).contains(&slot) {
        return Ok(());
    }

    Err(AppError::ConfigFormatError {
        field: format!("{} 的 {}", where_, part),
        reason: format!("陷阱栏只有 4 格，这里只能是 1~4，现在是 {}", slot),
    })
}

fn default_repeat_count() -> u32 {
    1
}

fn default_on_failure() -> String {
    "continue".to_string()
}

impl MobileMapConfig {
    /// 从文件读一张地图
    pub fn load(path: &str) -> AppResult<Self> {
        let text = std::fs::read_to_string(path).map_err(|e| AppError::ConfigLoadFailed {
            path: path.to_string(),
            reason: e.to_string(),
        })?;

        let config: MobileMapConfig =
            serde_json::from_str(&text).map_err(|e| AppError::ConfigLoadFailed {
                path: path.to_string(),
                reason: format!("文件内容读不懂：{}", e),
            })?;

        config.check()?;
        Ok(config)
    }

    /// 给录制器等外部入口用的完整校验
    pub fn validate(&self) -> AppResult<()> {
        self.check()
    }

    /// 自查一遍，把明显配错的地方在开跑之前就说出来
    fn check(&self) -> AppResult<()> {
        for trap in &self.traps {
            check_slot(trap.slot, &self.map_name, "traps 里")?;
        }

        for wave in &self.waves {
            let where_ = format!("{} 第 {} 波", self.map_name, wave.wave);

            for building in &wave.buildings {
                check_slot(building.slot, &where_, "buildings 里")?;
            }

            for upgrade in &wave.upgrades {
                check_slot(upgrade.slot, &where_, "upgrades 里")?;
            }

            for slot in &wave.clear_traps {
                check_slot(*slot, &where_, "clear_traps 里")?;
            }

            match wave.switch_level {
                None | Some(0) | Some(1) | Some(2) => {}
                Some(other) => {
                    return Err(AppError::ConfigFormatError {
                        field: format!("{} 的 switch_level", where_),
                        reason: format!("层次只有 1 层和 2 层，现在是 {}", other),
                    })
                }
            }

            if let Some(variants) = &wave.variants {
                if self.boss_side.as_ref().map(|c| c.enabled) != Some(true) {
                    return Err(AppError::ConfigFormatError {
                        field: format!("{} 的 variants", where_),
                        reason: "写了左右两套方案，但地图根部没有开启 boss_side 检测".to_string(),
                    });
                }

                for (side, plan) in [("left", &variants.left), ("right", &variants.right)] {
                    let side_where = format!("{} 的 {} 方案", where_, side);

                    if let Some(w) = plan.wave {
                        if w != wave.wave {
                            return Err(AppError::ConfigFormatError {
                                field: format!("{} 的 wave", side_where),
                                reason: format!(
                                    "这里写的是第 {} 波，但外层是第 {} 波",
                                    w, wave.wave
                                ),
                            });
                        }
                    }

                    match plan.switch_level {
                        None | Some(0) | Some(1) | Some(2) => {}
                        Some(other) => {
                            return Err(AppError::ConfigFormatError {
                                field: format!("{} 的 switch_level", side_where),
                                reason: format!("层次只有 1 层和 2 层，现在是 {}", other),
                            })
                        }
                    }

                    if let Some(buildings) = &plan.buildings {
                        for building in buildings {
                            check_slot(building.slot, &side_where, "buildings 里")?;
                        }
                    }
                    if let Some(upgrades) = &plan.upgrades {
                        for upgrade in upgrades {
                            check_slot(upgrade.slot, &side_where, "upgrades 里")?;
                        }
                    }
                    if let Some(slots) = &plan.clear_traps {
                        for slot in slots {
                            check_slot(*slot, &side_where, "clear_traps 里")?;
                        }
                    }
                    if let Some(loop_config) = &plan.deploy_loop {
                        for building in &loop_config.buildings {
                            check_slot(building.slot, &side_where, "deploy_loop 里")?;
                        }
                    }
                }
            }
        }

        if let Some(cfg) = &self.boss_side {
            if cfg.samples == 0 {
                return Err(AppError::ConfigFormatError {
                    field: format!("{} 的 boss_side.samples", self.map_name),
                    reason: "采样帧数不能是 0".to_string(),
                });
            }
            if cfg.min_area == 0 || cfg.min_area > cfg.max_area {
                return Err(AppError::ConfigFormatError {
                    field: format!("{} 的 boss_side 面积范围", self.map_name),
                    reason: format!(
                        "min_area 必须大于 0 且不大于 max_area，现在是 {}..{}",
                        cfg.min_area, cfg.max_area
                    ),
                });
            }
            if !(0.0 < cfg.search_y_ratio && cfg.search_y_ratio <= 1.0) {
                return Err(AppError::ConfigFormatError {
                    field: format!("{} 的 boss_side.search_y_ratio", self.map_name),
                    reason: format!("必须在 0~1 之间，现在是 {}", cfg.search_y_ratio),
                });
            }
            if cfg.min_aspect <= 0.0
                || cfg.max_aspect <= 0.0
                || cfg.min_aspect > cfg.max_aspect
            {
                return Err(AppError::ConfigFormatError {
                    field: format!("{} 的 boss_side 长宽比范围", self.map_name),
                    reason: format!(
                        "min_aspect 必须大于 0 且不大于 max_aspect，现在是 {}..{}",
                        cfg.min_aspect, cfg.max_aspect
                    ),
                });
            }
            if cfg.win_margin < 1.0 {
                return Err(AppError::ConfigFormatError {
                    field: format!("{} 的 boss_side.win_margin", self.map_name),
                    reason: format!("至少是 1.0，现在是 {}", cfg.win_margin),
                });
            }
        }

        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample_json() -> &'static str {
        r#"{
          "map_name": "银河战舰",
          "difficulty": "炼狱",
          "final_wave": 9,
          "traps": [{"slot": 1, "name": "自修复磁暴塔", "category": "地面"}],
          "waves": [
            {"wave": 1, "buildings": [
              {"slot": 1, "map_x": 573, "map_y": 803,
               "scrolls": [{"direction": "down", "times": 1}]}
            ]}
          ]
        }"#
    }

    #[test]
    fn test_parse_minimal_config() {
        let config: MobileMapConfig = serde_json::from_str(sample_json()).unwrap();

        assert_eq!(config.map_name, "银河战舰");
        assert_eq!(config.final_wave, 9);
        // 没写的字段要有兜底值，不能因为少写一项就整份读不进来
        assert_eq!(config.repeat_count, 1);
        assert_eq!(config.on_failure, "continue");
        assert_eq!(config.level, 0);
        assert_eq!(config.waves[0].buildings[0].map_y, 803);
        assert_eq!(config.waves[0].buildings[0].scrolls[0].direction, "down");
    }

    #[test]
    fn test_scroll_times_defaults_to_one() {
        let json = r#"{"map_name":"x","final_wave":1,
                       "waves":[{"wave":1,"buildings":[
                         {"slot":1,"map_x":1,"map_y":1,"scrolls":[{"direction":"up"}]}]}]}"#;
        let config: MobileMapConfig = serde_json::from_str(json).unwrap();

        assert_eq!(config.waves[0].buildings[0].scrolls[0].times, 1);
    }

    /// 一波里所有能配的东西都要读得进来
    ///
    /// 这条盯的是"记录工具写出来的格式"和"脚本读的格式"对得上：
    /// 工具那边加了字段、这边忘了加，就会是这条红，
    /// 而不是等真跑起来才发现某一波的动作被悄悄跳过了。
    #[test]
    fn test_parse_wave_with_everything() {
        let json = r#"{
          "map_name": "x", "final_wave": 9,
          "waves": [{
            "wave": 3,
            "switch_level": 2,
            "switch_entrance": {"x": 300, "y": 400},
            "clear_traps": [2, 4],
            "clear_all": false,
            "select_traps": [{"slot": 2, "name": "防空导弹", "category": "地面"}],
            "upgrades": [{"slot": 3, "times": 1}],
            "dismantles": [{"map_x": 900, "map_y": 400, "scrolls": []}],
            "skip_boss_entrance": true,
            "buildings": [{"slot": 3, "map_x": 570, "map_y": 321,
                           "scrolls": [{"direction": "up", "times": 1}]}],
            "deploy_loop": {
              "enabled": true,
              "deploy_interval_ms": 5000,
              "buildings": [{"slot": 3, "map_x": 570, "map_y": 321, "scrolls": []}]
            }
          }]
        }"#;

        let config: MobileMapConfig = serde_json::from_str(json).unwrap();
        let wave = &config.waves[0];

        assert_eq!(wave.switch_level, Some(2));
        assert_eq!(wave.switch_entrance.unwrap().x, 300);
        assert_eq!(wave.clear_traps, vec![2, 4]);
        assert!(!wave.clear_all);
        assert_eq!(wave.select_traps[0].slot, 2);
        assert_eq!(wave.upgrades[0].times, 1);
        assert_eq!(wave.dismantles[0].map_x, 900);
        assert_eq!(wave.skip_boss_entrance, Some(true));
        assert_eq!(wave.buildings[0].map_y, 321);
        assert_eq!(
            wave.deploy_loop.as_ref().unwrap().deploy_interval_ms,
            5000
        );
    }

    /// 后期部署不开的时候，间隔要给个兜底值
    #[test]
    fn test_deploy_loop_interval_defaults() {
        let json = r#"{"map_name":"x","final_wave":9,
                       "waves":[{"wave":9,
                         "deploy_loop":{"enabled":true,"buildings":[]}}]}"#;
        let config: MobileMapConfig = serde_json::from_str(json).unwrap();

        assert_eq!(
            config.waves[0].deploy_loop.as_ref().unwrap().deploy_interval_ms,
            5000
        );
    }

    /// 升级不填次数就是升一次
    #[test]
    fn test_upgrade_times_defaults_to_one() {
        let json = r#"{"map_name":"x","final_wave":1,
                       "waves":[{"wave":1,"upgrades":[{"slot":2}]}]}"#;
        let config: MobileMapConfig = serde_json::from_str(json).unwrap();

        assert_eq!(config.waves[0].upgrades[0].times, 1);
    }

    /// 什么都没配的一波，所有可选字段都要有安全的默认值
    ///
    /// 记录工具对空的东西是不写出来的，所以这些默认值必须成立，
    /// 不然"只放陷阱的一波"会整份读不进来。
    #[test]
    fn test_bare_wave_has_safe_defaults() {
        let config: MobileMapConfig = serde_json::from_str(sample_json()).unwrap();
        let wave = &config.waves[0];

        assert_eq!(wave.switch_level, None);
        assert!(wave.switch_entrance.is_none());
        assert!(wave.clear_traps.is_empty());
        assert!(!wave.clear_all);
        assert!(wave.upgrades.is_empty());
        assert_eq!(wave.skip_boss_entrance, None);
    }

    /// 陷阱栏只有 4 格，写了 5 要当场拦下来
    ///
    /// 这种错配到跑起来才知道的话，表现会是"点了半天没反应"，
    /// 很难倒推回配置写错了。
    #[test]
    fn test_slot_out_of_range_is_rejected() {
        let json = r#"{"map_name":"x","final_wave":1,
                       "traps":[{"slot":5,"name":"某某","category":"地面"}],
                       "waves":[]}"#;
        let config: MobileMapConfig = serde_json::from_str(json).unwrap();

        let err = config.check().unwrap_err();
        assert!(format!("{}", err).contains("1~4"), "{}", err);
    }

    /// 左右出口的第九波：两套方案能读进来，并能覆盖公共字段
    #[test]
    fn test_boss_side_variants_parse_and_apply() {
        let json = r#"{
          "map_name":"测试图",
          "final_wave":9,
          "boss_side":{"enabled":true,"force_side":"left"},
          "waves":[{
            "wave":9,
            "upgrades":[{"slot":1,"times":1}],
            "variants":{
              "left":{
                "wave":9,
                "buildings":[{"slot":2,"map_x":100,"map_y":200,"scrolls":[]}],
                "deploy_loop":{"enabled":true,"buildings":[
                  {"slot":2,"map_x":100,"map_y":200,"scrolls":[],"double_click":true}
                ]}
              },
              "right":{
                "wave":9,
                "buildings":[{"slot":3,"map_x":300,"map_y":400,"scrolls":[]}]
              }
            }
          }]
        }"#;

        let config: MobileMapConfig = serde_json::from_str(json).unwrap();
        config.check().unwrap();

        let wave = &config.waves[0];
        let variants = wave.variants.as_ref().unwrap();
        assert_eq!(config.boss_side.as_ref().unwrap().force_side, Some(BossSide::Left));

        let mut effective = wave.clone();
        effective.apply_variant(&variants.left);
        assert_eq!(effective.buildings[0].slot, 2);
        assert!(effective.deploy_loop.is_some());
        assert_eq!(effective.upgrades[0].slot, 1, "外层升级要保留");
        assert!(effective.variants.is_none(), "套用后不能再留分支，避免递归");
    }

    /// 蔷薇庄园的第九波左右分支要能通过完整校验
    #[test]
    fn test_real_rose_map_loads() {
        let config = MobileMapConfig::load("config/mobile/map/蔷薇庄园.json")
            .expect("蔷薇庄园配置读不进来");

        assert_eq!(config.final_wave, 9);
        let wave9 = config.waves.iter().find(|w| w.wave == 9).unwrap();
        let variants = wave9.variants.as_ref().unwrap();
        assert!(!variants.left.buildings.as_ref().unwrap().is_empty());
        assert!(!variants.right.buildings.as_ref().unwrap().is_empty());
        assert!(config.boss_side.as_ref().unwrap().enabled);
    }

    /// 仓库里那张真图要能读进来（防止手改配置时把格式写坏）
    #[test]
    fn test_real_ship_map_loads() {
        let config = MobileMapConfig::load("config/mobile/map/银河战舰.json")
            .expect("仓库里的手游地图配置读不进来");

        assert_eq!(config.map_name, "银河战舰");
        assert_eq!(config.traps.len(), 4);
        assert_eq!(config.traps[0].slot, 1);
    }
}
