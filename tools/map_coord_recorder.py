"""
地图坐标记录工具

用于记录建筑在地图上的坐标，生成战斗策略配置文件。
使用方法：
1. 运行此程序
2. 在游戏中滚动到要放置建筑的位置
3. 按 Enter 记录当前位置
4. 输入建筑名称和陷阱按键
5. 重复以上步骤记录所有建筑位置
6. 输入 'q' 退出并生成配置文件

生成的配置可以直接复制粘贴到地图.json文件中。

坐标计算原理：
- 地图坐标 = 屏幕坐标 + 滚动偏移
- 屏幕坐标：鼠标在屏幕上的位置
- 滚动偏移：从初始位置滚动了多少像素
"""

import json
import sys
import time
import os

try:
    import pyautogui
except ImportError:
    print("请先安装 pyautogui: pip install pyautogui")
    sys.exit(1)


# 手游投屏窗口（QtScrcpy）
#
# 手游没有游戏窗口，脚本操作的是投屏窗口，所以要按投屏窗口的坐标录。
# 类名是 Qt 的通用类名，光看它认不准，得加上标题里的设备号。
MOBILE_WINDOW_CLASS = "Qt5152QWindowIcon"
DEFAULT_DEVICE_ID = "381QYFD4225M8"

# 手游界面上位置固定的按钮
#
# 这些按钮每张地图都长在同一个地方，所以录一次、所有地图共用。
# 端游这些位置大多是键盘按键（4/5/6/7 选陷阱、1/2 切层、O 开上帝视角），
# 手游发不了键盘，全都要靠点击，所以必须先把位置量出来。
#
# 每一项：(存进配置的名字, 界面上是什么)
MOBILE_UI_ITEMS = [
    ("trap_slot_1", "陷阱栏第 1 个陷阱（右侧那四张卡片，左上）"),
    ("trap_slot_2", "陷阱栏第 2 个陷阱（右上）"),
    ("trap_slot_3", "陷阱栏第 3 个陷阱（左下）"),
    ("trap_slot_4", "陷阱栏第 4 个陷阱（右下）"),
    ("level_1", "「1层」按钮（左侧）"),
    ("level_2", "「2层」按钮（左侧）"),
    ("god_view", "上帝视角切换（购物车上面那个圆按钮）"),
    ("shop_open", "商城按钮（购物车）"),
    ("shop_back", "商城里的返回箭头（左上角）"),
    ("shop_cat_ground", "商店分类「地面」（左边竖条从上数第 2 个）"),
    ("shop_cat_wall", "商店分类「墙壁」（第 3 个）"),
    ("shop_cat_roof", "商店分类「屋顶」（第 4 个）"),
    (
        "clear_slot_1",
        "商店右侧第 1 张已装配的陷阱卡片（双击它是拆掉它）",
    ),
    ("clear_slot_2", "商店右侧第 2 张已装配的陷阱卡片"),
    ("clear_slot_3", "商店右侧第 3 张已装配的陷阱卡片"),
    ("clear_slot_4", "商店右侧第 4 张已装配的陷阱卡片"),
    ("clear_all", "商店右下角「一键拆除」"),
    ("confirm_ok", "弹出来的框里的「确认」按钮"),
    (
        "skip_ready",
        "「跳过准备时间」的位置（画面中间空处，放完陷阱点一下）",
    ),
]

# 界面按钮坐标存哪儿
#
# 按脚本自己的位置往前退两级算（tools/ 的上一级是项目根），
# 这样不管在哪個目录下敲命令，存的位置都一样。
_PROJECT_ROOT = os.path.dirname(os.path.dirname(os.path.abspath(__file__)))
MOBILE_UI_CONFIG_PATH = os.path.join(_PROJECT_ROOT, "config", "mobile", "ui_coords.json")


