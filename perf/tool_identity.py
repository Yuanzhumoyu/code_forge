"""记录性能对比所需的工具身份：路径、版本、SHA-256 与不可用原因。

设计约束（与 `verification/toolchain.py` 同口径）：

* 工具缺失是 `unavailable`，**不是**验证失败；调用方必须保留原因，不能静默省略。
* 版本与路径都进基线；同一份报告不允许混用不同版本的工具。
* 只在显式路径/环境变量/PATH 中查找，不按平台猜测发行版目录。

本模块只做只读探测；不写文件、不改变环境。
"""

import hashlib
import json
import os
import platform
import re
import shutil
import subprocess
from datetime import datetime, timezone
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent

# 只走显式环境变量与 PATH——不写死任何本机安装目录（路径属于使用者环境，不进仓库）。


def digest(path):
    with Path(path).open("rb") as source:
        return hashlib.file_digest(source, "sha256").hexdigest()


def first_line(text):
    for line in text.splitlines():
        line = line.strip()
        if line:
            return line
    return ""


def version_line(text):
    """工具的版本行。LLVM 工具首行是 `LLVM (http://llvm.org/):`，第二段才是版本。"""
    lines = [line.strip() for line in text.splitlines() if line.strip()]
    if lines and lines[0].startswith("LLVM ("):
        for line in lines[1:]:
            if line.startswith("LLVM version"):
                return line
    return lines[0] if lines else ""


def locate(name, env=None, extra_dirs=(), env_names=()):
    """返回工具路径；先看显式环境变量/目录，最后 PATH（不写死本机目录）。"""
    env = os.environ if env is None else env
    for key in env_names:
        value = env.get(key)
        if value:
            return Path(value)
    override = env.get("FORGE_" + name.upper().replace("-", "_").replace(".", "_"))
    if override:
        return Path(override)
    for directory in extra_dirs:
        for suffix in ("", ".exe"):
            candidate = Path(directory) / (name + suffix)
            if candidate.is_file():
                return candidate
    found = shutil.which(name)
    return Path(found) if found else None


def probe(name, version_args=("--version",), env=None, extra_dirs=(), env_names=()):
    path = locate(name, env=env, extra_dirs=extra_dirs, env_names=env_names)
    if path is None:
        return {"status": "unavailable", "reason": f"{name} 不在 PATH、显式目录或 FORGE_* 覆盖中"}
    if not path.is_file():
        return {"status": "unavailable", "reason": f"显式路径不存在：{path}"}
    try:
        result = subprocess.run(
            [str(path), *version_args],
            capture_output=True,
            text=True,
            timeout=30,
            check=False,
        )
    except (OSError, subprocess.TimeoutExpired) as error:
        return {"status": "unavailable", "reason": f"执行 {path} 失败：{error}"}
    text = (result.stdout or "") + (result.stderr or "")
    if result.returncode != 0 and not first_line(text):
        return {
            "status": "unavailable",
            "reason": f"{path} {' '.join(version_args)} 退出 {result.returncode} 且无版本输出",
        }
    return {
        "status": "ok",
        "path": str(path),
        "version": version_line(text),
        "sha256": digest(path),
    }


def rustc_identity(env=None):
    path = shutil.which("rustc") or shutil.which("rustc.exe")
    if path is None:
        return {"status": "unavailable", "reason": "rustc 不在 PATH"}
    result = subprocess.run(
        [path, "-vV"], capture_output=True, text=True, timeout=30, check=False
    )
    text = (result.stdout or "") + (result.stderr or "")
    if result.returncode != 0:
        return {"status": "unavailable", "reason": f"rustc -vV 退出 {result.returncode}"}
    fields = dict(line.split(": ", 1) for line in text.splitlines() if ": " in line)
    host = fields.pop("host", None)
    return {
        "status": "ok",
        "path": str(Path(path).resolve()),
        "version": text.splitlines()[0] if text.splitlines() else "",
        "sha256": digest(path),
        "fields": fields,
        "host": host,
    }


def cranelift_declared():
    manifest = ROOT / "perf" / "harness" / "Cargo.toml"
    if not manifest.is_file():
        return {"status": "unavailable", "reason": "perf/harness 尚未建立"}
    text = manifest.read_text(encoding="utf-8")
    match = re.search(r'cranelift-codegen\s*=\s*"=?([^"]+)"', text)
    if not match:
        return {"status": "unavailable", "reason": "perf/harness/Cargo.toml 未声明 cranelift-codegen"}
    return {
        "status": "declared",
        "path": None,
        "version": match.group(1),
        "source": "perf/harness/Cargo.toml",
    }


