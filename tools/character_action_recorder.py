"""
角色动作记录工具

用于记录角色动作序列，生成配置文件中的 character_actions 字段。
使用方法：
1. 运行此程序
2. 按照提示输入动作（w/s/a/d/space）
3. 输入 'q' 退出并生成配置

生成的配置可以直接复制粘贴到地图.json文件的 character_actions 字段中。
"""

import json
import sys


class CharacterActionRecorder:
    """角色动作记录器"""

    def __init__(self):
        self.actions = []

    def record_action(self, key, duration=None, count=None, delay=None):
        """记录一个动作"""
        action = {"key": key}

        if duration is not None:
            action["duration"] = duration

        if count is not None:
            action["count"] = count

        if delay is not None:
            action["delay"] = delay

        self.actions.append(action)
        print(f"✓ 已记录: {key} (duration: {duration}, count: {count}, delay: {delay})")

    def generate_config(self):
        """生成配置"""
        return {
            "character_actions": self.actions
        }

    def run(self):
        """运行主程序"""
        print("=" * 60)
        print("角色动作记录工具")
        print("=" * 60)
        print()
        print("功能：记录角色动作序列，生成配置文件字段")
        print()
        print("操作说明：")
        print("  - 输入 'w' 记录向前移动")
        print("  - 输入 's' 记录向后移动")
        print("  - 输入 'a' 记录向左移动")
        print("  - 输入 'd' 记录向右移动")
        print("  - 输入 'space' 记录跳跃")
        print("  - 输入 'q' 退出并生成配置")
        print()

        while True:
            print("-" * 40)
            print(f"已记录 {len(self.actions)} 个动作")
            print("-" * 40)

            user_input = input("请输入动作 (w/s/a/d/space/q): ").strip().lower()

            if user_input == 'q':
                break
            elif user_input in ['w', 's', 'a', 'd']:
                duration = input(f"请输入 {user_input} 移动时间（毫秒，默认1000）: ").strip()
                duration = int(duration) if duration.isdigit() else 1000
                self.record_action(user_input, duration=duration)
            elif user_input == 'space':
                count = input("请输入跳跃次数（默认1）: ").strip()
                count = int(count) if count.isdigit() and int(count) > 0 else 1
                delay = input("请输入跳跃延迟时间（毫秒，0表示立即跳跃，默认0）: ").strip()
                delay = int(delay) if delay.isdigit() and int(delay) > 0 else None
                self.record_action("space", count=count, delay=delay)
            else:
                print("无效的操作，请重试")

        return len(self.actions)

    def save_config(self, output_file="character_actions.txt"):
        """保存配置到文件"""
        config = self.generate_config()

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
        print("\n请将上述内容复制到地图.json文件的 character_actions 字段中")


def main():
    """主函数"""
    recorder = CharacterActionRecorder()

    try:
        action_count = recorder.run()
    except KeyboardInterrupt:
        print("\n\n用户中断")
        action_count = 0

    if action_count > 0:
        recorder.save_config()
    else:
        print("\n没有记录任何动作")

    print("\n程序结束")


if __name__ == "__main__":
    main()
