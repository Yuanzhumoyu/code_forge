"""准备官方 AArch64 GNU 工具，固定发布摘要并将同一目录交给汇编与链接测试。"""
import argparse
import hashlib
import json
import os
from pathlib import Path
import platform
import subprocess
import tarfile
import urllib.request
import zipfile


RELEASE = '14.3.rel1'
PACKAGES = {
    ('Windows', 'AMD64'): (
        'mingw-w64-x86_64-aarch64-none-elf.zip',
        '6b7d0680831feb5e69b3f8b9dc05f633c6a7b543b411f863e0f7bd263413c5a5',
    ),
    ('Darwin', 'arm64'): (
        'darwin-arm64-aarch64-none-elf.tar.xz',
        '8636ad0e42acab8227974c8180916b114040f5c77f8b7f5480fe58af4911d484',
    ),
}


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--output', type=Path, required=True)
    parser.add_argument('--archive', type=Path, help='复用已有官方归档，仍检查固定摘要')
    args = parser.parse_args()
    suffix, expected = PACKAGES[(platform.system(), platform.machine())]
    filename = f'arm-gnu-toolchain-{RELEASE}-{suffix}'
    url = f'https://developer.arm.com/-/media/Files/downloads/gnu/{RELEASE}/binrel/{filename}'
    directory = args.output.resolve()
    directory.mkdir(parents=True, exist_ok=False)
    archive = args.archive.resolve() if args.archive else directory / filename
    # 分块落盘及计算摘要，避免同时持有下载内容和解压内容；摘要通过才允许解压。
    digest = hashlib.sha256()
    if args.archive:
        with archive.open('rb') as cached:
            while chunk := cached.read(1024 * 1024):
                digest.update(chunk)
    else:
        with urllib.request.urlopen(url, timeout=120) as response, archive.open('xb') as output:
            while chunk := response.read(1024 * 1024):
                output.write(chunk)
                digest.update(chunk)
    if digest.hexdigest() != expected:
        raise ValueError(f'Arm GNU release SHA-256 mismatch: {digest.hexdigest()}')
    if archive.suffix == '.zip':
        with zipfile.ZipFile(archive) as package:
            # 只提取汇编、链接、通用DWARF读取三件binutils及其DLL，不解压GCC和sysroot。
            binary = directory / 'bin'
            binary.mkdir()
            for member in package.infolist():
                name = Path(member.filename).name
                if name in ('aarch64-none-elf-as.exe', 'aarch64-none-elf-ld.exe', 'aarch64-none-elf-objdump.exe') or name.endswith('.dll'):
                    with package.open(member) as source, (binary / name).open('xb') as output:
                        while chunk := source.read(1024 * 1024):
                            output.write(chunk)
    else:
        with tarfile.open(archive) as package:
            package.extractall(directory, filter='data')
        # 官方 ZIP 与 tar 的顶层目录不同，按唯一的带目标前缀工具定位，而非猜目录名。
        candidates = list(directory.rglob('aarch64-none-elf-as'))
        if len(candidates) != 1:
            raise ValueError(f'expected one GNU assembler: {candidates}')
        binary = candidates[0].parent
    extension = '.exe' if platform.system() == 'Windows' else ''
    versions = {}
    for tool in ('as', 'ld', 'objdump'):
        command = [str(binary / f'aarch64-none-elf-{tool}{extension}'), '--version']
        versions[tool] = subprocess.check_output(command, text=True)
    (directory / 'release.json').write_text(json.dumps({
        'url': url, 'sha256': expected, 'bin': str(binary), 'versions': versions,
    }, indent=2), encoding='utf-8')
    # GitHub 的环境文件对后续步骤生效，不依赖 shell 的临时 PATH 或宿主架构猜测。
    with Path(os.environ['GITHUB_ENV']).open('a', encoding='utf-8') as environment:
        environment.write(f'FORGE_AARCH64_GNU_BIN={binary}\n')
        environment.write(f'FORGE_OBJDUMP={binary / ("aarch64-none-elf-objdump" + extension)}\n')
    print(json.dumps(versions), flush=True)


if __name__ == '__main__':
    main()
