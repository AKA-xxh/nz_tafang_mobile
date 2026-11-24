import sys
import json
import io
from rapidocr_onnxruntime import RapidOCR

# 强制使用 UTF-8 编码输出
sys.stdout = io.TextIOWrapper(sys.stdout.buffer, encoding='utf-8')

def main():
    if len(sys.argv) < 2:
        print(json.dumps({"error": "缺少图片路径参数"}))
        sys.exit(1)

    image_path = sys.argv[1]

    # 初始化 RapidOCR
    ocr = RapidOCR()

    # 识别图片
    result, _ = ocr(image_path)

    # 提取识别结果（包含位置信息）
    texts = []
    if result:
        for item in result:
            # item[0] 是边界框坐标: [[x1,y1], [x2,y2], [x3,y3], [x4,y4]]
            # item[1] 是识别的文字
            # item[2] 是置信度
            box = item[0]  # 四个角的坐标
            text = item[1]
            confidence = item[2]

            # 计算中心点坐标
            # box 格式: [[左上x, 左上y], [右上x, 右上y], [右下x, 右下y], [左下x, 左下y]]
            center_x = int((box[0][0] + box[2][0]) / 2)
            center_y = int((box[0][1] + box[2][1]) / 2)

            texts.append({
                "text": text,
                "confidence": confidence,
                "center_x": center_x,
                "center_y": center_y
            })

    # 输出 JSON 结果（使用 ensure_ascii=False 保留中文字符）
    print(json.dumps({"texts": texts}, ensure_ascii=False))

if __name__ == "__main__":
    main()
