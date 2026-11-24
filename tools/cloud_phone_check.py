"""
安卓设备可用性检查（云手机 / 模拟器）

用法：
    python tools/cloud_phone_check.py emulator-5554
    python tools/cloud_phone_check.py 127.0.0.1:5555
    python tools/cloud_phone_check.py 1.2.3.4:5555

它只做“能不能用”的检查，不会点游戏：
1. adb 能不能连上（device，不是 offline/unauthorized）
2. 屏幕分辨率、比例、CPU 架构、Android 版本
3. 整屏截图能不能取、多大、多快（估算带宽）
4. adb reverse / adb forward 支不支持（控制通道必需）
5. scrcpy-server 能不能推上去、app_process 能不能跑
6. 真起一次“只开控制”的 scrcpy 服务，读回设备名片

最后把结论写到 temp/device_check/report.txt。
所有临时文件都在 temp/device_check/ 下，跑完可以整个删掉。
"""

import os
import random
import shutil
import socket
import subprocess
import sys
import time

ADB_CANDIDATES = [
    os.path.join("tools", "adb.exe"),
    "E:/QtScrcpy-Plus/adb.exe",
]
SERVER_LOCAL = os.path.join("tools", "scrcpy-server")
REMOTE_SERVER = "/data/local/tmp/nz_td_scrcpy_check"
SERVER_VERSION = "3.3.3"

OUT_DIR = os.path.join("temp", "device_check")


def find_adb():
    for path in ADB_CANDIDATES:
        if os.path.isfile(path):
            return path
    found = shutil.which("adb")
    if found:
        return found
    return None


def run(adb, args, timeout=60, binary=False):
    """跑一条 adb 命令，返回 (ok, stdout, stderr, 秒)"""
    cmd = [adb] + args
    started = time.time()
    try:
        p = subprocess.run(cmd, capture_output=True, timeout=timeout)
    except subprocess.TimeoutExpired:
        return False, b"" if binary else "", "超时", time.time() - started

    out = p.stdout if binary else p.stdout.decode("utf-8", "replace")
    err = p.stderr if binary else p.stderr.decode("utf-8", "replace")
    ok = p.returncode == 0
    return ok, out, err, time.time() - started


def shell(adb, addr, command, timeout=30):
    return run(adb, ["-s", addr, "shell", command], timeout=timeout)


def prop(adb, addr, name):
    ok, out, _, _ = shell(adb, addr, "getprop " + name)
    return out.strip() if ok else ""


def png_size(data):
    """从 PNG 头里读宽高，不依赖 Pillow"""
    if len(data) < 24 or data[:8] != b"\x89PNG\r\n\x1a\n":
        return None
    width = int.from_bytes(data[16:20], "big")
    height = int.from_bytes(data[20:24], "big")
    return width, height


def free_port():
    s = socket.socket(socket.AF_INET, socket.SOCK_STREAM)
    s.bind(("127.0.0.1", 0))
    port = s.getsockname()[1]
    s.close()
    return port


