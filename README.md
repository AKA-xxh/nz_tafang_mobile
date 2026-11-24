# 逆战：未来 塔防手游自动化脚本（ADB 控制）

基于 Rust 的《逆战：未来》塔防模式手游自动化脚本。不读取游戏内存、不修改游戏数据，只通过截屏识别和 ADB 触摸完成：进图 → 选陷阱 → 按波次放陷阱 / 拆 / 升级 → 后期补建 → 结算退回。

> 本项目是原 PC/手游混合项目里「手游端」的独立版本，只保留 **ADB 控制**。软件模拟、硬件盒子、端游模式都不在。

## 为什么只用 ADB

- 电脑鼠标完全不动，可以同时办公
- 不需要 QtScrcpy 投屏窗口，也没有“窗口最小化就截不到画面”的问题
- 二指缩放、WASD 角色移动、空格跳跃都通过 ADB 触摸实现
- 手机可以用 USB 连着，也可以连上 Wi-Fi 后拔线

> 模拟器提醒：《逆战：未来》官方目前不支持 PC 模拟器，ACE 会在登录/进场时拦截。雷电、MuMu、腾讯手游助手都会被检测。程序里虽然保留了雷电窗口抓图支持，但游戏本身进不去，请不要把模拟器当作生产环境。

## 功能

- **手游全流程**：进图、切图、商城认字选陷阱、上帝视角、按波次放陷阱、拆建、升级、后期补建、结算退回
- **设备自动识别**：后台每 2 秒扫一次 adb，插上手机/连上 Wi-Fi 自动出现在下拉框
- **Wi-Fi 连接**：USB 一键开启无线（读 IP、tcpip、connect）、连接、断开；任务开始前自动重连一次
- **多地图轮换**：上一局和这一局不是同一张图时自动切图
- **安放速度可调**：界面滑块调节安放、升级、拆除之间的停顿
- **全局紧急停止**：任意窗口按 `F12` 立即停止
- **纯外部操作**：不读内存、不注入、不改游戏文件

## 环境要求

- Windows 10 / Windows 11
- Rust Stable 工具链
- Python 3.x，且 `PATH` 里有 `python`
- 安卓手机，开启「开发者选项」和「USB 调试」，用数据线连电脑并授权
- `adb` 和 `tools/scrcpy-server`（adb 可以放在 `tools/adb.exe`，也可以用 QtScrcpy 自带的，或者放进系统 PATH）
- 手机横屏进游戏，画面完整、无黑边
- 内部坐标按 **1904 × 857**（20:9）量。同样是 20:9 的手机换分辨率不用重录；非 20:9（16:9、21:9）需要重新录坐标和识别框

### Python 依赖

```bash
# 快速 OCR：商城、地图列表
pip install rapidocr-onnxruntime

# 认准那套：波次、层按钮、BOSS 名，必须装
pip install paddleocr paddlepaddle

# 数值计算、临时图、录制工具
pip install numpy Pillow pyautogui
```

也可以直接：

```bash
pip install -r requirements.txt
```

## 快速开始

```bash
git clone <项目地址>
cd nz_td_mobile
cargo build --release
```

1. 手机开 USB 调试，插线，手机上点「允许调试」
2. 游戏里进塔防模式，选好地图，**停在关卡选择界面**（右上角有「经典模式」）
3. 运行 `target/release/nz_td_mobile.exe` 或 `cargo run --release`
4. 在设备下拉框里选中手机（只有一台会自动选），选地图，点「▶ 开始」

不需要打开 QtScrcpy，也不需要投屏窗口。只有重新录坐标时才需要它。

## 设备自动识别与 Wi-Fi

设备号不用手抄。程序后台每 2 秒跑一次 `adb devices -l`，下拉框里会列出：

- `381QYFD4225M8（USB）`：数据线连着的手机
- `192.168.1.5:5555（Wi-Fi）`：已经连上的无线设备
- `emulator-5554（模拟器）`：模拟器（游戏会拦，不建议）

换了手机、插了第二台，列表会自动更新；点「刷新」可以立刻重扫。当前设备不在列表里、且只连着一台手机时，程序会自动选上它。

### Wi-Fi 连接

首次需要 USB 连一次：

1. 设备下拉框里选中那台 USB 手机
2. 点开「Wi-Fi 连接」→「USB 开启无线」
3. 程序依次做：读手机 Wi-Fi IP → `adb tcpip 5555` → `adb connect IP:5555`
4. 看到「已连接 192.168.1.5:5555」后可以拔掉数据线，设备号自动切到 Wi-Fi 那串

