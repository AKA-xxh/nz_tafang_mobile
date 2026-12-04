"""
恢复手机原来的分辨率和密度

用途：程序改了手机显示（比如开了「快速识别 1600×720」），中途断线或者
程序被强关，手机界面变得特别小。先用 USB 连上手机、允许调试，然后运行：

    python tools/restore_display.py

它会依次执行 `wm size reset` 和 `wm density reset`。
手机重启也会恢复，实在连不上就先重启手机。
"""

import os
import shutil
import subprocess
import sys

CANDIDATES = [
    os.path.join("tools", "adb.exe"),
    "E:/QtScrcpy-Plus/adb.exe",
    "D:/leidian/LDPlayer9/adb.exe",
]


def find_adb():
    for path in CANDIDATES:
        if os.path.isfile(path):
            return path
    return shutil.which("adb")


def run(adb, args):
    try:
        out = subprocess.run(
            [adb] + args,
            capture_output=True,
            text=True,
            encoding="utf-8",
            errors="replace",
            timeout=30,
        )
        return out.returncode == 0, (out.stdout + out.stderr).strip()
    except Exception as e:
        return False, str(e)


def main():
    adb = find_adb()
    if not adb:
        print("找不到 adb：把 adb.exe 放到 tools/ 下，或装进 PATH")
        return 1

    ok, text = run(adb, ["devices"])
    if not ok:
        print("adb devices 失败：", text)
        return 1

    targets = []
    for line in text.splitlines()[1:]:
        parts = line.split()
        if len(parts) >= 2 and parts[1] == "device":
            targets.append(parts[0])

    if not targets:
        print("没有已授权的设备。先用 USB 连上手机，手机上点「允许 USB 调试」，再运行一次。")
        return 1

    for serial in targets:
        print(f"设备 {serial}：恢复显示...")
        ok1, t1 = run(adb, ["-s", serial, "shell", "wm", "size", "reset"])
        ok2, t2 = run(adb, ["-s", serial, "shell", "wm", "density", "reset"])
        print("  wm size reset:", "成功" if ok1 else "失败", t1)
        print("  wm density reset:", "成功" if ok2 else "失败", t2)

    print("完成。如果手机界面还是不对，重启一下手机。")
    return 0


if __name__ == "__main__":
    sys.exit(main())
