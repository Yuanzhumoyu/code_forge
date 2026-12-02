"""准备 Linux ABI 系统夹具，核对官方内核摘要并生成跨宿主执行配置。"""
import argparse
from datetime import datetime, timezone
import hashlib
import json
from pathlib import Path
import shutil
import tomllib
import urllib.request

ROOT = Path(__file__).resolve().parent.parent


def tool(name, directory):
    # 显式工具目录和 PATH 使用同一查找协议，不猜测个人机器的安装位置。
    found = shutil.which(name, path=str(directory) if directory else None)
    if not found:
        raise ValueError(f"找不到 {name}；加入 PATH 或指定对应工具目录")
    return str(Path(found).resolve())


def prepare(arguments):
    with arguments.profiles.open("rb") as source:
        profiles = tomllib.load(source)["targets"]
    if not profiles:
        raise ValueError("Linux ABI 目标清单不能为空")
    output = arguments.output.resolve()
    output.mkdir(parents=True, exist_ok=True)
    configuration = [f"clang = {json.dumps(tool('clang', arguments.llvm_tools))}",
                     f"linker = {json.dumps(tool('ld.lld', arguments.llvm_tools))}"]
    if arguments.backend:
        configuration.append(f"backend = {json.dumps(str(arguments.backend.resolve()))}")
    provenance = []
    for index, profile in enumerate(profiles):
        runner = tool(profile["runner"], arguments.qemu_tools)
        kernel = output / f"kernel-{index}"
        expected = profile["kernel_sha256"]
        if not kernel.is_file():
            # 下载先写临时文件，核对后才发布；未通过的文件不作为可用内核。
            temporary = output / f"kernel-{index}.download"
            with urllib.request.urlopen(profile["kernel_url"], timeout=60) as response, \
                    temporary.open("wb") as destination:
                shutil.copyfileobj(response, destination)
            with temporary.open("rb") as source:
                actual = hashlib.file_digest(source, "sha256").hexdigest()
            if actual != expected:
                temporary.unlink()
                raise ValueError(f"内核摘要不符：{profile['kernel_url']}，{actual} != {expected}")
            temporary.replace(kernel)
        with kernel.open("rb") as source:
            actual = hashlib.file_digest(source, "sha256").hexdigest()
        if actual != expected:
            raise ValueError(f"现有内核摘要不符：{kernel}，{actual} != {expected}")
        provenance.append({"url": profile["kernel_url"], "path": str(kernel),
                           "sha256": actual, "bytes": kernel.stat().st_size})
        configuration.append("\n[[targets]]")
        for key in ["triple", "machine"]:
            configuration.append(f"{key} = {json.dumps(profile[key])}")
        configuration.append(f"startup = {json.dumps(str((ROOT / profile['startup']).resolve()))}")
        configuration.append(f"runner = {json.dumps(runner)}")
        if "clang_target" in profile:
            configuration.append(f"clang_target = {json.dumps(profile['clang_target'])}")
        if "clang_args" in profile:
            configuration.append(f"clang_args = {json.dumps(profile['clang_args'])}")
        args = [value.replace("{kernel}", str(kernel)) for value in profile["runner_args"]]
        # 固件目录属于执行器配置，不能根据安装盘符或目标架构推断。
        if arguments.qemu_data:
            if "-L" in args:
                raise ValueError("QEMU 固件目录不能同时由清单和 --qemu-data 指定")
            args = ["-L", str(arguments.qemu_data.resolve()), *args]
        configuration.append(f"runner_args = {json.dumps(args)}")
    config = output / "config.toml"
    config.write_text("\n".join(configuration) + "\n", encoding="utf-8")
    (output / "kernels.json").write_text(json.dumps({
        "captured": datetime.now(timezone.utc).isoformat(),
        "profiles": str(arguments.profiles.resolve()), "kernels": provenance,
    }, ensure_ascii=False, indent=2) + "\n", encoding="utf-8")
    print(config)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--profiles", type=Path, default=ROOT / "verification/linux-abi-targets.toml")
    parser.add_argument("--output", type=Path, default=ROOT / "target/linux-abi-tools")
    parser.add_argument("--llvm-tools", type=Path)
    parser.add_argument("--qemu-tools", type=Path)
    parser.add_argument("--qemu-data", type=Path, help="显式 QEMU 固件及设备数据目录")
    parser.add_argument("--backend", type=Path)
    prepare(parser.parse_args())


if __name__ == "__main__":
    main()