已经开过无线调试、只是掉线了，直接在「Wi-Fi 连接」里填 IP 和端口点「连接」。任务开始前如果选的是 Wi-Fi 设备，程序会自动重连一次。

注意：

- 手机和电脑要在同一个 Wi-Fi
- 手机重启或 adb 服务重启后 `tcpip` 会失效，需要重新插 USB 开一次
- 手机 IP 变了要重新开一次；程序会读新 IP
- Wi-Fi 下每次识别仍然要传一张整屏 PNG（约 1.8 MB），一台没问题，多台要再做优化

## 游戏内设置

- 竖直拿手机进游戏，让游戏转成横屏
- 先手动进入塔防模式，**把地图选好，停在关卡选择界面**
- 脚本只管从“选难度”往后：点炼狱 → 点开始 → 点确认 → 按住画面跳过入场动画，所以人必须先把它停在这一页
- 画质建议调低，关闭动态模糊和光影特效，认字更稳
- 运行期间不要碰手机

## 坐标录制

手游的按钮坐标和放陷阱坐标都是量出来的，不是算出来的。录制用 QtScrcpy 投屏窗口，窗口客户区固定 **1904 × 857**：

```bash
python tools/map_coord_recorder.py
```

选择 `2`（手游）→ 输入设备号，然后按需要选：

- `1`：录界面上位置固定的按钮（陷阱栏、层切换、商城、上帝视角、开始/确认等），写入 `config/mobile/ui_coords.json`，所有地图共用
- `2`：录某一波放陷阱的位置，生成一段 JSON，自己贴进 `config/mobile/map/` 里对应的地图

录制工具和运行时的拖动拍子是一套（按下停 100ms、每步 100ms、最后一步后停 100ms），所以录的时候拖几段、跑的时候就拖几段，画面能回到同一个位置。

## 项目结构

```
nz_td_mobile/
├── Cargo.toml
├── README.md
├── requirements.txt
├── src/
│   ├── main.rs                # 入口（图形界面）
│   ├── gui.rs                 # 界面：设备、任务、多地图、日志
│   ├── automation.rs          # 跑一局的完整流程
│   ├── config.rs              # 安放速度、停止/暂停
│   ├── ocr.rs                 # OCR（自动拉起 Python 服务）
│   ├── hotkey.rs              # F12 紧急停止
│   ├── gui_log.rs             # 界面日志
│   ├── error.rs
│   ├── core/
│   │   ├── character_action.rs    # 角色动作（WASD/空格）
│   │   └── mobile/                # 手游业务
│   │       ├── config.rs          # 地图配置格式
│   │       ├── ui_coords.rs       # 界面按钮坐标
│   │       ├── run.rs             # 一局流程
│   │       ├── lobby.rs           # 进图/切图/退回
│   │       ├── shop.rs            # 商城认字选陷阱
│   │       ├── view.rs            # 上帝视角/拉高/切层/层按钮结束判断
│   │       ├── wave.rs            # 波次识别
│   │       ├── deploy.rs          # 放/拆/升级/后期补建
│   │       └── boss.rs            # BOSS 名识别（备用）
│   ├── input/
│   │   ├── mod.rs                 # InputProvider 接口
│   │   ├── adb.rs                 # ADB 触摸、拖动、摇杆、跳跃、缩放
│   │   ├── adb_devices.rs         # 设备扫描、Wi-Fi 连接
│   │   └── scrcpy_control.rs      # 和手机 scrcpy 服务通信（只开控制）
│   ├── capture/
│   │   ├── frame_source.rs        # adb 截图 / 雷电窗口抓图
│   │   └── screen_capture.rs      # 裁剪区域
│   └── window/
│       ├── window_manager.rs      # 设备号和内部画面尺寸
│       └── emulator.rs            # 雷电窗口查找与抓图
├── config/mobile/
│   ├── ui_coords.json         # 界面按钮坐标（1904×857）
│   └── map/                   # 地图配置
│       ├── 空间站.json
│       ├── 失落游轮.json
│       ├── 银河战舰.json
│       └── 联盟大厦.json
├── docs/后续计划-多设备与坐标录制.md
└── tools/
    ├── scrcpy-server              # 推到手机的 scrcpy 服务
    ├── ocr_server.py              # OCR 服务（自动拉起）
    ├── map_coord_recorder.py      # 坐标录制
    ├── character_action_recorder.py
    ├── cloud_phone_check.py       # 云手机/模拟器 ADB 可用性检查
    └── ...
```