class MapCoordRecorder:
    """地图坐标记录器"""

    def __init__(self, mobile=False, device_id=None):
        # 手游模式：目标是投屏窗口，不是游戏窗口
        self.mobile = mobile
        self.device_id = device_id or DEFAULT_DEVICE_ID
        self.mobile_buildings = []  # 手游记的放陷阱位置

        # 手游每一波里除"放陷阱"之外的那些事（和端游一一对应）
        self.wave_switch_level = None      # 这一波切到第几层
        self.wave_switch_entrance = None   # 这一波切换出怪入口的位置
        self.wave_clear_traps = []         # 这一波清掉哪几格陷阱
        self.wave_clear_all = False        # 这一波是不是走"一键清空"
        self.wave_dismantles = []          # 这一波要拆掉哪些建筑
        self.wave_deploy_loop = None       # 这一波的后期部署设置
        self.wave_select_traps = []        # 清空后重新选哪些
        self.wave_upgrades = []            # 这一波升哪些
        self.wave_skip_boss = None         # 这一波要不要跳 BOSS 动画

        # 哪些格子的陷阱要双击才放得下去（整份录制通用的设置）
        self.double_click_slots = set()
        self.traps = []
        self.dismantles = []  # 拆除建筑列表
        self.clear_traps = []  # 一键清空陷阱列表
        self.select_traps = []  # 选择陷阱列表
        self.upgrades = []  # 升级建筑列表
        self.deploy_buildings = []  # 后期部署建筑列表
        self.switch_entrance = None  # 出怪入口切换坐标
        self.switch_level = None  # 上下层切换（1=上层，2=下层）
        self.skip_boss_entrance = None  # True=本波跳过，None=不跳过（最后一波总是跳过，不用配）
        self.deploy_check_interval = 5000  # 检测间隔（毫秒）
        self.deploy_interval = 1000  # 补建间隔（毫秒）
        self.current_scroll = 0  # 当前滚动偏移（像素）
        self.scroll_history = []  # 滚动历史记录 [{"direction": "down", "times": 2}, ...]
        self.key_move_history = []  # 按键移动历史 [{"key": "a", "duration": 500}, ...]
        self.screen_width, self.screen_height = pyautogui.size()

        # 地图参数
        self.map_total_height = 1996  # 完整地图高度
        self.screen_height_val = 1080  # 屏幕高度

        # 滚动参数
        #
        # 拖动距离两边（这个工具和脚本）必须一样：录的时候拖多远，
        # 跑的时候就得拖多远，不然画面回不到量坐标时那个样子。
        #
        # scroll_per_drag 只是"拖一把大概滚多少像素"，用来在屏幕上显示
        # 滚到哪儿了。它不参与坐标计算——录下来的坐标就是画面上的位置，
        # 脚本跑的时候先按同样的次数拖过去，然后直接点那个位置。
        if self.mobile:
            self.drag_distance = 325
            self.scroll_per_drag = 180
        else:
            self.drag_distance = 650
            self.scroll_per_drag = 650

    def get_mouse_position(self):
        """获取当前鼠标位置"""
        x, y = pyautogui.position()
        return x, y

    def find_target_hwnd(self):
        """
        找到要记录坐标的目标窗口

        返回窗口句柄；找不到返回 0。

        - 端游：游戏自己的窗口（类名 UnrealWindow）
        - 手游：QtScrcpy 的投屏窗口。类名是 Qt 的通用类名，
          光看它不够，还得标题里含这台手机的设备号，否则会认错窗口
        """
        import ctypes
        from ctypes import wintypes

        user32 = ctypes.windll.user32

        if not self.mobile:
            return user32.FindWindowW("UnrealWindow", None)

        found = []       # 类名和设备号都对上、且不是最小化的
        minimized = []   # 对上了，但缩在任务栏里
        same_class = []  # 只有类名对上（Qt 程序不止投屏一个）

        callback_type = ctypes.WINFUNCTYPE(
            wintypes.BOOL, wintypes.HWND, wintypes.LPARAM
        )

        def on_window(hwnd, lparam):
            if not user32.IsWindowVisible(hwnd):
                return True

            class_buf = ctypes.create_unicode_buffer(256)
            user32.GetClassNameW(hwnd, class_buf, 256)
            if class_buf.value != MOBILE_WINDOW_CLASS:
                return True

            length = user32.GetWindowTextLengthW(hwnd)
            title_buf = ctypes.create_unicode_buffer(length + 2)
            user32.GetWindowTextW(hwnd, title_buf, length + 2)
            title = title_buf.value
            same_class.append(title)

            if self.device_id not in title:
                return True

            # 最小化的窗口一帧都截不到，先挑出来单独说
            if user32.IsIconic(hwnd):
                minimized.append(title)
            else:
                found.append((hwnd, title))
            return True

        user32.EnumWindows(callback_type(on_window), 0)

        if found:
            hwnd, title = found[0]
            print(f"  找到投屏窗口: {title}")
            return hwnd

        # 没找到，把原因分清楚：没开投屏 / 设备号不对 / 缩起来了
        if minimized:
            print(f"  投屏窗口「{minimized[0]}」缩在任务栏里（最小化）。"
                  f"最小化时截不到画面，先把它恢复成正常窗口")
        elif same_class:
            print(f"  找到 Qt 窗口 {same_class}，但标题里都没有设备号"
                  f"「{self.device_id}」，核对一下设备号")
        else:
            print("  没找到投屏窗口，确认 QtScrcpy 开着投屏")
        return 0

    def get_window_position(self):
        """
        获取游戏窗口客户区左上角在屏幕上的位置

        返回：
        - (client_origin_x, client_origin_y): 客户区左上角的屏幕坐标
        """
        try:
            import ctypes
            from ctypes import wintypes

            # 找目标窗口（端游游戏窗口 / 手游投屏窗口）
            hwnd = self.find_target_hwnd()
            if hwnd == 0:
                which = "投屏窗口" if self.mobile else "游戏窗口"
                print(f"警告：找不到{which}，使用默认偏移 (0, 0)")
                return 0, 0

            # 获取窗口矩形
            window_rect = wintypes.RECT()
            ctypes.windll.user32.GetWindowRect(hwnd, ctypes.byref(window_rect))
            print(f"  窗口矩形: left={window_rect.left}, top={window_rect.top}, right={window_rect.right}, bottom={window_rect.bottom}")

            # 获取客户区矩形
            client_rect = wintypes.RECT()
            ctypes.windll.user32.GetClientRect(hwnd, ctypes.byref(client_rect))
            print(f"  客户区矩形: left={client_rect.left}, top={client_rect.top}, right={client_rect.right}, bottom={client_rect.bottom}")

            # 获取客户区左上角在屏幕上的位置
            point = wintypes.POINT(0, 0)
            ctypes.windll.user32.ClientToScreen(hwnd, ctypes.byref(point))
            print(f"  客户区原点: ({point.x}, {point.y})")

            return point.x, point.y
        except Exception as e:
            print(f"获取窗口位置失败: {e}")
            return 0, 0

    def screen_to_client(self, screen_x, screen_y):
        """屏幕坐标 → 窗口客户区坐标

        脚本点击时用的是客户区坐标（窗口画面内的位置），
        而鼠标位置是屏幕坐标，所以要减掉客户区左上角。
        这样窗口挪了地方，录下来的坐标照样管用。
        """
        client_origin_x, client_origin_y = self.get_window_position()
        return screen_x - client_origin_x, screen_y - client_origin_y

    def drag_area(self):
        """拖地图时用哪一片区域（客户区坐标）

        端游和手游的可用画布不一样大，UI 挡住的边也不一样，
        所以分开写。x 取中间那条竖线，两边都不碰 UI。
        """
        if self.mobile:
            # 投屏窗口客户区 1904x857：右边是陷阱栏、左边是层按钮，
            # 上下各有状态条，中间这块是干净的。
            #
            # 拖动的距离按端游的一半来（650 → 325）：手游地图小，
            # 拖同一个距离滚过的比例不一样，拖太远一次就飞过头了。
            #
            # half_to 是"一小段"用的终点：从底边拖到中点，
            # 走一半的路。有时候一整段滚过头、想放的位置反而跑出屏幕了，
            # 用这个微调。
            return {
                "x": 950,
                "top": 270, "bottom": 595, "half_to": 432,
                "left": 620, "right": 945, "mid_y": 430,
            }
        # 端游 1920x1080
        return {
            "x": 960,
            "top": 200, "bottom": 850, "half_to": 525,
            "left": 770, "right": 960, "mid_y": 540,
        }

    def drag_client(self, x1, y1, x2, y2, steps=20, step_delay=0.1):
        """在客户区里按住拖动，坐标给客户区坐标就行

        端游和手游拖地图都是这个动作：按下、拖着走、松开。
        手游这边 QtScrcpy 会把鼠标的按下-拖动-松开翻译成手机上的单指滑动，
        游戏收到的就是"拖了一下地图"。
        """
        origin_x, origin_y = self.get_window_position()
        start_x, start_y = origin_x + x1, origin_y + y1
        end_x, end_y = origin_x + x2, origin_y + y2

        pyautogui.moveTo(start_x, start_y)
        time.sleep(0.1)
        pyautogui.mouseDown()
        time.sleep(0.1)

        dx = (end_x - start_x) / steps
        dy = (end_y - start_y) / steps
        for j in range(1, steps + 1):
            pyautogui.moveTo(start_x + int(dx * j), start_y + int(dy * j))
            time.sleep(step_delay)

        pyautogui.moveTo(end_x, end_y)
        time.sleep(0.1)
        pyautogui.mouseUp()
        time.sleep(0.2)

    def record_ui_coords(self):
        """把手游界面上那些位置固定的按钮录一遍

        鼠标移到按钮上按回车记一个；这一项这回不录，直接回车跳过。
        录出来的坐标是所有地图共用的，存在 config/mobile/ui_coords.json。
        """
        print()
        print("=" * 60)
        print("界面按钮坐标记录")
        print("=" * 60)
        print()
        # 先把上次量的读进来当底子。
        #
        # 这一步不能省：以前是"从头攒一份新的再整份覆盖"，
        # 结果想改量其中几个按钮时，跳过的那几项就被抹掉了——
        # 忙活半天把别人的劳动成果弄丢，很气人。
        # 现在跳过的意思变成"这个先不动，留着上次那个值"。
        existing = {}
        if os.path.exists(MOBILE_UI_CONFIG_PATH):
            try:
                with open(MOBILE_UI_CONFIG_PATH, encoding="utf-8") as f:
                    existing = json.load(f).get("buttons", {})
                print(f"（上次量过的 {len(existing)} 个按钮会保留，这次量的覆盖上去）")
            except (OSError, ValueError) as e:
                print(f"（上次的文件读不出来，这次相当于从头量：{e}）")

        print()
        print("把鼠标移到目标按钮上，然后按回车。")
        print("这一项这次不想改，就打 s 再回车跳过（上次量过的会留着）。")
        print()

        buttons = dict(existing)
        for key, label in MOBILE_UI_ITEMS:
            is_old = key in existing
            hint = "上次量过" if is_old else "还没量过"
            answer = input(
                f"  [{label}]（{hint}）\n    鼠标移好后按回车记录（跳过打 s）... "
            ).strip().lower()
            if answer == "s":
                print("    跳过，保留上次那个" if is_old else "    跳过")
                continue

            screen_x, screen_y = self.get_mouse_position()
            client_x, client_y = self.screen_to_client(screen_x, screen_y)

            if client_x < 0 or client_y < 0:
                print(f"    位置 ({client_x}, {client_y}) 在窗口外面，"
                      f"鼠标是不是没移到投屏画面上？这次没改")
                continue

            buttons[key] = {"x": client_x, "y": client_y}
            print(f"    ✓ 已记录 ({client_x}, {client_y})")

        if not buttons:
            print("\n一个都没记，不生成文件")
            return

        # 客户区尺寸一并记下：以后窗口大小变了，能一眼看出来坐标还算不算数
        import ctypes
        from ctypes import wintypes

        hwnd = self.find_target_hwnd()
        client_rect = wintypes.RECT()
        ctypes.windll.user32.GetClientRect(hwnd, ctypes.byref(client_rect))

        config = {
            "device_id": self.device_id,
            "client_size": [client_rect.right, client_rect.bottom],
            "buttons": buttons,
        }

        os.makedirs(os.path.dirname(MOBILE_UI_CONFIG_PATH), exist_ok=True)
        with open(MOBILE_UI_CONFIG_PATH, "w", encoding="utf-8") as f:
            json.dump(config, f, indent=2, ensure_ascii=False)

        print()
        print("=" * 60)
        print(f"已记录 {len(buttons)} 个按钮，保存到: {MOBILE_UI_CONFIG_PATH}")
        print("=" * 60)
        for key, pos in buttons.items():
            print(f"  {key}: ({pos['x']}, {pos['y']})")

    def calculate_map_coord(self, screen_x, screen_y):
        """
        算出这个位置该记成什么坐标

        端游：地图坐标 = 客户区坐标 + 滚动偏移
        手游：就是客户区坐标，不加偏移

        手游为什么不加：录的时候是"在眼下这个滚动状态下，画面上哪个位置"，
        脚本跑的时候会先按同样的次数把地图拖回去，画面就回到量坐标时的样子，
        直接用这个位置点下去就行。好处是"一把拖多远"这个数准不准都不影响结果。
        """
        client_x, client_y = self.screen_to_client(screen_x, screen_y)

        if self.mobile:
            return client_x, client_y

        return client_x, client_y + self.current_scroll

    def record_mobile_building(self):
        """记一个"在这个位置放第几个陷阱"（手游）

        和端游那份的区别：
        - 用的是陷阱栏第 1~4 个格子，不是键盘 4/5/6/7
          （手游没键盘，选陷阱靠点右边那四张卡片）
        - 没有"按键移动视角"这回事
        """
        print()
        print("-" * 40)
        print("记录一个放陷阱的位置")
        print("-" * 40)

        screen_x, screen_y = self.get_mouse_position()
        print(f"当前鼠标位置: ({screen_x}, {screen_y})")
        print(f"当前滚动偏移: {self.current_scroll} 像素")

        map_x, map_y = self.calculate_map_coord(screen_x, screen_y)
        print(f"算出来的地图坐标: ({map_x}, {map_y})")

        print()
        print("用陷阱栏第几个陷阱？1=左上, 2=右上, 3=左下, 4=右下")
        slot = input("陷阱序号 (1/2/3/4): ").strip()
        if slot not in ["1", "2", "3", "4"]:
            print("无效的序号，这次没记")
            return

        delay = input("放下之前等多久（毫秒，直接回车就是不等）: ").strip()

        # 端游是放完按 G 键跳过准备时间，手游没键盘可按、改点一下画面中间
        skip_ready = input("放完这个要跳过准备时间吗？(y/N): ").strip().lower() == "y"

        note = input("备注（可选，直接回车跳过）: ").strip()

        building = {
            "slot": int(slot),
            "map_x": map_x,
            "map_y": map_y,
            # 放这个陷阱之前要把地图拖成什么样，记下来回放时才走得到位
            "scrolls": self.scroll_history.copy() if self.scroll_history else [],
        }
        if delay.isdigit() and int(delay) > 0:
            building["place_delay"] = int(delay)
        if int(slot) in self.double_click_slots:
            building["double_click"] = True
        if skip_ready:
            building["finish"] = True
        if note:
            building["note"] = note

        self.mobile_buildings.append(building)
        print(f"\n✓ 已记录: 第{slot}个陷阱 位置({map_x}, {map_y})")

        # 清空滚动历史，下一个位置从头算
        self.scroll_history = []

    def run_mobile(self):
        """手游版的地图坐标记录主循环

        比端游那份简单：少了按键移动视角（手游没键盘），
        滚动改成拖地图（QtScrcpy 把鼠标拖动翻译成手机上的单指滑动）。
        """
        print()
        print("=" * 60)
        print("手游地图坐标记录")
        print("=" * 60)
        print()
        print("把地图拖到要放陷阱的位置，鼠标停在目标点上，按回车记一个。")
        print()

        self.reset_mobile_wave()
        self.ask_double_click_slots()

        wave_input = input("这一份是第几波？（直接回车算第 1 波）: ").strip()
        wave_number = int(wave_input) if wave_input.isdigit() else 1
        print(f"\n开始记录第 {wave_number} 波")

        while True:
            print()
            print("=" * 60)
            print(f"已记 {len(self.mobile_buildings)} 个建筑 | 滚动偏移 {self.current_scroll} 像素")
            print(self.mobile_wave_summary())
            print("=" * 60)
            print("  Enter - 记录一个放陷阱的位置")
            print("  s / w - 向下 / 向上拖地图（一整段）")
            print("  a / f - 向下 / 向上拖一小段（半程，用来微调）")
            print("  z / x - 向左 / 向右拖地图")
            print("  d     - 删掉刚记的那个")
            print("  l     - 这一波切层（1层/2层）")
            print("  e     - 这一波切换出怪入口")
            print("  c     - 这一波清空某几格陷阱")
            print("  t     - 清空后重新选哪些陷阱")
            print("  u     - 这一波升级哪几格")
            print("  r     - 这一波拆掉哪个建筑")
            print("  p     - 这一波要不要开后期部署（被拆了就补）")
            print("  b     - 这一波要不要跳 BOSS 动画")
            print("  q     - 退出并生成")
            print()

            command = input("请输入操作: ").strip().lower()

            if command == "q":
                break
            elif command in ("s", "w", "a", "f", "z", "x"):
                times_text = input("拖动几次（默认1）: ").strip()
                times = int(times_text) if times_text.isdigit() else 1
                {
                    "s": self.scroll_down,
                    "w": self.scroll_up,
                    "a": self.scroll_down_half,
                    "f": self.scroll_up_half,
                    "z": self.scroll_left,
                    "x": self.scroll_right,
                }[command](times)
            elif command == "d":
                if self.mobile_buildings:
                    removed = self.mobile_buildings.pop()
                    print(f"已删除: 第{removed['slot']}个陷阱 "
                          f"({removed['map_x']}, {removed['map_y']})")
                else:
                    print("还没记东西")
            elif command == "l":
                self.mobile_record_switch_level()
            elif command == "e":
                self.mobile_record_switch_entrance()
            elif command == "c":
                self.mobile_record_clear_traps()
            elif command == "t":
                self.mobile_record_select_traps()
            elif command == "u":
                self.mobile_record_upgrade()
            elif command == "r":
                self.mobile_record_dismantle()
            elif command == "p":
                self.mobile_record_deploy_loop()
            elif command == "b":
                self.mobile_record_skip_boss()
            elif command == "":
                self.record_mobile_building()
            else:
                print("无效操作，重来")

        return wave_number

    def mobile_wave_summary(self):
        """一行话概括"这一波除放陷阱外还安排了什么" """
        parts = []
        if self.wave_switch_level is not None:
            parts.append(f"切{self.wave_switch_level}层")
        if self.wave_switch_entrance is not None:
            parts.append("切入口")
        if self.wave_clear_all:
            parts.append("一键清空")
        elif self.wave_clear_traps:
            parts.append(
                "清" + ",".join(str(s) for s in self.wave_clear_traps) + "格"
            )
        if self.wave_select_traps:
            parts.append(f"重选{len(self.wave_select_traps)}个")
        if self.wave_upgrades:
            parts.append(f"升{len(self.wave_upgrades)}个")
        if self.wave_dismantles:
            parts.append(f"拆{len(self.wave_dismantles)}个")
        if self.wave_deploy_loop and self.wave_deploy_loop.get("enabled"):
            parts.append("后期部署")
        if self.wave_skip_boss:
            parts.append("跳BOSS动画")

        return "本波安排: " + ("、".join(parts) if parts else "只有放陷阱")

    def ask_double_click_slots(self):
        """问哪些陷阱要双击才放得下去

        手游里有些陷阱点一下只是"选中看一眼"，得再点一下才真放下去。
        这个是整份录制通用的，所以在开录之前问一次。
        """
        print()
        answer = input(
            "哪些格子的陷阱要【双击】放置？（1~4，可多选如 13；都没有就回车）: "
        ).strip()

        self.double_click_slots = {int(c) for c in answer if c in "1234"}

        if self.double_click_slots:
            slots = ", ".join(str(s) for s in sorted(self.double_click_slots))
            print(f"✓ 第 {slots} 格会双击放置，其它单击")
        else:
            print("✓ 全部单击放置")

    def reset_mobile_wave(self):
        """开录新一波之前，把上一波留下的东西清干净"""
        self.mobile_buildings = []
        self.wave_switch_level = None
        self.wave_switch_entrance = None
        self.wave_clear_traps = []
        self.wave_clear_all = False
        self.wave_dismantles = []
        self.wave_deploy_loop = None
        self.wave_select_traps = []
        self.wave_upgrades = []
        self.wave_skip_boss = None
        self.current_scroll = 0
        self.scroll_history = []

    def mobile_record_switch_level(self):
        """这一波切到第几层（端游按 1/2 键，手游点左边那两个按钮）"""
        level = input("这一波切到第几层？（1 或 2，直接回车取消）: ").strip()
        if level not in ("1", "2"):
            print("没填 1 或 2，这次没记")
            return

        self.wave_switch_level = int(level)
        print(f"✓ 这一波会先切到 {level} 层")

    def mobile_record_switch_entrance(self):
        """这一波切换出怪入口：把鼠标停在入口那个位置上"""
        input("把鼠标移到【出怪入口】的位置上，按回车记录（回车跳过不打字也行）: ")
        screen_x, screen_y = self.get_mouse_position()
        client_x, client_y = self.screen_to_client(screen_x, screen_y)

        self.wave_switch_entrance = {"x": client_x, "y": client_y}
        print(f"✓ 这一波会切换出怪入口 ({client_x}, {client_y})")
        print(f"  （脚本会先点这里，再往右 {10} 像素点第二下）")

    def mobile_record_clear_traps(self):
        """这一波清掉哪几格陷阱

        手游这边"清空某些"和"一键清空"是两回事：
        - 清个别几格：在商店右侧那栏双击对应的卡片
        - 一键全清：点右下角那个按钮
        这里记的是"清哪几格"，全清的话直接打 all。
        """
        answer = input(
            "这一波清掉哪几格陷阱？（1~4，可以连着写比如 13；全清打 all；回车取消）: "
        ).strip().lower()

        if not answer:
            print("没填，这次没记")
            return

        if answer == "all":
            self.wave_clear_all = True
            print("✓ 这一波会一键清空（点商店右下角那个按钮）")
            return

        slots = sorted({int(c) for c in answer if c in "1234"})
        if not slots:
            print("一个有效格子都没读出来，这次没记")
            return

        self.wave_clear_traps = slots
        print(f"✓ 这一波会清掉第 {', '.join(str(s) for s in slots)} 格陷阱")

    def mobile_record_select_traps(self):
        """清空之后重新选哪些陷阱（和开局选陷阱一个写法）"""
        traps = []
        print("清空之后要重新选哪些陷阱？（选不选都行，直接回车结束）")

        while True:
            name = input(f"  第 {len(traps) + 1} 个陷阱的名字（回车结束）: ").strip()
            if not name:
                break

            slot = input("    放进第几格？（1~4）: ").strip()
            if slot not in ("1", "2", "3", "4"):
                print("    格子不对，这一个跳过")
                continue

            category = input("    哪个分类？（地面/墙壁/屋顶）: ").strip()
            if category not in ("地面", "墙壁", "屋顶"):
                print("    分类只认地面/墙壁/屋顶，这一个跳过")
                continue

            traps.append({"slot": int(slot), "name": name, "category": category})
            print(f"    ✓ {name} → 第 {slot} 格 [{category}]")

        self.wave_select_traps = traps
        print(f"✓ 清空后会重新选 {len(traps)} 个陷阱")

    def mobile_record_upgrade(self):
        """这一波升哪几格陷阱（手游只能一格一格升）"""
        upgrades = []
        print("这一波要升哪些陷阱？（不升就回车结束）")
        print("  手游的升级是长按陷阱栏那张卡片，一次只能升一个")

        while True:
            slot = input(f"  第 {len(upgrades) + 1} 个：升第几格？（1~4，回车结束）: ").strip()
            if not slot:
                break
            if slot not in ("1", "2", "3", "4"):
                print("    格子不对，这一个跳过")
                continue

            times = input("    升几次？（默认 1）: ").strip()
            times = int(times) if times.isdigit() and int(times) > 0 else 1

            upgrades.append({"slot": int(slot), "times": times})
            print(f"    ✓ 第 {slot} 格升 {times} 次")

        self.wave_upgrades = upgrades
        print(f"✓ 这一波会升 {len(upgrades)} 个陷阱")

    def mobile_record_dismantle(self):
        """记一个要拆掉的建筑

        只记**建筑本身**的位置，左下角那个红锤子由脚本自己算
        （固定在建筑左下各 70 像素处），不用每个都量。
        """
        input("把鼠标移到【要拆掉的建筑】上，按回车记录: ")
        screen_x, screen_y = self.get_mouse_position()
        client_x, client_y = self.screen_to_client(screen_x, screen_y)

        self.wave_dismantles.append({
            "map_x": client_x,
            "map_y": client_y,
            "scrolls": self.scroll_history.copy() if self.scroll_history else [],
        })
        print(f"✓ 这一波会拆掉 ({client_x}, {client_y}) 上的建筑")
        print("  （红锤子在它左下角，脚本自己算，不用量）")

        self.scroll_history = []

    def mobile_record_deploy_loop(self):
        """配这一波之后的持续补建

        最后一波的 BOSS 会一路拆建筑，所以放完不能撒手，
        得隔一会儿把被拆的补回来，补到 BOSS 倒下为止。

        补的就是**这一波已经记的那些建筑**，所以先把建筑录完再来配这个。
        """
        answer = input("这一波要开「后期部署」（被拆了就补回来）吗？(y/N): ").strip().lower()
        if answer != "y":
            self.wave_deploy_loop = {"enabled": False}
            print("✓ 不开后期部署")
            return

        if not self.mobile_buildings:
            print("这一波还没记任何建筑，后期部署没东西可补。")
            print("先把建筑录完，再回来配这个。")
            self.wave_deploy_loop = None
            return

        seconds = input("多久补一轮？（秒，直接回车用 5）: ").strip()
        interval_ms = int(seconds) * 1000 if seconds.isdigit() and int(seconds) > 0 else 5000

        check = input("多久查一次 BOSS 还在不在？（秒，直接回车用 5）: ").strip()
        check_ms = int(check) * 1000 if check.isdigit() and int(check) > 0 else 5000

        self.wave_deploy_loop = {
            "enabled": True,
            "deploy_interval_ms": interval_ms,
            "check_interval_ms": check_ms,
            "buildings": [dict(b) for b in self.mobile_buildings],
        }
        print(f"✓ 开了后期部署：每 {interval_ms // 1000} 秒把这一波的 "
              f"{len(self.mobile_buildings)} 个建筑补一轮，"
              f"每 {check_ms // 1000} 秒看一眼 BOSS 还在不在，直到它倒下")

    def mobile_record_skip_boss(self):
        """这一波要不要跳 BOSS 入场动画（最后一波不用填，脚本一定会跳）"""
        answer = input("这一波要跳 BOSS 入场动画吗？（y/N）: ").strip().lower()
        self.wave_skip_boss = answer == "y"
        print(f"✓ 这一波{'要' if self.wave_skip_boss else '不'}跳 BOSS 动画")

    def save_mobile_wave_piece(self, wave_number, output_file="mobile_wave_coords.txt"):
        """把这一波记的东西存成一段 json，自己贴进地图配置

        不直接改地图配置文件：那文件里有别的内容（陷阱选择、角色动作、
        别的波次），程序去改容易把手工调过的东西冲掉。
        生成一段现成的文本，贴哪儿、贴几次由人决定，改错了一眼能看出来。
        """
        # 空的东西不写进去：配置里少几个字段比一堆空数组清爽，
        # 脚本那边也都设了默认值，不写就是"这波不干这个"
        piece = {"wave": wave_number}
        if self.wave_switch_level is not None:
            piece["switch_level"] = self.wave_switch_level
        if self.wave_switch_entrance is not None:
            piece["switch_entrance"] = self.wave_switch_entrance
        if self.wave_clear_traps:
            piece["clear_traps"] = self.wave_clear_traps
        if self.wave_clear_all:
            piece["clear_all"] = True
        if self.wave_select_traps:
            piece["select_traps"] = self.wave_select_traps
        if self.wave_upgrades:
            piece["upgrades"] = self.wave_upgrades
        if self.wave_dismantles:
            piece["dismantles"] = self.wave_dismantles
        if self.wave_skip_boss is not None:
            piece["skip_boss_entrance"] = self.wave_skip_boss
        piece["buildings"] = self.mobile_buildings
        if self.wave_deploy_loop is not None:
            piece["deploy_loop"] = self.wave_deploy_loop

        text = json.dumps(piece, indent=2, ensure_ascii=False)

        with open(output_file, "w", encoding="utf-8") as f:
            f.write(text)

        print()
        print("=" * 60)
        print(f"第 {wave_number} 波记了 {len(self.mobile_buildings)} 个位置")
        print("=" * 60)
        print(text)
        print("=" * 60)
        print(f"这段已经存到 {output_file}")
        print("把它贴进地图配置的 waves 数组里：")
        print('  "waves": [')
        print("    上面这段,")
        print("    {下一波...}")
        print("  ]")
        print("=" * 60)

    def scroll_down(self, times=1):
        """
        向下滚动（显示下半区）

        参数：
        - times: 滚动次数
        """
        print(f"向下滚动 {times} 次...")

        area = self.drag_area()
        for i in range(times):
            print(f"  滚动第 {i+1}/{times} 次...")

            # 鼠标从下往上拖动（地图向上滚动）
            self.drag_client(area["x"], area["bottom"], area["x"], area["top"])

            # 更新滚动偏移
            self.current_scroll += self.scroll_per_drag

        # 记录滚动历史
        self.scroll_history.append({"direction": "down", "times": times})
        print(f"当前滚动偏移: {self.current_scroll} 像素")
        print(f"滚动历史: {self.scroll_history}")

    def scroll_up(self, times=1):
        """
        向上滚动（显示上半区）

        参数：
        - times: 滚动次数
        """
        print(f"向上滚动 {times} 次...")

        area = self.drag_area()
        for i in range(times):
            print(f"  滚动第 {i+1}/{times} 次...")

            # 鼠标从上往下拖动（地图向下滚动）
            #
            # 端游起点比"顶部"再往下 25 像素：Boss 血条下面挂着一个小的属性方块，
            # 会盖住最上面那一条，按在方块上拖动游戏不认。起终点一起挪，滑动量不变。
            # 手游没这东西，直接用区域边界——脚本那边也是按边界拖的，两边要对上。
            offset = 0 if self.mobile else 25
            self.drag_client(
                area["x"], area["top"] + offset, area["x"], area["bottom"] + offset
            )

            # 更新滚动偏移
            self.current_scroll -= self.scroll_per_drag

        # 记录滚动历史
        self.scroll_history.append({"direction": "up", "times": times})
        print(f"当前滚动偏移: {self.current_scroll} 像素")
        print(f"滚动历史: {self.scroll_history}")

    def scroll_down_half(self, times=1):
        """向下滚动一小段（半程）

        一整段有时候滚过头，想放的位置反而跑出屏幕了，用这个微调。
        """
        print(f"向下滚动一小段 {times} 次...")

        area = self.drag_area()
        for _ in range(times):
            self.drag_client(area["x"], area["bottom"], area["x"], area["half_to"])
            self.current_scroll += self.scroll_per_drag // 2

        self.scroll_history.append({"direction": "down_half", "times": times})
        print(f"当前滚动偏移: {self.current_scroll} 像素")

    def scroll_up_half(self, times=1):
        """向上滚动一小段（半程）"""
        print(f"向上滚动一小段 {times} 次...")

        area = self.drag_area()
        offset = 0 if self.mobile else 25
        for _ in range(times):
            self.drag_client(
                area["x"],
                area["half_to"] + offset,
                area["x"],
                area["bottom"] + offset,
            )
            self.current_scroll -= self.scroll_per_drag // 2

        self.scroll_history.append({"direction": "up_half", "times": times})
        print(f"当前滚动偏移: {self.current_scroll} 像素")

    def scroll_left(self, times=1):
        """
        向左滚动（显示右半区）

        参数：
        - times: 滚动次数
        """
        print(f"向左滚动 {times} 次...")

        area = self.drag_area()
        for i in range(times):
            print(f"  滚动第 {i+1}/{times} 次...")

            # 鼠标从左往右拖动（地图向左滚动）
            self.drag_client(
                area["left"], area["mid_y"], area["right"], area["mid_y"]
            )

            # 更新滚动偏移
            self.current_scroll += self.scroll_per_drag // 2

        # 记录滚动历史
        self.scroll_history.append({"direction": "left", "times": times})
        print(f"当前滚动偏移: {self.current_scroll} 像素")
        print(f"滚动历史: {self.scroll_history}")

    def scroll_right(self, times=1):
        """
        向右滚动（显示左半区）

        参数：
        - times: 滚动次数
        """
        print(f"向右滚动 {times} 次...")

        area = self.drag_area()
        for i in range(times):
            print(f"  滚动第 {i+1}/{times} 次...")

            # 鼠标从右往左拖动（地图向右滚动）
            self.drag_client(
                area["right"], area["mid_y"], area["left"], area["mid_y"]
            )

            # 更新滚动偏移
            self.current_scroll -= self.scroll_per_drag // 2

        # 记录滚动历史
        self.scroll_history.append({"direction": "right", "times": times})
        print(f"当前滚动偏移: {self.current_scroll} 像素")
        print(f"滚动历史: {self.scroll_history}")

    def scroll_to_position(self, target_y):
        """
        滚动到指定地图位置

        参数：
        - target_y: 目标地图Y坐标
        """
        # 让目标位置出现在屏幕中间（y=540）
        target_scroll = target_y - 540

        # 计算需要滚动多少次（向上取整）
        scroll_diff = target_scroll - self.current_scroll
        times = (abs(scroll_diff) + self.scroll_per_drag - 1) // self.scroll_per_drag

        if scroll_diff > 0:
            self.scroll_down(times)
        elif scroll_diff < 0:
            self.scroll_up(times)

    def press_key_with_duration(self, key, duration_ms):
        """
        按住指定按键一段时间

        参数：
        - key: 按键名称 ('a' 或 'd')
        - duration_ms: 按住时长（毫秒）
        """
        print(f"按住 {key} 键 {duration_ms}ms...")

        # 聚焦游戏窗口
        try:
            import ctypes
            hwnd = ctypes.windll.user32.FindWindowW("UnrealWindow", None)
            if hwnd:
                ctypes.windll.user32.SetForegroundWindow(hwnd)
                time.sleep(0.1)  # 等待窗口获得焦点
        except Exception as e:
            print(f"聚焦窗口失败: {e}")

        # 按下按键
        pyautogui.keyDown(key)
        time.sleep(duration_ms / 1000.0)  # 转换为秒

        # 释放按键
        pyautogui.keyUp(key)
        time.sleep(0.1)  # 短暂等待

        # 记录按键移动历史
        self.key_move_history.append({"key": key, "duration": duration_ms})
        print(f"✓ 已按住 {key} 键 {duration_ms}ms")
        print(f"按键移动历史: {self.key_move_history}")

    def move_left(self, duration_ms=500):
        """
        按A键向左移动视角

        参数：
        - duration_ms: 按住时长（毫秒），默认500ms
        """
        self.press_key_with_duration('a', duration_ms)

    def move_right(self, duration_ms=500):
        """
        按D键向右移动视角

        参数：
        - duration_ms: 按住时长（毫秒），默认500ms
        """
        self.press_key_with_duration('d', duration_ms)

    def move_forward(self, duration_ms=500):
        """
        按W键向前移动视角

        参数：
        - duration_ms: 按住时长（毫秒），默认500ms
        """
        self.press_key_with_duration('w', duration_ms)

    def move_backward(self, duration_ms=500):
        """
        按S键向后移动视角

        参数：
        - duration_ms: 按住时长（毫秒），默认500ms
        """
        self.press_key_with_duration('s', duration_ms)

    def record_trap(self):
        """记录一个陷阱位置"""
        print("\n" + "-" * 40)
        print("记录陷阱位置")
        print("-" * 40)

        # 获取鼠标位置
        screen_x, screen_y = self.get_mouse_position()
        print(f"当前鼠标位置: ({screen_x}, {screen_y})")
        print(f"当前滚动偏移: {self.current_scroll} 像素")
        print(f"滚动历史: {self.scroll_history}")
        print(f"按键移动: {self.key_move_history}")

        # 计算地图坐标
        map_x, map_y = self.calculate_map_coord(screen_x, screen_y)
        print(f"计算得到地图坐标: ({map_x}, {map_y})")

        # 判断区域
        if map_y < 1080:
            area = "上半区"
        else:
            area = "下半区"
        print(f"所在区域: {area}")

        # 输入陷阱信息
        print("\n请输入陷阱信息：")
        print("陷阱按键：4=第1个陷阱, 5=第2个陷阱, 6=第3个陷阱, 7=第4个陷阱")
        trap_key = input("陷阱按键 (4/5/6/7): ").strip()

        if trap_key not in ['4', '5', '6', '7']:
            print("无效的按键，跳过此记录")
            return

        # 输入备注（可选）
        note = input("备注（可选，按 Enter 跳过）: ").strip()

        # 询问是否需要finish_key
        finish_key = None
        print("\n是否需要放置完成后按键？（如按G跳过准备阶段）")
        print("  1. G - 跳过准备阶段（最常用）")
        print("  2. 不按键（默认）")
        finish_choice = input("请选择 (1/2，默认2): ").strip()
        if finish_choice == '1':
            finish_key = 'G'
            print("已设置：放置后按G键")

        # 询问是否需要延时安放
        place_delay = None
        print("\n是否需要延时安放？（放置前等待一段时间）")
        delay_input = input("输入等待毫秒数（直接回车跳过）: ").strip()
        if delay_input.isdigit() and int(delay_input) > 0:
            place_delay = int(delay_input)
            print(f"已设置：放置前等待 {place_delay}ms")

        # 使用滚动历史作为滚动配置
        scrolls = self.scroll_history.copy() if self.scroll_history else []

        # 使用按键移动历史作为按键移动配置
        key_moves = self.key_move_history.copy() if self.key_move_history else []

        # 记录陷阱
        trap = {
            "trap_key": trap_key,
            "map_x": map_x,
            "map_y": map_y,
            "screen_y": screen_y,  # 屏幕Y坐标（用于战斗控制模块）
            "scrolls": scrolls,  # 滚动配置（用于战斗控制模块）
            "key_moves": key_moves,  # 按键移动配置（用于战斗控制模块）
            "finish_key": finish_key,  # 放置完成后按的键
            "place_delay": place_delay,  # 延时安放（毫秒）
            "note": note
        }

        self.traps.append(trap)

        # 显示记录结果
        info_parts = [f"按键{trap_key}", f"位置({map_x}, {map_y})"]
        if place_delay:
            info_parts.append(f"延时{place_delay}ms")
        if scrolls:
            info_parts.append(f"滚动:{scrolls}")
        if key_moves:
            info_parts.append(f"按键移动:{key_moves}")
        if finish_key:
            info_parts.append(f"完成后按{finish_key}")
        print(f"\n✓ 已记录: {' '.join(info_parts)}")

        # 重置历史，为下一个建筑做准备
        self.scroll_history = []
        self.key_move_history = []

    def record_upgrade(self):
        """记录一个升级建筑"""
        print("\n" + "-" * 40)
        print("记录升级建筑")
        print("-" * 40)

        print("建筑按键：4=第1个, 5=第2个, 6=第3个, 7=第4个")
        trap_key = input("要升级的建筑按键 (4/5/6/7): ").strip()

        if trap_key not in ['4', '5', '6', '7']:
            print("无效的按键，跳过此记录")
            return

        times = input("升级次数（默认1）: ").strip()
        times = int(times) if times.isdigit() and int(times) > 0 else 1

        upgrade = {
            "trap_key": trap_key,
            "times": times
        }

        self.upgrades.append(upgrade)
        print(f"\n✓ 已记录升级: 按键{trap_key} 升级{times}次")

    def record_select_trap(self):
        """记录选择陷阱"""
        print("\n" + "-" * 40)
        print("记录选择陷阱")
        print("-" * 40)
        print("说明：一键清空陷阱后需要选择的新陷阱")
        print("陷阱按键：4=第1个, 5=第2个, 6=第3个, 7=第4个")

        trap_name = input("请输入陷阱名称（如：自修复磁暴塔）: ").strip()
        if not trap_name:
            print("名称不能为空，跳过此记录")
            return

        print("陷阱分类：")
        print("  1. 地面")
        print("  2. 墙壁")
        print("  3. 屋顶")
        category_input = input("请选择分类 (1/2/3，默认1): ").strip()
        category_map = {"1": "地面", "2": "墙壁", "3": "屋顶"}
        category = category_map.get(category_input, "地面")

        select_trap = {
            "name": trap_name,
            "category": category
        }

        self.select_traps.append(select_trap)
        print(f"\n✓ 已记录选择陷阱: {trap_name} [{category}]")

    def record_dismantle(self):
        """记录一个拆除建筑"""
        print("\n" + "-" * 40)
        print("记录拆除建筑")
        print("-" * 40)

        # 获取鼠标位置
        screen_x, screen_y = self.get_mouse_position()
        print(f"当前鼠标位置: ({screen_x}, {screen_y})")
        print(f"当前滚动偏移: {self.current_scroll} 像素")
        print(f"滚动历史: {self.scroll_history}")

        # 计算地图坐标
        map_x, map_y = self.calculate_map_coord(screen_x, screen_y)
        print(f"计算得到地图坐标: ({map_x}, {map_y})")

        # 判断区域
        if map_y < 1080:
            area = "上半区"
        else:
            area = "下半区"
        print(f"所在区域: {area}")

        # 使用滚动历史作为滚动配置
        scrolls = self.scroll_history.copy() if self.scroll_history else []

        # 记录拆除建筑
        dismantle = {
            "map_x": map_x,
            "map_y": map_y,
            "screen_y": screen_y,
            "scrolls": scrolls
        }

        self.dismantles.append(dismantle)
        if scrolls:
            print(f"\n✓ 已记录拆除: 位置({map_x}, {map_y}) 滚动:{scrolls}")
        else:
            print(f"\n✓ 已记录拆除: 位置({map_x}, {map_y}) 无需滚动")

        # 重置滚动历史，为下一个建筑做准备
        self.scroll_history = []

    def record_switch_entrance(self):
        """记录出怪入口切换坐标"""
        print("\n" + "-" * 40)
        print("记录出怪入口切换坐标")
        print("-" * 40)

        # 获取鼠标位置
        screen_x, screen_y = self.get_mouse_position()
        print(f"当前鼠标位置: ({screen_x}, {screen_y})")
        print(f"当前滚动偏移: {self.current_scroll} 像素")
        print(f"滚动历史: {self.scroll_history}")

        # 计算地图坐标
        map_x, map_y = self.calculate_map_coord(screen_x, screen_y)
        print(f"计算得到地图坐标: ({map_x}, {map_y})")

        # 使用滚动历史作为滚动配置
        scrolls = self.scroll_history.copy() if self.scroll_history else []
        key_moves = self.key_move_history.copy() if self.key_move_history else []

        self.switch_entrance = {
            "map_x": map_x,
            "map_y": map_y,
            "screen_y": screen_y,
            "scrolls": scrolls,
            "key_moves": key_moves
        }

        print(f"\n✓ 已记录出怪入口: 位置({map_x}, {map_y}) 滚动:{scrolls}")

        # 重置滚动历史，为下一个位置做准备
        self.scroll_history = []
        self.key_move_history = []

    def record_switch_level(self):
        """记录切换上下层（按1/2键，不涉及坐标）"""
        print("\n" + "-" * 40)
        print("记录切换上下层")
        print("-" * 40)

        level_input = input("切换到哪一层？(1=上层, 2=下层，直接回车=本波不切换): ").strip()
        if level_input not in ['1', '2']:
            print("已跳过（本波不切换上下层）")
            self.switch_level = None
            return

        self.switch_level = int(level_input)
        print(f"\n✓ 已记录切换上下层: 本波开始按 {self.switch_level} 键")

    def record_skip_boss_entrance(self):
        """设置本波是否跳过BOSS入场动画（不涉及坐标）"""
        print("\n" + "-" * 40)
        print("本波是否跳过BOSS入场动画")
        print("-" * 40)

        print("最后一波总是跳过，不用配；这里只配其他波次")
        choice = input("本波是否跳过BOSS入场动画？(1=跳过，直接回车=不跳过): ").strip()
        self.skip_boss_entrance = True if choice == '1' else None

        state = "跳过" if self.skip_boss_entrance is True else "不跳过"
        print(f"\n✓ 本波BOSS入场动画：{state}")

    def record_clear_trap(self):
        """记录一键清空陷阱"""
        print("\n" + "-" * 40)
        print("记录一键清空陷阱")
        print("-" * 40)
        print("陷阱按键：4=第1个, 5=第2个, 6=第3个, 7=第4个")
        print("说明：一键清空会清空该类型的所有陷阱（打开商店右键点击）")

        trap_key = input("要清空的陷阱按键 (4/5/6/7): ").strip()

        if trap_key not in ['4', '5', '6', '7']:
            print("无效的按键，跳过此记录")
            return

        self.clear_traps.append(trap_key)
        print(f"\n✓ 已记录清空: {trap_key}号陷阱")

    def record_deploy_building(self):
        """记录后期部署建筑"""
        print("\n" + "-" * 40)
        print("记录后期部署建筑")
        print("-" * 40)
        print("说明：在最后一波持续部署建筑，用于BOSS拆掉建筑时及时补上")

        # 设置检测间隔和补建间隔
        if not self.deploy_buildings:
            print("\n设置部署参数：")
            check_interval = input(f"检测间隔（毫秒，默认{self.deploy_check_interval}）: ").strip()
            if check_interval.isdigit() and int(check_interval) > 0:
                self.deploy_check_interval = int(check_interval)

            deploy_interval = input(f"补建间隔（毫秒，默认{self.deploy_interval}）: ").strip()
            if deploy_interval.isdigit() and int(deploy_interval) > 0:
                self.deploy_interval = int(deploy_interval)

            print(f"\n检测间隔: {self.deploy_check_interval}ms")
            print(f"补建间隔: {self.deploy_interval}ms")

        # 记录建筑位置
        print("\n将鼠标移到要持续部署的建筑位置，按 Enter 记录")
        print("输入 'q' 结束记录")

        while True:
            user_input = input("\n按 Enter 记录位置，输入 'q' 结束: ").strip().lower()

            if user_input == 'q':
                break

            # 获取鼠标位置
            screen_x, screen_y = self.get_mouse_position()
            print(f"鼠标位置: ({screen_x}, {screen_y})")

            # 计算地图坐标
            map_x, map_y = self.calculate_map_coord(screen_x, screen_y)
            print(f"地图坐标: ({map_x}, {map_y})")

            # 输入陷阱按键
            print("陷阱按键：4=第1个, 5=第2个, 6=第3个, 7=第4个")
            trap_key = input("陷阱按键 (4/5/6/7): ").strip()

            if trap_key not in ['4', '5', '6', '7']:
                print("无效的按键，跳过此记录")
                continue

            # 使用滚动历史作为滚动配置
            scrolls = self.scroll_history.copy() if self.scroll_history else []

            # 使用按键移动历史作为按键移动配置
            # 注意：这一项以前漏了，导致记录的后期部署建筑只有 scrolls、没有 key_moves，
            # 生成的配置里就得手工补，这里和 record_trap 保持一致。
            key_moves = self.key_move_history.copy() if self.key_move_history else []

            # 记录建筑
            building = {
                "trap_key": trap_key,
                "map_x": map_x,
                "map_y": map_y,
                "screen_y": screen_y,
                "scrolls": scrolls,
                "key_moves": key_moves
            }

            self.deploy_buildings.append(building)

            # 显示记录结果
            info_parts = [f"按键{trap_key}", f"位置({map_x}, {map_y})"]
            if scrolls:
                info_parts.append(f"滚动:{scrolls}")
            if key_moves:
                info_parts.append(f"按键移动:{key_moves}")
            print(f"\n✓ 已记录: {' '.join(info_parts)}")

            # 重置历史，为下一个建筑做准备
            self.scroll_history = []
            self.key_move_history = []

        print(f"\n共记录 {len(self.deploy_buildings)} 个后期部署建筑")

    def generate_config(self, wave_number):
        """
        生成配置

        参数：
        - wave_number: 波次数
        """
        config = {
            "wave": wave_number,
            "traps": []
        }

        # 添加 switch_level（如果有）
        if self.switch_level:
            config["switch_level"] = self.switch_level

        # 添加 skip_boss_entrance（仅显式设置时输出，不填=仅最后一波跳过）
        if self.skip_boss_entrance is not None:
            config["skip_boss_entrance"] = self.skip_boss_entrance

        # 添加 switch_entrance（如果有）
        if self.switch_entrance:
            config["switch_entrance"] = self.switch_entrance

        # 添加 clear_traps（如果有，最高优先级）
        if self.clear_traps:
            config["clear_traps"] = self.clear_traps

        # 添加 select_traps（如果有）
        if self.select_traps:
            config["select_traps"] = self.select_traps

        # 添加 dismantles（如果有）
        if self.dismantles:
            config["dismantles"] = self.dismantles

        for trap in self.traps:
            trap_config = {
                "trap_key": trap["trap_key"],
                "map_x": trap["map_x"],
                "map_y": trap["map_y"],
                "screen_y": trap["screen_y"],
                "scrolls": trap.get("scrolls", []),
                "key_moves": trap.get("key_moves", [])
            }

            # 添加 finish_key（如果有）
            if trap.get("finish_key"):
                trap_config["finish_key"] = trap["finish_key"]

            # 添加 place_delay（如果有）
            if trap.get("place_delay"):
                trap_config["place_delay"] = trap["place_delay"]

            config["traps"].append(trap_config)

        # 添加 upgrades（如果有）
        if self.upgrades:
            config["upgrades"] = self.upgrades

        # 添加 deploy_loop（如果有）
        if self.deploy_buildings:
            config["deploy_loop"] = {
                "enabled": True,
                "check_interval_ms": self.deploy_check_interval,
                "deploy_interval_ms": self.deploy_interval,
                "buildings": self.deploy_buildings
            }

        return config

    def run(self):
        """运行主程序"""
        print("=" * 60)
        print("地图坐标记录工具")
        print("=" * 60)
        print()
        print("功能：记录建筑在地图上的坐标，生成战斗策略配置")
        print()
        print("操作说明：")
        print("  - 将鼠标移到要放置建筑的位置")
        print("  - 按 Enter 记录当前位置（放置建筑）")
        print("  - 输入 'c' 记录一键清空陷阱")
        print("  - 输入 'r' 记录拆除建筑")
        print("  - 输入 'e' 记录出怪入口切换坐标")
        print("  - 输入 'l' 记录切换上下层（按1/2）")
        print("  - 输入 'b' 设置本波是否跳过BOSS入场动画")
        print("  - 输入 'u' 记录升级建筑")
        print("  - 输入 'd' 记录后期部署建筑")
        print("  - 输入 's' 向下滚动（显示下半区）")
        print("  - 输入 'w' 向上滚动（显示上半区）")
        print("  - 输入 'z' 向左滚动（显示右半区）")
        print("  - 输入 'x' 向右滚动（显示左半区）")
        print("  - 输入 'j' 跳转到指定地图Y坐标")
        print("  - 输入 'q' 退出并生成配置")
        print()
        print(f"屏幕尺寸: {self.screen_width} × {self.screen_height}")
        print(f"地图高度: {self.map_total_height} 像素")
        print(f"当前滚动偏移: {self.current_scroll} 像素")
        print(f"滚动历史: {self.scroll_history}")
        print()

        # 输入波次
        wave_input = input("请输入当前记录的波次数（如 1, 3）: ").strip()
        try:
            wave_number = int(wave_input)
        except ValueError:
            print("无效的波次数，使用默认值 1")
            wave_number = 1

        print(f"\n开始记录波次 {wave_number} 的建筑位置")
        print("=" * 60)

        while True:
            print("\n" + "=" * 60)
            print(f"已记录 {len(self.clear_traps)} 个清空, {len(self.select_traps)} 个选择, {len(self.dismantles)} 个拆除, {len(self.traps)} 个陷阱, {len(self.upgrades)} 个升级, {len(self.deploy_buildings)} 个后期部署, 出怪入口:{'有' if self.switch_entrance else '无'}, 上下层:{self.switch_level if self.switch_level else '不切换'}, BOSS动画:{'跳过' if self.skip_boss_entrance is True else '不跳过'}")
            print(f"滚动历史: {self.scroll_history}")
            print(f"按键移动: {self.key_move_history}")
            print("=" * 60)
            print("操作：")
            print("  Enter - 记录鼠标位置（放置建筑）")
            print("  c     - 记录一键清空陷阱")
            print("  t     - 记录选择陷阱（清空后重新选择）")
            print("  e     - 记录出怪入口切换坐标")
            print("  l     - 记录切换上下层（按1/2）")
            print("  b     - 设置本波是否跳过BOSS入场动画")
            print("  r     - 记录拆除建筑")
            print("  u     - 记录升级建筑")
            print("  p     - 记录后期部署建筑")
            print("  s     - 向下滚动（显示下半区）")
            print("  w     - 向上滚动（显示上半区）")
            print("  z     - 向左滚动（显示右半区）")
            print("  x     - 向右滚动（显示左半区）")
            print("  a     - 按A键向左移动视角")
            print("  d     - 按D键向右移动视角")
            print("  i     - 按W键向前移动视角")
            print("  k     - 按S键向后移动视角")
            print("  j     - 跳转到指定Y坐标")
            print("  q     - 退出并生成配置")
            print()

            user_input = input("请输入操作: ").strip().lower()

            if user_input == 'q':
                break
            elif user_input == 's':
                times = input("滚动次数（默认1）: ").strip()
                times = int(times) if times.isdigit() else 1
                self.scroll_down(times)
            elif user_input == 'w':
                times = input("滚动次数（默认1）: ").strip()
                times = int(times) if times.isdigit() else 1
                self.scroll_up(times)
            elif user_input == 'z':
                times = input("滚动次数（默认1）: ").strip()
                times = int(times) if times.isdigit() else 1
                self.scroll_left(times)
            elif user_input == 'x':
                times = input("滚动次数（默认1）: ").strip()
                times = int(times) if times.isdigit() else 1
                self.scroll_right(times)
            elif user_input == 'a':
                duration = input("按住A键时长（毫秒，默认500）: ").strip()
                duration = int(duration) if duration.isdigit() and int(duration) > 0 else 500
                self.move_left(duration)
            elif user_input == 'd':
                duration = input("按住D键时长（毫秒，默认500）: ").strip()
                duration = int(duration) if duration.isdigit() and int(duration) > 0 else 500
                self.move_right(duration)
            elif user_input == 'i':
                duration = input("按住W键时长（毫秒，默认500）: ").strip()
                duration = int(duration) if duration.isdigit() and int(duration) > 0 else 500
                self.move_forward(duration)
            elif user_input == 'k':
                duration = input("按住S键时长（毫秒，默认500）: ").strip()
                duration = int(duration) if duration.isdigit() and int(duration) > 0 else 500
                self.move_backward(duration)
            elif user_input == 'w':
                duration = input("按住W键时长（毫秒，默认500）: ").strip()
                duration = int(duration) if duration.isdigit() and int(duration) > 0 else 500
                self.move_forward(duration)
            elif user_input == 's':
                duration = input("按住S键时长（毫秒，默认500）: ").strip()
                duration = int(duration) if duration.isdigit() and int(duration) > 0 else 500
                self.move_backward(duration)
            elif user_input == 'j':
                target_y = input("输入目标地图Y坐标: ").strip()
                try:
                    target_y = int(target_y)
                    self.scroll_to_position(target_y)
                except ValueError:
                    print("无效的坐标")
            elif user_input == 'p':
                self.record_deploy_building()
            elif user_input == 'c':
                self.record_clear_trap()
            elif user_input == 't':
                self.record_select_trap()
            elif user_input == 'e':
                self.record_switch_entrance()
            elif user_input == 'l':
                self.record_switch_level()
            elif user_input == 'b':
                self.record_skip_boss_entrance()
            elif user_input == 'r':
                self.record_dismantle()
            elif user_input == 'u':
                self.record_upgrade()
            elif user_input == '':
                self.record_trap()
            else:
                print("无效的操作，请重试")

        return wave_number

    def save_config(self, wave_number, output_file="trap_coords.txt"):
        """
        保存配置到文件

        参数：
        - wave_number: 波次数
        - output_file: 输出文件名
        """
        config = self.generate_config(wave_number)

        print("\n" + "=" * 60)
        print("生成的配置")
        print("=" * 60)
        print()

        # 生成 JSON 格式
        json_str = json.dumps(config, indent=2, ensure_ascii=False)
        print(json_str)

        # 保存到文件
        with open(output_file, 'w', encoding='utf-8') as f:
            f.write(json_str)

        print(f"\n配置已保存到: {output_file}")
        print("\n请将上述内容复制到地图.json文件的 waves 数组中")

        # 显示完整配置示例
        print("\n" + "=" * 60)
        print("完整配置示例（仅供参考）")
        print("=" * 60)
        example = {
            "map_name": "空间站",
            "difficulty": "英雄",
            "final_wave": 5,
            "scroll_config": {
                "override": False,
                "drag_distance": 650,
                "drag_count": 2
            },
            "waves": [config]
        }
        print(json.dumps(example, indent=2, ensure_ascii=False))


