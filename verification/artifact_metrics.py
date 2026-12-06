"""产物静态质量指标：文件大小、`.text` 字节、指令数、分支数。

只读被测产物；工具优先用 LLVM（与对象/链接 oracle 同源），缺失时回退 GNU binutils。
解析函数与执行分离，便于用固定文本做单元测试。
"""

import argparse
import json
import os
from pathlib import Path
import re
import shutil
import subprocess


# 工具只走显式环境变量与 PATH；不写死任何本机安装目录。

_INSTRUCTION = re.compile(r"^\s*[0-9a-fA-F]+:\s+\S")
_SECTION_BLOCK = re.compile(r"Section\s*\{")
_SECTION_NAME = re.compile(r"^\s*Name:\s*(?P<name>\S+)(?:\s+\(\d+\))?\s*$")
_SECTION_SIZE = re.compile(r"^\s*Size:\s*(?P<size>0x[0-9a-fA-F]+|\d+)\s*$")
_OBJDUMP_SECTION = re.compile(
    r"^\s*\d+\s+(?P<name>\.\w+)\s+(?P<size>[0-9a-fA-F]+)\s", re.MULTILINE
)
_BRANCH_MNEMONICS = {
    "b", "bl", "br", "blr", "ret", "call", "jmp", "loop", "cbz", "cbnz", "tbz",
    "tbnz", "jal", "jalr", "jr", "beq", "bne", "blt", "bge", "bltu", "bgeu",
    "beqz", "bnez", "j",
}


def is_branch(mnemonic):
    """x86 的 jcc/call/ret 前缀、AArch64 的 `b.cond`/`c.b*`、其余显式集合。"""
    mnemonic = mnemonic.lower()
    return (
        mnemonic in _BRANCH_MNEMONICS
        or mnemonic.startswith(("j", "call", "ret", "loop", "b.", "c.b", "c.j"))
    )


def _tool(names, env_names=(), extra_dirs=()):
    for env_name in env_names:
        value = os.environ.get(env_name)
        if value:
            path = Path(value)
            if path.is_file():
                return path
    for name in names:
        for directory in extra_dirs:
            for suffix in ("", ".exe"):
                candidate = Path(directory) / (name + suffix)
                if candidate.is_file():
                    return candidate
        found = shutil.which(name)
        if found:
            return Path(found)
    return None


def llvm_tools():
    directory = os.environ.get("FORGE_LLVM_BIN")
    extra = [Path(directory)] if directory else []
    return {
        "readobj": _tool(("llvm-readobj",), ("FORGE_LLVM_READOBJ",), extra),
        "objdump": _tool(("llvm-objdump",), ("FORGE_LLVM_OBJDUMP",), extra),
        "objcopy": _tool(("llvm-objcopy",), ("FORGE_LLVM_OBJCOPY",), extra),
    }


def parse_readobj_sections(text):
    """`llvm-readobj --section-headers`：按 `Section {` 块取 Name/Size。"""
    sections = {}
    current = None
    for line in text.splitlines():
        if _SECTION_BLOCK.search(line):
            current = {}
            continue
        if current is None:
            continue
        name = _SECTION_NAME.match(line)
        if name:
            current["name"] = name.group("name")
            continue
        size = _SECTION_SIZE.match(line)
        if size:
            current["size"] = int(size.group("size"), 0)
            if "name" in current and "size" in current:
                sections[current["name"]] = current["size"]
            continue
        if line.strip() in {"}", "],"}:
            current = None
    return sections


def parse_objdump_sections(text):
    return {match.group("name"): int(match.group("size"), 16)
            for match in _OBJDUMP_SECTION.finditer(text)}


def parse_disassembly(text):
    """统计指令与分支；标签、文件头、空行不算。"""
    instructions = 0
    branches = 0
    for line in text.splitlines():
        if not _INSTRUCTION.match(line):
            continue
        instructions += 1
        after = line.split(":", 1)[1].strip()
        tokens = after.split()
        # `--no-show-raw-insn` 直接给助记符；GNU objdump 在前会带两字符十六进制字节。
        while tokens and re.fullmatch(r"[0-9a-fA-F]{2}", tokens[0]):
            tokens.pop(0)
        mnemonic = tokens[0] if tokens else ""
        if is_branch(mnemonic):
            branches += 1
    return {"instructions": instructions, "branches": branches}


def _run(command, path):
    result = subprocess.run(
        [str(path), *command], capture_output=True, text=True, timeout=120, check=False
    )
    return result.returncode, (result.stdout or "") + (result.stderr or "")


def sections(path, tools=None):
    tools = tools or llvm_tools()
    if tools["readobj"]:
        code, text = _run(("--section-headers", str(path)), tools["readobj"])
        if code == 0:
            parsed = parse_readobj_sections(text)
            if parsed:
                return parsed
    objdump = tools["objdump"] or _tool(("objdump",), ("FORGE_OBJDUMP",))
    if objdump:
        code, text = _run(("-h", str(path)), objdump)
        if code == 0:
            return parse_objdump_sections(text)
    raise RuntimeError(f"没有可用的 llvm-readobj/objdump 读取段表：{path}")


def disassembly(path, tools=None):
    tools = tools or llvm_tools()
    if tools["objdump"]:
        code, text = _run(("-d", "--no-show-raw-insn", str(path)), tools["objdump"])
        if code == 0:
            return parse_disassembly(text)
    objdump = _tool(("objdump",), ("FORGE_OBJDUMP",))
    if objdump:
        code, text = _run(("-d", str(path)), objdump)
        if code == 0:
            return parse_disassembly(text)
    raise RuntimeError(f"没有可用的 llvm-objdump/objdump 反汇编：{path}")


def measure(path):
    path = Path(path)
    if not path.is_file():
        raise ValueError(f"产物不存在：{path}")
    section_sizes = sections(path)
    counts = disassembly(path)
    return {
        "artifact_bytes": path.stat().st_size,
        "text_bytes": section_sizes.get(".text"),
        "instructions": counts["instructions"],
        "branches": counts["branches"],
    }


def main(argv=None):
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("artifacts", nargs="+", type=Path)
    parser.add_argument("--json", action="store_true")
    arguments = parser.parse_args(argv)
    output = {}
    failed = False
    for artifact in arguments.artifacts:
        try:
            output[str(artifact)] = measure(artifact)
        except (OSError, RuntimeError, ValueError) as error:
            output[str(artifact)] = {"error": str(error)}
            failed = True
    print(json.dumps(output, ensure_ascii=False, indent=2))
    return 1 if failed else 0


if __name__ == "__main__":
    raise SystemExit(main())