def machine():
    memory = None
    if os.name == "nt":
        try:
            import ctypes

            class MemoryStatus(ctypes.Structure):
                _fields_ = [
                    ("dwLength", ctypes.c_ulong),
                    ("dwMemoryLoad", ctypes.c_ulong),
                    ("ullTotalPhys", ctypes.c_ulonglong),
                    ("ullAvailPhys", ctypes.c_ulonglong),
                    ("ullTotalPageFile", ctypes.c_ulonglong),
                    ("ullAvailPageFile", ctypes.c_ulonglong),
                    ("ullTotalVirtual", ctypes.c_ulonglong),
                    ("ullAvailVirtual", ctypes.c_ulonglong),
                    ("ullAvailExtendedVirtual", ctypes.c_ulonglong),
                ]

            status = MemoryStatus()
            status.dwLength = ctypes.sizeof(MemoryStatus)
            if ctypes.windll.kernel32.GlobalMemoryStatusEx(ctypes.byref(status)):
                memory = int(status.ullTotalPhys)
        except (AttributeError, OSError):
            memory = None
    elif hasattr(os, "sysconf"):
        try:
            memory = os.sysconf("SC_PAGE_SIZE") * os.sysconf("SC_PHYS_PAGES")
        except (ValueError, OSError):
            memory = None
    cpu = os.environ.get("PROCESSOR_IDENTIFIER") or platform.processor() or platform.machine()
    return {
        "os": platform.system().lower(),
        "arch": platform.machine().lower(),
        "cpu": cpu,
        "memory_bytes": memory,
        "python": platform.python_version(),
    }


def git_state(root=ROOT):
    def git(*args):
        result = subprocess.run(
            ["git", *args], cwd=root, capture_output=True, text=True, timeout=30, check=False
        )
        return result.stdout.strip() if result.returncode == 0 else None

    head = git("rev-parse", "HEAD")
    status = git("status", "--porcelain")
    lock = root / "Cargo.lock"
    identity = root / "rustc-identity.json"
    return {
        "sha": head,
        "dirty": bool(status),
        "cargo_lock_sha256": digest(lock) if lock.is_file() else None,
        "rustc_identity_sha256": digest(identity) if identity.is_file() else None,
    }


def collect(root=ROOT):
    """完整工具身份。`FORGE_LLVM_BIN` 优先作为 LLVM 工具目录。"""
    env = os.environ.copy()
    llvm_bin = env.get("FORGE_LLVM_BIN")
    llvm_dir = [Path(llvm_bin)] if llvm_bin else []
    tools = {
        "rustc": rustc_identity(env),
        "clang": probe("clang", env=env, extra_dirs=llvm_dir),
        "llvm_objdump": probe("llvm-objdump", env=env, extra_dirs=llvm_dir),
        "llvm_readobj": probe("llvm-readobj", env=env, extra_dirs=llvm_dir),
        "llvm_objcopy": probe("llvm-objcopy", env=env, extra_dirs=llvm_dir),
        "llvm_size": probe("llvm-size", env=env, extra_dirs=llvm_dir),
        "ld_lld": probe("ld.lld", env=env, extra_dirs=llvm_dir),
        "lld_link": probe("lld-link", env=env, extra_dirs=llvm_dir),
        "gcc": probe("gcc", env=env),
        "gnu_as": probe("as", env=env),
        "gnu_ld": probe("ld", env=env),
        "objdump": probe("objdump", env=env),
        "qemu_system_aarch64": probe(
            "qemu-system-aarch64", env=env, env_names=("QEMU_AARCH64",)
        ),
        "qemu_system_riscv64": probe(
            "qemu-system-riscv64", env=env, env_names=("QEMU_RISCV64",)
        ),
        "cranelift": cranelift_declared(),
    }
    return {
        "captured": datetime.now(timezone.utc).isoformat(),
        "root": str(Path(root).resolve()),
        "machine": machine(),
        "git": git_state(root),
        "tools": tools,
    }


if __name__ == "__main__":
    print(json.dumps(collect(), ensure_ascii=False, indent=2))
