"""一次性识别（常驻进程用不了时的兜底）

用法：
    python tools/ocr_script.py <图片路径>

识别引擎和常驻服务一致，统一用 PaddleOCR。
输出一行 JSON：
    {"texts":[{"text":"...","confidence":0.99,"center_x":12,"center_y":34,"width":40,"height":18}, ...]}
"""

import json
import os
import sys

# 复用常驻服务里的 PaddleOCR 构建逻辑，保证两边认出来的是同一套
sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))
from ocr_server import build_paddle


def main():
    if len(sys.argv) < 2:
        print(json.dumps({"error": "缺少图片路径参数"}))
        sys.exit(1)

    image_path = sys.argv[1]
    run_ocr = build_paddle()
    texts = run_ocr(image_path)
    print(json.dumps({"texts": texts}, ensure_ascii=False))


if __name__ == "__main__":
    main()
