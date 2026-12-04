"""常驻识别服务：把"每次重新加载模型"的开销省掉

原来的做法是"认一次字就起一个 Python 进程"：进程启动 0.2 秒、加载模型 0.2 秒、
第一次推理还要热身 0.7 秒，真正认字只花 0.25 秒——大头全花在"临时雇人"上。

这个脚本改成常驻：模型只加载一次，然后一直待命。
父程序（Rust 那边）每要认一次字，就往这个进程的标准输入写一行图片路径，
这边认完把结果用一行 JSON 写回标准输出。

识别引擎可以选（命令行第一个参数）：
    python ocr_server.py           → RapidOCR（默认）。轻快，小图一次约 0.25 秒，端游在用
    python ocr_server.py paddle    → PaddleOCR。认得准一些，但慢好几倍（小图约 1.8 秒），手游在用

    手游那边画面经过投屏压缩，"9/9"这种小字容易糊（实测认成过"83/9"），
    所以宁可慢一点也要认准。端游画面是原生分辨率，轻快那个就够用。

通信格式（一行一条，方便两边都简单）：
    父 → 子： <图片路径>\n
    子 → 父： {"texts":[{"text":"...","confidence":0.99,"center_x":12,"center_y":34}, ...]}\n
    子 → 父： {"error":"出错了"}          （识别失败时）
    子 → 父： {"ready":true}             （模型加载完、待命就绪，只在开头发一次）

进程退出条件：标准输入被关闭（父程序退出时会自动关闭），这边读到 EOF 就退出。
这样不会留下"父程序没了、它还在后台跑"的孤儿进程。
"""

import io
import json
import os
import sys

# 强制 UTF-8：Windows 控制台默认编码是 GBK，中文会乱码
sys.stdin = io.TextIOWrapper(sys.stdin.buffer, encoding="utf-8")
sys.stdout = io.TextIOWrapper(sys.stdout.buffer, encoding="utf-8")

# 热身用的图尺寸：和"商城识别区域"差不多大。
# 第一次推理比后面每次慢一倍多（要按图大小分配内存、优化计算图），
# 拿太小尺寸的图热身等于白热身，真认大图时内存还得重新分配。
WARMUP_SHAPE = (640, 950)


def build_rapid():
    """轻快那套：RapidOCR（PaddleOCR 模型的 ONNX 版）"""
    from rapidocr_onnxruntime import RapidOCR

    ocr = RapidOCR()

    def run(image_path):
        result, _ = ocr(image_path)
        texts = []
        if result:
            for item in result:
                # item[0] 是四个角的坐标, item[1] 是文字, item[2] 是置信度
                box = item[0]
                xs = [int(p[0]) for p in box]
                ys = [int(p[1]) for p in box]
                texts.append({
                    "text": item[1],
                    "confidence": float(item[2]),
                    "center_x": int((box[0][0] + box[2][0]) / 2),
                    "center_y": int((box[0][1] + box[2][1]) / 2),
                    "width": max(xs) - min(xs),
                    "height": max(ys) - min(ys),
                })
        return texts

    return run


def build_paddle():
    """认得准那套：PaddleOCR（原版，模型大一些）"""
    # PaddlePaddle 3.3 在 CPU 上默认走 oneDNN，某些模型会撞上
    # "ConvertPirAttribute2RuntimeAttribute not support" 这个还没实现的算子，
    # 关掉它才跑得起来。必须在 import paddle 之前设。
    os.environ.setdefault("FLAGS_use_mkldnn", "0")

    from paddleocr import PaddleOCR

    # 用轻量那套模型：默认的 medium 认商城那一大块要 6.4 秒，
    # mobile 只要 1.7 秒，快将近四倍。
    # 要认的东西不难——波次是几个数字，陷阱名字就那么几个中文字——
    # 轻量模型够用，没必要为这点精度差多等五秒。
    ocr = PaddleOCR(
        use_doc_orientation_classify=False,
        use_doc_unwarping=False,
        use_textline_orientation=False,
        enable_mkldnn=False,
        text_detection_model_name="PP-OCRv5_mobile_det",
        text_recognition_model_name="PP-OCRv5_mobile_rec",
    )

    def run(image_path):
        pages = ocr.predict(input=image_path)

        texts = []
        for page in pages or []:
            polys = page["dt_polys"]
            for text, score, poly in zip(page["rec_texts"], page["rec_scores"], polys):
                xs = [int(p[0]) for p in poly]
                ys = [int(p[1]) for p in poly]
                texts.append({
                    "text": text,
                    "confidence": float(score),
                    "center_x": sum(xs) // len(xs),
                    "center_y": sum(ys) // len(ys),
                    "width": max(xs) - min(xs),
                    "height": max(ys) - min(ys),
                })
        return texts

    return run


def build_paddle_rec():
    """PaddleOCR 的识别模型，不跑检测

    调用方已经把文字裁成固定的一小块（波次、层按钮、经典模式），
    不需要再找字，直接把整块当成一行来认，速度快很多。
    """
    os.environ.setdefault("FLAGS_use_mkldnn", "0")

    from paddleocr import TextRecognition

    rec = TextRecognition(model_name="PP-OCRv5_mobile_rec")

    def run(image_path):
        pages = rec.predict(input=image_path)

        texts = []
        for page in pages or []:
            text = page.get("rec_text", "")
            score = page.get("rec_score", 0.0)
            if not text:
                continue

            img = page.get("input_img")
            if img is not None:
                height, width = img.shape[0], img.shape[1]
            else:
                from PIL import Image

                width, height = Image.open(image_path).size

            texts.append({
                "text": text,
                "confidence": float(score),
                "center_x": int(width) // 2,
                "center_y": int(height) // 2,
                "width": int(width),
                "height": int(height),
            })
        return texts

    return run


def main():
    engine = sys.argv[1] if len(sys.argv) > 1 else "rapid"
    if engine == "paddle":
        run_ocr = build_paddle()
    elif engine == "paddle_rec":
        run_ocr = build_paddle_rec()
    else:
        run_ocr = build_rapid()

    # 热身：先胡乱认一张黑图。失败了不算致命，顶多第一次识别慢一点
    try:
        import numpy as np

        height, width = WARMUP_SHAPE
        warm_up = np.zeros((height, width, 3), dtype=np.uint8)
        import tempfile

        with tempfile.NamedTemporaryFile(suffix=".png", delete=False) as f:
            warm_path = f.name
        from PIL import Image

        Image.fromarray(warm_up).save(warm_path)
        run_ocr(warm_path)
        os.remove(warm_path)
    except Exception as e:
        print(json.dumps({"note": "warmup failed: %s" % e}, ensure_ascii=False), flush=True)

    # 告诉父程序：模型装好了，可以开始派活
    print(json.dumps({"ready": True}), flush=True)

    for line in sys.stdin:
        image_path = line.strip()
        if not image_path:
            continue

        try:
            print(
                json.dumps({"texts": run_ocr(image_path)}, ensure_ascii=False),
                flush=True,
            )
        except Exception as e:
            print(json.dumps({"error": str(e)}, ensure_ascii=False), flush=True)


if __name__ == "__main__":
    main()
