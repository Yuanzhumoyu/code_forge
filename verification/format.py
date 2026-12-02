"""逐包检查工作区 Rust 格式，避免 Windows 命令行长度上限。"""

import json
from pathlib import Path
import subprocess


ROOT = Path(__file__).resolve().parent.parent


def main():
    metadata = subprocess.run(
        ["cargo", "metadata", "--no-deps", "--format-version", "1"],
        cwd=ROOT, text=True, capture_output=True, check=True,
    )
    workspace = json.loads(metadata.stdout)
    members = set(workspace["workspace_members"])
    packages = sorted(package["name"] for package in workspace["packages"]
                      if package["id"] in members)
    if not packages or len(packages) != len(members):
        raise ValueError("工作区格式检查必须覆盖全部成员，不能接受空清单或缺失成员")
    # 每次 cargo fmt 仍递归检查该包的模块和全部 Rust 目标；仅拆短进程参数。
    # 任意包失败立即传播，不以此前完成的包或路径名单代替全工作区通过。
    for package in packages:
        print(f"format: {package}", flush=True)
        subprocess.run(["cargo", "fmt", "--package", package, "--check"],
                       cwd=ROOT, check=True)


if __name__ == "__main__":
    main()