## 地图配置格式

手游配置放在 `config/mobile/map/`。位置用内部 1904 × 857 画面坐标表示（录制工具按这个尺寸量，运行时再换算到手机分辨率）。

```json
{
  "map_name": "银河战舰",
  "difficulty": "炼狱",
  "boss_name": "战斗天使",
  "on_failure": "continue",
  "final_wave": 9,
  "level": 0,
  "repeat_count": 1,
  "traps": [
    {"slot": 3, "name": "激光箭", "category": "地面"}
  ],
  "character_actions": [
    {"key": "s", "duration": 2000},
    {"key": "space", "count": 2, "delay": 2000}
  ],
  "waves": [
    {
      "wave": 1,
      "switch_level": 1,
      "switch_entrance": {"x": 949, "y": 394},
      "clear_traps": [3],
      "select_traps": [
        {"slot": 3, "name": "防空导弹", "category": "地面"}
      ],
      "buildings": [
        {
          "slot": 3,
          "map_x": 571,
          "map_y": 321,
          "scrolls": [{"direction": "up", "times": 1}],
          "place_delay": 8000,
          "double_click": true,
          "finish": false
        }
      ],
      "dismantles": [{"map_x": 900, "map_y": 400}],
      "upgrades": [{"slot": 3, "times": 1}],
      "deploy_loop": {
        "enabled": true,
        "deploy_interval_ms": 5000,
        "check_interval_ms": 5000,
        "buildings": []
      },
      "skip_boss_entrance": false
    }
  ]
}
```

| 字段 | 说明 |
|------|------|
| `map_name` | 地图名，切图时按它认卡片 |
| `boss_name` | BOSS 名字，只用于日志；对局结束看左侧「1层/2层」按钮 |
| `final_wave` | 打到第几波算结束 |
| `level` | 开局切到第几层（0=不切，1/2=一层/二层） |
| `traps` | 开局商城里要选的陷阱，`slot` 是陷阱栏第几格（1~4） |
| `waves[].buildings` | `slot` 放第几格的陷阱，`map_x`/`map_y` 是画面坐标，`scrolls` 是放之前先把地图拖成什么样 |
| `buildings[].double_click` | 这个位置要双击才放得下去 |
| `buildings[].finish` | 放完这一个就点一次「跳过准备」 |
| `buildings[].place_delay` | 放之前等多久（毫秒） |
| `switch_level` / `switch_entrance` | 这一波切到第几层、把出怪入口换到哪边 |
| `clear_traps` / `clear_all` | 拆掉指定几格 / 一键全拆 |
| `dismantles` | 要拆的建筑位置（红按钮按固定偏移自动算） |
| `upgrades` | 把第几格的陷阱升几次 |
| `deploy_loop` | 最后一波的持续补建，直到 BOSS 倒下 |
| `skip_boss_entrance` | 这一波放完要不要跳 BOSS 入场动画（最后一波无条件跳） |

滚动方向支持 `down`、`up`、`down_half`、`up_half`、`left`、`right`。半段用于整段滚过头的情况。

### 界面坐标表

`config/mobile/ui_coords.json`：

```json
{
  "device_id": "381QYFD4225M8",
  "client_size": [1904, 857],
  "buttons": {
    "shop_open": {"x": 1837, "y": 107},
    "god_view": {"x": 1837, "y": 69},
    "level_1": {"x": 165, "y": 463}
  }
}
```

- `device_id` 只是记录量坐标时用的手机，不是运行时的绑定
- `client_size` 是内部画面尺寸，目前固定 1904 × 857
- 按钮名是脚本内部用的固定名字，不能随手改

## 执行流程

```
连接 ADB（USB 或 Wi-Fi）
    ↓
第 1 局：确认停在关卡选择界面（认「经典模式」）
    ↓
换图（多地图模式下，和上一局不是同一张才切）
    ↓
选炼狱难度 → 点开始 → 点确认 → 按住画面跳过入场动画
    ↓
等底部出现「波次 N/M」＝进场成功
    ↓
角色动作（可选）
    ↓
点购物车开商城 → 按分类认字找陷阱 → 双击选中 → 退出商城
    ↓
点圆按钮开上帝视角 → 二指捏合拉高镜头 → 点「1层/2层」切层
    ↓
按波次循环：切入口 → 拆/清空 → 重选陷阱 → 升级 → 放陷阱 → 跳过准备 → 跳 BOSS 动画
    ↓
最后一波：持续补建，直到左侧「1层/2层」按钮消失（这局结束）
    ↓
一直点「开始」位置，直到退回关卡选择界面（弹出「单人挑战」会先点取消）
    ↓
下一局 / 输出统计
```

