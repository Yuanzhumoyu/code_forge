"""安装并核对根配置；日期渠道、实际编译器身份与已装组件分别验证。"""

import argparse
from datetime import date
import json
from pathlib import Path
import re
import subprocess
import tomllib


ROOT = Path(__file__).resolve().parent.parent


def read_configuration(root=ROOT):
    with (root / "rust-toolchain.toml").open("rb") as source:
        configuration = tomllib.load(source)["toolchain"]
    channel = configuration["channel"]
    if not channel.startswith("nightly-") or len(channel) != len("nightly-YYYY-MM-DD"):
        raise ValueError("根配置必须使用带日期的 nightly 渠道")
    date.fromisoformat(channel.removeprefix("nightly-"))
    components = configuration["components"]
    if not components or len(set(components)) != len(components):
        raise ValueError("组件清单必须非空且没有重复项")
    return configuration


def capture(*arguments):
    result = subprocess.run(arguments, cwd=ROOT, text=True, capture_output=True)
    if result.returncode:
        raise RuntimeError(f"{arguments!r}: exit={result.returncode}\n{result.stderr}")
    return result.stdout.strip()


def compiler_fields(verbose):
    return dict(line.split(": ", 1) for line in verbose.splitlines() if ": " in line)


def read_identity(root=ROOT):
    expected = json.loads((root / "rustc-identity.json").read_text(encoding="utf-8"))
    # 清单本身也必须完整；删掉字段或只留短哈希不能降低正式核验的强度。
    required = {"release", "commit-hash", "commit-date", "LLVM version"}
    if not isinstance(expected, dict) or set(expected) != required:
        raise ValueError("编译器身份必须声明 release、完整 commit-hash、commit-date 和 LLVM version")
    if any(not isinstance(value, str) or not value.strip() for value in expected.values()):
        raise ValueError("编译器身份字段必须是非空字符串")
    if not re.fullmatch(r"[0-9a-f]{40}", expected["commit-hash"]):
        raise ValueError("commit-hash 必须是完整的 40 位提交哈希")
    date.fromisoformat(expected["commit-date"])
    return expected


def check_identity(verbose, expected):
    fields = compiler_fields(verbose)
    for key, value in expected.items():
        if fields.get(key) != value:
            # 把原始 `-vV` 文本一并带出：CI 上曾出现解析为空（actual=None），
            # 只有原始输出才能区分"选错了 rustc"与"shim 输出被改写"。
            raise ValueError(
                f"rustc {key}: expected={value!r}, actual={fields.get(key)!r}; "
                f"raw={verbose!r}"
            )
    if not fields.get("host"):
        raise ValueError("rustc -vV 缺少实际宿主身份")
    return fields["host"]


def check_components(installed, required, host):
    actual = set(installed.splitlines())
    missing = [name for name in required if name not in actual and f"{name}-{host}" not in actual]
    if missing:
        raise ValueError(f"缺少已安装组件：{missing}")


def verify(configuration):
    channel = configuration["channel"]
    expected = read_identity(ROOT)
    pinned = capture("rustup", "run", channel, "rustc", "-vV")
    host = check_identity(pinned, expected)
    # 裸 rustc 也必须相同，防止外层 RUSTUP_TOOLCHAIN/目录 override 偷换编译器。
    ambient = capture("rustc", "-vV")
    if check_identity(ambient, expected) != host:
        raise ValueError("默认编译器与固定渠道的宿主不一致")
    installed = capture("rustup", "component", "list", "--installed", "--toolchain", channel)
    check_components(installed, configuration["components"], host)
    return {
        "configuration": configuration,
        "compiler": compiler_fields(pinned),
        "ambient_compiler": compiler_fields(ambient),
        "installed_components": installed.splitlines(),
    }


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("command", choices=["install", "verify", "channel"])
    parser.add_argument("--report", type=Path)
    arguments = parser.parse_args()
    configuration = read_configuration()
    if arguments.command == "channel":
        print(configuration["channel"])
        return
    if arguments.command == "install":
        command = ["rustup", "toolchain", "install", configuration["channel"],
                   "--profile", configuration["profile"], "--no-self-update"]
        for component in configuration["components"]:
            command.extend(["--component", component])
        subprocess.run(command, cwd=ROOT, check=True)
    report = json.dumps(verify(configuration), ensure_ascii=False, indent=2) + "\n"
    if arguments.report:
        arguments.report.parent.mkdir(parents=True, exist_ok=True)
        arguments.report.write_text(report, encoding="utf-8")
    print(report, end="")


if __name__ == "__main__":
    main()