def test_control_channel(adb, addr, results):
    """真起一次只开控制的 scrcpy 服务，验证整条控制链"""
    if not (results.get("reverse") and results.get("push") and results.get("app_process")):
        results["control"] = "跳过（前置检查没过）"
        return

    scid = "%08x" % random.randint(0x10000000, 0x7FFFFFFF)
    name = "scrcpy_" + scid
    listener = socket.socket(socket.AF_INET, socket.SOCK_STREAM)
    listener.bind(("127.0.0.1", 0))
    listener.listen(1)
    listener.settimeout(25)
    port = listener.getsockname()[1]

    ok, _, err, _ = run(
        adb,
        ["-s", addr, "reverse", "localabstract:" + name, "tcp:%d" % port],
        timeout=20,
    )
    if not ok:
        listener.close()
        results["control"] = "失败：reverse 规则建不起来 " + err.strip()
        return

    server_cmd = (
        "CLASSPATH=%s app_process / com.genymobile.scrcpy.Server %s "
        "scid=%s video=false audio=false control=true "
        "clipboard_autosync=false log_level=error"
        % (REMOTE_SERVER, SERVER_VERSION, scid)
    )
    proc = subprocess.Popen(
        [adb, "-s", addr, "shell", server_cmd],
        stdout=subprocess.PIPE,
        stderr=subprocess.PIPE,
    )

    began = time.time()
    try:
        conn, _ = listener.accept()
    except socket.timeout:
        results["control"] = "失败：服务端 25 秒内没连回来"
        proc.kill()
        listener.close()
        shell(adb, addr, "pkill -f scid=%s" % scid, timeout=10)
        run(adb, ["-s", addr, "reverse", "--remove", "localabstract:" + name], timeout=15)
        return

    conn.settimeout(5)
    try:
        meta = conn.recv(64)
    except socket.timeout:
        meta = b""

    elapsed = time.time() - began
    conn.close()
    listener.close()

    # 只结束本次 scid 的服务进程，别碰别的会话
    shell(adb, addr, "pkill -f scid=%s" % scid, timeout=10)
    try:
        proc.terminate()
    except Exception:
        pass
    run(adb, ["-s", addr, "reverse", "--remove", "localabstract:" + name], timeout=15)

    if len(meta) >= 32:
        model = meta[:64].split(b"\x00")[0].decode("utf-8", "replace")
        results["control"] = "通过（%.1f 秒连上，设备名片：%s）" % (elapsed, model)
    else:
        results["control"] = "失败：连上了但没收到完整设备名片（%d 字节）" % len(meta)