## 安放建筑速度

界面「安放速度」滑块统一调节安放、升级、拆除之间的停顿：

| 滑块值 | 效果 |
|--------|------|
| `1.00x` | 脚本原始速度（默认） |
| `2.00x` | 等待时间减半，放建筑快一倍 |
| `0.50x` | 等待时间翻倍，放建筑慢一半 |

可调范围 `0.20x` ~ `3.00x`。运行中拖动滑块不会影响当前这一局，下一局开始生效。

`place_delay`（延时安放）不受滑块影响：它是策略安排的等待时机（等敌人走到位再放）。

## 常见问题

### Q: 设备下拉框里没有手机？

A: 按顺序查：

- 手机上是否点了「允许 USB 调试」
- `adb devices` 能不能看到它；看不到就是线没插好、驱动不对或授权没点
- 点一下界面的「刷新」
- 用的是 Wi-Fi 设备的话，先确认手机和电脑在同一个 Wi-Fi，必要时在「Wi-Fi 连接」里重新点「连接」

### Q: Wi-Fi 连不上或者掉线了？

A: 手机重启或 adb 服务重启后，之前的 `tcpip` 会失效，需要重新插 USB，点「USB 开启无线」。只是掉线的话，填 IP 和端口点「连接」即可；手机 IP 变了要重新用 USB 开一次。

### Q: 游戏能跑在模拟器里吗？

A: 目前不能。官方不支持 PC 模拟器，ACE 会在登录/进场时拦截，雷电、MuMu、腾讯手游助手都会被检测。请用真机；云手机同样有被检测和带宽成本的问题。

### Q: 陷阱放置位置偏移？

A: 按顺序查：

- 录坐标和跑脚本时，画面必须是同一个视角；录制窗口 1904 × 857，手机比例 20:9
- 录坐标时来回拖过地图的，贴配置时不要把 `scrolls` 抄漏
- 拖动拍子已经和录制工具对齐；如果还是偶尔偏，确认手机没有同时被别的软件或手触碰

### Q: OCR 识别失败？

A: 手游的波次、层按钮、BOSS 名用 PaddleOCR，必须装 `paddleocr` 和 `paddlepaddle`；商城和地图列表用 `rapidocr-onnxruntime`。两个都装齐，再确认游戏画面清晰、无遮挡。

### Q: 脚本运行时可以操作电脑吗？

A: 可以。脚本不移动电脑鼠标，正常办公上网都行。但不要同时用手去操作手机。

### Q: 界面上的设置为什么重启后全没了？

A: 设置只在本次运行有效，程序不保存到文件。设备列表会自动重新扫；Wi-Fi 设备选中的情况下 IP 会自动填回来。

### Q: 怎么紧急停止？

A: 任务运行期间在任意窗口按 `F12`，或点界面上的「■ 停止」。空闲时 `F12` 不响应，避免和其他软件的截图键冲突。

### Q: 能一台电脑带多部手机吗？

A: 当前版本一次只跑一部手机。多设备管理、Wi-Fi 重连、坐标分组在 `docs/后续计划-多设备与坐标录制.md` 里有规划，还没实施。

## 文件与版本管理

仓库里只放“换台电脑 clone 下来还能跑”的东西：

- 源码：`src/`、`Cargo.toml`、`Cargo.lock`、`requirements.txt`
- 配置：`config/mobile/`（含 `ui_coords.json` 和地图）
- 长期使用的脚本：`tools/ocr_server.py`、坐标/角色动作录制工具、`tools/scrcpy-server`
- 文档：`README.md`、`docs/`

不提交：

- 截图与临时图片：`*.png`、`*.jpg`、`*.bmp`、`temp_*`
- 运行日志：`logs/`、`*.log`
- 编译产物：`target/`
- 个人笔记、`.claude/`
- 本地证书和私钥

以上都已写进 `.gitignore`。提交前看一下 `git status`。

## 免责声明

本项目仅供学习交流使用。使用本脚本产生的一切后果由使用者自行承担。

## 许可证

MIT License