def main():
    """主函数"""
    print("=" * 60)
    print("地图坐标记录工具")
    print("=" * 60)
    print()
    print("记录哪一种？")
    print("  1. 端游（游戏自己的窗口）")
    print("  2. 手游（QtScrcpy 投屏窗口）")
    choice = input("请选择 (1/2，默认1): ").strip()

    mobile = choice == "2"
    device_id = None
    if mobile:
        entered = input(f"手机设备号（默认 {DEFAULT_DEVICE_ID}）: ").strip()
        device_id = entered or None

    recorder = MapCoordRecorder(mobile=mobile, device_id=device_id)

    # 先确认窗口找得到。找错了后面录的坐标全是废的，
    # 与其录完才发现，不如开头就说清楚
    if recorder.find_target_hwnd() == 0:
        print("\n窗口没找到，坐标会算错，先处理上面那条再开始。")
        return

    # 手游比端游多一件事要录：界面上那些位置固定的按钮。
    # 端游它们大多是键盘按键（4/5/6/7 选陷阱、O 开上帝视角），不用量位置；
    # 手游发不了键盘，只能点，所以得先量出来
    if mobile:
        print()
        print("录什么？")
        print("  1. 界面上位置固定的按钮（陷阱栏、层切换、商城、上帝视角…）")
        print("  2. 地图上放陷阱的位置（每个波次一份）")
        what = input("请选择 (1/2，默认1): ").strip()
        if what != "2":
            recorder.record_ui_coords()
            return

        # 录地图位置：录完生成一段现成的文本，自己去贴进地图配置
        try:
            wave_number = recorder.run_mobile()
        except KeyboardInterrupt:
            print("\n\n中断了，这一波没生成文件")
            return

        if not recorder.mobile_buildings:
            print("\n这一波一个位置都没记，没生成文件")
            return

        recorder.save_mobile_wave_piece(wave_number)
        return

    try:
        wave_number = recorder.run()
    except KeyboardInterrupt:
        print("\n\n用户中断")
        wave_number = 1

    if recorder.traps or recorder.dismantles or recorder.clear_traps or recorder.upgrades or recorder.deploy_buildings or recorder.switch_entrance or recorder.switch_level:
        recorder.save_config(wave_number)
    else:
        print("\n没有记录任何内容")

    print("\n程序结束")


if __name__ == "__main__":
    main()