def main():
    if len(sys.argv) < 2:
        print("用法: python tools/cloud_phone_check.py <IP:端口>")
        print("例:   python tools/cloud_phone_check.py 1.2.3.4:5555")
        return 1

    addr = sys.argv[1].strip()
    adb = find_adb()
    if not adb:
        print("找不到 adb：放一个在 tools/adb.exe，或装进 PATH")
        return 1
    if not os.path.isfile(SERVER_LOCAL):
        print("找不到 tools/scrcpy-server")
        return 1

    os.makedirs(OUT_DIR, exist_ok=True)
    lines = []
    results = {}

    def report(text):
        print(text)
        lines.append(text)

    report("=" * 60)
    report("设备检查（云手机/模拟器）：%s" % addr)
    report("adb：%s" % adb)
    report("=" * 60)

    # 模拟器可能已经在线（emulator-5554 之类），在线就不用再 connect
    ok, out, _, _ = run(adb, ["-s", addr, "get-state"], timeout=15)
    if out.strip() == "device":
        report("设备已经在线，跳过 adb connect")
    else:
        ok, out, err, _ = run(adb, ["connect", addr], timeout=25)
        report("adb connect：%s %s" % ("成功" if ok else "失败", (out + err).strip()))

    ok, out, _, _ = run(adb, ["devices", "-l"], timeout=15)
    if ok:
        report("当前 adb 设备：")
        for line in out.splitlines()[1:]:
            if line.strip():
                report("  " + line.strip())

    ok, out, _, _ = run(adb, ["-s", addr, "get-state"], timeout=20)
    state = out.strip()
    if state != "device":
        report("设备状态：%s（需要 device）" % (state or "未知"))
        report("结论：连不上，后面的检查跳过")
        with open(os.path.join(OUT_DIR, "report.txt"), "w", encoding="utf-8") as f:
            f.write("\n".join(lines))
        return 1
    report("设备状态：device")

    abi = prop(adb, addr, "ro.product.cpu.abi")
    release = prop(adb, addr, "ro.build.version.release")
    sdk = prop(adb, addr, "ro.build.version.sdk")
    model = prop(adb, addr, "ro.product.model")
    hardware = prop(adb, addr, "ro.hardware")
    report("设备：%s，Android %s（API %s），CPU %s，hardware %s" %
           (model, release, sdk, abi, hardware))
    if "x86" in abi.lower():
        report("提醒：CPU 是 x86，游戏可能按模拟器处理")
    if hardware.lower() in ("goldfish", "ranchu", "qemu"):
        report("提醒：hardware 是 %s，看起来是模拟器" % hardware)
    if "arm" not in abi.lower():
        report("提醒：不是 ARM，云手机厂家可能用的是 x86 虚拟机")

    ok, out, _, _ = shell(adb, addr, "wm size")
    report("wm size：%s" % out.strip().replace("\n", " / "))
    res = None
    for line in out.splitlines():
        if "size:" in line:
            try:
                res = line.split(":")[1].strip()
            except IndexError:
                pass
    if res:
        try:
            w, h = [int(x) for x in res.lower().split("x")]
            long_side, short_side = max(w, h), min(w, h)
            ratio = long_side / short_side
            report("画面：%dx%d，比例 %.3f（20:9 = 2.222）" % (w, h, ratio))
            if abs(ratio - 20 / 9) > 0.02:
                report("提醒：不是 20:9，需要另录一套坐标和识别框")
        except ValueError:
            pass

    ok, data, err, seconds = run(
        adb, ["-s", addr, "exec-out", "screencap", "-p"], timeout=90, binary=True
    )
    if ok and data:
        size = png_size(data)
        path = os.path.join(OUT_DIR, "cloud_screen.png")
        with open(path, "wb") as f:
            f.write(data)
        mb = len(data) / 1024 / 1024
        mbps = len(data) * 8 / max(seconds, 0.001) / 1e6
        report("截图：成功，%.2f MB，耗时 %.2f 秒，约 %.1f Mbps" % (mb, seconds, mbps))
        if size:
            report("截图尺寸：%dx%d" % size)
        report("截图已存：%s" % path)
        if seconds > 2.0:
            report("提醒：一张图超过 2 秒，脚本识别会明显变慢")
        if mbps < 8:
            report("提醒：单台有效带宽低于 8Mbps，多开或高频识别会卡")
    else:
        report("截图：失败 %s" % (err.strip() or "没有数据"))

    ok, out, err, _ = run(
        adb,
        ["-s", addr, "reverse", "localabstract:nztd_check", "tcp:9"],
        timeout=20,
    )
    reverse_ok = ok and "cannot" not in (out + err).lower()
    results["reverse"] = reverse_ok
    report("adb reverse：%s %s" % ("支持" if reverse_ok else "不支持/失败",
                                  (out + err).strip()[:120]))
    run(adb, ["-s", addr, "reverse", "--remove", "localabstract:nztd_check"], timeout=15)

    fport = free_port()
    ok, out, err, _ = run(
        adb,
        ["-s", addr, "forward", "tcp:%d" % fport, "localabstract:nztd_forward_check"],
        timeout=20,
    )
    forward_ok = ok
    results["forward"] = forward_ok
    report("adb forward：%s %s" % ("支持" if forward_ok else "不支持/失败",
                                   (out + err).strip()[:120]))
    run(adb, ["-s", addr, "forward", "--remove", "tcp:%d" % fport], timeout=15)

    ok, out, err, _ = run(
        adb, ["-s", addr, "push", SERVER_LOCAL, REMOTE_SERVER], timeout=90
    )
    results["push"] = ok
    report("推 scrcpy-server：%s %s" % ("成功" if ok else "失败",
                                       (out + err).strip()[:120]))

    ok, out, _, _ = shell(adb, addr, "ls -l /system/bin/app_process")
    results["app_process"] = ok
    report("app_process：%s %s" % ("有" if ok else "没有/不可执行",
                                   out.strip()[:120]))

    test_control_channel(adb, addr, results)
    report("控制通道：%s" % results.get("control", "未检查"))

    shell(adb, addr, "rm -f " + REMOTE_SERVER, timeout=15)

    report("-" * 60)
    verdict = []
    if not results.get("reverse") and not results.get("forward"):
        verdict.append("adb 隧道不支持，当前控制方案用不了")
    elif not results.get("control", "").startswith("通过"):
        verdict.append("控制通道没打通，先别投入长期使用")
    if results.get("reverse") is False and results.get("forward"):
        verdict.append("reverse 不支持但 forward 支持，需要给程序加 forward 模式")
    if not verdict:
        verdict.append("基础检查通过，可以装游戏做实际测试")
    report("结论： " + "；".join(verdict))
    report("=" * 60)

    with open(os.path.join(OUT_DIR, "report.txt"), "w", encoding="utf-8") as f:
        f.write("\n".join(lines))
    print("\n报告已保存：%s" % os.path.join(OUT_DIR, "report.txt"))
    return 0


if __name__ == "__main__":
    sys.exit(main())
