"""生产 rustc 后端的 RV32 对象身份、源码值与真实 DWARF 展开门禁。"""

import argparse
from datetime import datetime, timezone
import hashlib
import json
import os
from pathlib import Path
import re
import shutil
import socket
import subprocess
import time

from toolchain import read_configuration, verify


ROOT = Path(__file__).resolve().parent.parent
TARGET = "riscv32gc-unknown-linux-gnu"
EXPECTED = (12 << 32) | 29
SOURCE = """#![no_std]
unsafe extern "C" { fn observer(pointer: *const u32); }
#[unsafe(no_mangle)]
#[inline(never)]
pub unsafe extern "C" fn forge_probe(input: u32, address: *const u32) -> u64 {
    let tag = input.wrapping_add(7);
    let pair = [tag, unsafe { *address }];
    let pointer = &pair;
    unsafe { observer(pointer.as_ptr()) };
    (u64::from(pointer[0]) << 32) | u64::from(pointer[1])
}
"""
CALLER = """typedef unsigned int U32; typedef unsigned long long U;
extern U forge_probe(U32 input, const U32 *address);
__attribute__((noinline)) void observer(const U32 *pointer) {
    __asm__ volatile("" : : "r"(pointer) : "memory");
}
__attribute__((section(".text.entry"))) U entry(void) {
    volatile U32 value=29; return forge_probe(5,(const U32*)&value);
}
"""
RUNTIME = """#![no_std]
#[panic_handler]
fn panic(_: &core::panic::PanicInfo<'_>) -> ! {
    loop { core::hint::spin_loop(); }
}
"""
LINKER = """ENTRY(_start) SECTIONS {
    . = 0x80000000;
    .text : { *(.text.boot) *(.text.entry) *(.text*) }
    .rodata : { *(.rodata*) *(.srodata*) }
    .eh_frame : { *(.eh_frame*) }
    .data : { *(.data*) *(.sdata*) }
    .got : { *(.got*) }
    .bss : { *(.bss*) *(.sbss*) *(COMMON) }
    /DISCARD/ : { *(.riscv.attributes) *(.comment) }
}
"""
GDB = """set pagination off
set confirm off
set debug frame 1
target remote 127.0.0.1:PORT
break observer
break debugger_complete
continue
backtrace
up
info args
info locals
python
import gdb, json
frame = gdb.selected_frame()
print('FORGE-SELECTED-FRAME:' + json.dumps(dict(level=frame.level(), name=frame.name(), pc=int(frame.pc()))))
pair = gdb.parse_and_eval('pair')
pointer = gdb.parse_and_eval('pointer')
address = gdb.parse_and_eval('address')
values = dict(input=int(gdb.parse_and_eval('input')), tag=int(gdb.parse_and_eval('tag')), first=int(pair[0]), second=int(pair[1]), referenceBytes=pointer.type.sizeof, pointerBytes=address.type.sizeof, pointee=int(address.dereference()), referenceFirst=int(pointer.dereference()[0]), sameAddress=int(pointer) == int(pair.address))
print('FORGE-SOURCE-VALUES:' + json.dumps(values, sort_keys=True))
end
down
finish
finish
continue
info registers a0 a1
detach
quit
"""
VALUES = dict(input=5, tag=12, first=12, second=29, referenceBytes=4,
              pointerBytes=4, pointee=29, referenceFirst=12, sameAddress=True)


def sha(path):
    # 工具或后端可超过百兆字节；摘要覆盖完整文件，但不按文件大小申请内存。
    with Path(path).open("rb") as source:
        return hashlib.file_digest(source, "sha256").hexdigest()


def verify_object_header(stream):
    """只读 ELF32 固定头。节表、重定位和 DWARF 仍由独立读取器及链接器实际消费。"""
    header = stream.read(52)
    word = lambda offset, width: int.from_bytes(header[offset:offset + width], "little")
    # 本门禁专测 RV32GC/ILP32D：不能以宿主位宽推断，也不能只看 flags 就认作 RISC-V 对象。
    if (len(header) != 52 or header[:7] != b"\x7fELF\x01\x01\x01"
            or word(16, 2) != 1 or word(18, 2) != 243 or word(20, 4) != 1
            or word(36, 4) != 5 or word(40, 2) != 52):
        raise RuntimeError("不是预期的 RV32GC/ILP32D ELF 可重定位对象头")


def write(directory, name, value):
    (directory / name).write_text(json.dumps(value, ensure_ascii=False, indent=2), encoding="utf-8")


def tool(env, variable, *names):
    """显式环境配置优先，其次 PATH；不猜系统安装盘符或用户目录。"""
    selected = env.get(variable)
    for name in ([selected] if selected else names):
        found = shutil.which(name, path=env.get("PATH"))
        if found:
            return Path(found).resolve()
    raise RuntimeError(f"设置 {variable} 或在 PATH 提供 {' / '.join(names)}")


def run(directory, env, name, args, timeout=120):
    args = [str(value) for value in args]
    started = time.monotonic()
    with (directory / f"{name}-stdout.log").open("w", encoding="utf-8") as stdout, \
            (directory / f"{name}-stderr.log").open("w", encoding="utf-8") as stderr:
        process = subprocess.run(args, cwd=directory, env=env, stdout=stdout,
                                 stderr=stderr, timeout=timeout)
    write(directory, f"{name}-command.json", dict(args=args, exit=process.returncode,
          seconds=round(time.monotonic() - started, 3)))
    if process.returncode:
        raise RuntimeError(f"{name}: exit={process.returncode}\n"
                           + (directory / f"{name}-stderr.log").read_text(encoding="utf-8")[-2000:])
    return (directory / f"{name}-stdout.log").read_text(encoding="utf-8")


def guest_libraries(directory, env):
    """Cargo 构建消息是缓存复用证据；不能只接受磁盘上同名旧库。"""
    manifest = ROOT / "target/guest-sysroot/Cargo.toml"
    if not manifest.is_file():
        (manifest.parent / "src").mkdir(parents=True, exist_ok=True)
        manifest.write_text('''[package]
name = "forge-guest-sysroot"
version = "0.0.0"
edition = "2024"
publish = false
[workspace]
[profile.dev]
opt-level = 2
debug = 0
debug-assertions = false
overflow-checks = false
incremental = false
panic = "abort"
''', encoding="utf-8")
        (manifest.parent / "src/lib.rs").write_text("#![no_std]\n", encoding="utf-8")
    build_env = env | {"CARGO_BUILD_BUILD_DIR": str(ROOT / "target/build/guest-sysroot")}
    messages = run(directory, build_env, "build-std", ["cargo", "build",
        "-Zbuild-std=core,compiler_builtins", "-Zbuild-std-features=compiler-builtins-mem",
        "--message-format=json", "--target", TARGET, "--manifest-path", manifest,
        "--target-dir", manifest.parent / "artifacts"], timeout=600)
    libraries = {}
    for line in messages.splitlines():
        if line.startswith("{"):
            item = json.loads(line)
            if item.get("reason") == "compiler-artifact" and item["target"]["name"] in ["core", "compiler_builtins"]:
                libraries[item["target"]["name"]] = dict(files=item["filenames"], fresh=item["fresh"])
    if set(libraries) != {"core", "compiler_builtins"}:
        raise RuntimeError("Cargo 未交付完整客体 core/compiler_builtins")
    args = []
    archives = []
    for name, library in libraries.items():
        files = [Path(value) for value in library["files"] if Path(value).suffix in [".rmeta", ".rlib"]]
        if {value.suffix for value in files} != {".rmeta", ".rlib"}:
            raise RuntimeError(f"{name} 缺少匹配的 rmeta/rlib")
        for filename in files:
            args.extend(["-L", "dependency=" + str(filename.parent), "--extern", name + "=" + str(filename)])
            if filename.suffix == ".rlib":
                archives.append(filename)
    write(directory, "libraries.json", libraries)
    return args, archives


def verify_forge_frame(text, trace):
    """回溯中 Clang 调用者也有 CFI；必须是同层、同一 PC 的 Forge 帧实际选择了 DWARF。"""
    prefix = "FORGE-SELECTED-FRAME:"
    frames = [json.loads(s[len(prefix):]) for s in text.splitlines() if s.startswith(prefix)]
    if len(frames) != 1 or not isinstance(frames[0], dict):
        raise RuntimeError("缺少唯一的 GDB 选中帧记录")
    frame = frames[0]
    if (frame.get("name") != "forge_probe" or type(frame.get("level")) is not int
            or frame["level"] != 1 or type(frame.get("pc")) is not int or frame["pc"] <= 0):
        raise RuntimeError("GDB 选中的不是预期 Forge 调用帧")
    # 仅匹配同一条 GDB frame 记录；不跨行拼接外层的 unwinder 与内层的 PC。
    records = re.finditer(r'\{level=(\d+),type=NORMAL_FRAME,unwinder="([^"]+)",pc=(0x[0-9a-fA-F]+)(?=[,}])', trace)
    if not any(int(level) == frame["level"] and unwinder == "dwarf2" and int(pc, 16) == frame["pc"]
               for level, unwinder, pc in (m.groups() for m in records)):
        raise RuntimeError("未实际消费 Forge 调用帧的 DWARF 帧描述")


def remote(directory, env, qemu, debugger, gdb_data):
    """只回收本次句柄；真实断点、变量值与串口结果共同证明执行终态。"""
    with socket.socket() as endpoint:
        endpoint.bind(("127.0.0.1", 0))
        port = endpoint.getsockname()[1]
    args = [str(qemu), "-M", "virt", "-cpu", "rv32", "-bios", "none",
            "-kernel", str(directory / "debug.elf"), "-display", "none", "-monitor", "none",
            "-serial", "stdio", "-S", "-gdb", f"tcp:127.0.0.1:{port}"]
    with (directory / "qemu-stdout.bin").open("wb") as stdout, \
            (directory / "qemu-stderr.log").open("wb") as stderr:
        process = subprocess.Popen(args, cwd=directory, env=env, stdout=stdout, stderr=stderr)
        try:
            deadline = time.monotonic() + 10
            while True:
                if process.poll() is not None:
                    raise RuntimeError(f"QEMU 初始化失败：exit={process.returncode}")
                try:
                    with socket.create_connection(("127.0.0.1", port), timeout=.1):
                        break
                except OSError:
                    if time.monotonic() > deadline:
                        raise TimeoutError("QEMU 本地调试端口未就绪")
                    time.sleep(.05)
            (directory / "check.gdb").write_text(GDB.replace("PORT", str(port)), encoding="utf-8")
            args_gdb = [debugger, "-q", "-nx", "-batch"]
            if gdb_data:
                args_gdb.append("--data-directory=" + str(gdb_data))
            text = run(directory, env, "gdb", [*args_gdb, "-x", directory / "check.gdb", directory / "debug.elf"])
            values = [json.loads(line.removeprefix("FORGE-SOURCE-VALUES:")) for line in text.splitlines()
                      if line.startswith("FORGE-SOURCE-VALUES:")]
            if values != [VALUES]:
                raise RuntimeError(f"GDB 源码值不一致：{values}")
            for level, name in [(0, "observer"), (1, "forge_probe"), (2, "entry"), (3, "_start")]:
                if not re.search(r"#" + str(level) + r"\s+.*\b" + name + r"\b", text):
                    raise RuntimeError(f"调用栈缺少第 {level} 层 {name}")
            verify_forge_frame(text, (directory / "gdb-stderr.log").read_text(encoding="utf-8"))
            if not re.search(r"a0\s+0x0*1d\b", text) or not re.search(r"a1\s+0x0*c\b", text):
                raise RuntimeError("64 位结果未正确交付独立调用者")
            if process.wait(timeout=10) != 0:
                raise RuntimeError(f"QEMU 退出失败：{process.returncode}")
        finally:
            if process.poll() is None:
                process.terminate()
                process.wait(timeout=10)
            write(directory, "qemu-command.json", dict(args=args, exit=process.returncode))
    if (directory / "qemu-stdout.bin").read_bytes() != b"FGRS\x01\x08\x00\x00" + EXPECTED.to_bytes(8, "little"):
        raise RuntimeError("客体结果记录不完整或结果错误")
    return values[0]


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    # 显式命令行优先；CI 指定的是本次唯一目录，本地未配置时仍按时间建目录。
    parser.add_argument("--output", type=Path, default=os.environ.get("FORGE_RV32_DEBUG_OUTPUT") or None)
    arguments = parser.parse_args()
    directory = (arguments.output or ROOT / f"target/tmp/rv32-debug/{time.time_ns()}").resolve()
    directory.mkdir(parents=True, exist_ok=False)
    print(directory, flush=True)
    cases = []
    try:
        write(directory, "toolchain.json", verify(read_configuration()))
        env = os.environ.copy()
        if env.get("FORGE_LLVM_BIN"):
            env["PATH"] = env["FORGE_LLVM_BIN"] + os.pathsep + env.get("PATH", "")
        env.setdefault("CARGO_BUILD_JOBS", "1")
        clang = tool(env, "FORGE_CLANG", "clang")
        linker = tool(env, "FORGE_LLD", "ld.lld")
        reader = tool(env, "FORGE_OBJDUMP", "objdump")
        debugger = tool(env, "FORGE_GDB", "gdb-multiarch", "gdb")
        qemu = tool(env, "QEMU_RISCV32", "qemu-system-riscv32")
        rustc = tool(env, "RUSTC", subprocess.check_output(["rustup", "which", "rustc"], cwd=ROOT, text=True).strip())
        library = "forge_rustc.dll" if os.name == "nt" else ("libforge_rustc.dylib" if os.sys.platform == "darwin" else "libforge_rustc.so")
        backend = Path(env.get("FORGE_DWARF_BACKEND", ROOT / "target/debug" / library)).resolve()
        if not backend.is_file():
            raise RuntimeError("先构建 forge-rustc --lib 或设置 FORGE_DWARF_BACKEND")
        write(directory, "tools.json", {name: dict(path=str(path), sha256=sha(path)) for name, path in
              dict(clang=clang, linker=linker, reader=reader, debugger=debugger, qemu=qemu, rustc=rustc, backend=backend).items()})
        externs, archives = guest_libraries(directory, env)
        # --emit=obj 不负责链接 Rust 运行时。保留原始数组访问的边界检查，使用
        # Cargo 交付的匹配 core/compiler_builtins 和独立 LLVM 编译的 panic 入口。
        # 正常路径不触发 panic；错误路径停机并由验证超时判失败，不能返回伪造成功。
        (directory / "runtime.rs").write_text(RUNTIME, encoding="utf-8")
        run(directory, env, "rustc-runtime", [rustc, *externs, "--target", TARGET,
            "--crate-name=debug_runtime", "--edition=2024", "--crate-type=lib", "--emit=obj",
            "-Cpanic=abort", "-Copt-level=2", "runtime.rs", "-o", "runtime.o"])
        boot = (ROOT / "crates/tools/forge-tests/tests/fixtures/rv32-entry.S").read_text(encoding="utf-8")
        boot = boot.replace("    call guest_entry\n", "    call guest_entry\n.globl debugger_complete\ndebugger_complete:\n")
        boot = boot.replace('.balign 16\nguest_entry:\n    .incbin "image.bin"', ".globl guest_entry\n.set guest_entry, entry")
        for level in [0, 2]:
            case = directory / f"o{level}"
            case.mkdir()
            for name, text in {"probe.rs": SOURCE, "caller.c": CALLER, "boot.S": boot, "boot.ld": LINKER}.items():
                (case / name).write_text(text, encoding="utf-8")
            run(case, env, "rustc", [rustc, *externs, "--target", TARGET, "--crate-name", "remote_probe",
                "--edition=2024", "--crate-type=lib", "--emit=obj", "-Cpanic=abort", "-Ccodegen-units=1",
                "-Cdebuginfo=2", "-Cdebug-assertions=off", "-Coverflow-checks=off", f"-Copt-level={level}",
                f"-Zcodegen-backend={backend}", "probe.rs", "-o", "forge.o"])
            # 直接核对标准 ELF32 头：GC 的 RVC 与 DOUBLE 位为 5，独立 LLVM 链接再核对 ABI。
            with (case / "forge.o").open("rb") as source:
                verify_object_header(source)
            run(case, env, "object-dwarf", [reader, "--dwarf=info,frames", "forge.o"])
            flags = ["-target", "riscv32-unknown-none-elf", "-march=rv32imafdc", "-mabi=ilp32d"]
            run(case, env, "clang-caller", [clang, *flags, "-O0", "-g", "-gdwarf-5", "-fno-omit-frame-pointer",
                "-fno-optimize-sibling-calls", "-ffreestanding", "-fno-stack-protector", "-fno-pic", "-c", "caller.c", "-o", "native.o"])
            run(case, env, "clang-boot", [clang, *flags, "-c", "boot.S", "-o", "boot.o"])
            run(case, env, "link", [linker, "-T", "boot.ld", "--no-relax", "--gc-sections",
                "boot.o", "native.o", "forge.o", directory / "runtime.o", *archives, "-o", "debug.elf"])
            values = remote(case, env, qemu, debugger, env.get("FORGE_GDB_DATA"))
            cases.append(dict(level=level, sourceValues=values, forgeObjectSHA256=sha(case / "forge.o"),
                              imageSHA256=sha(case / "debug.elf"), gdbLogSHA256=sha(case / "gdb-stdout.log")))
            print(f"O{level}: source values and DWARF frames accepted", flush=True)
        write(directory, "result.json", dict(captured=datetime.now(timezone.utc).isoformat(), status="terminal",
              accepted=True, cases=cases, backendSHA256=sha(backend), linuxSystemAbiAccepted=False))
    except Exception as error:
        write(directory, "result.json", dict(captured=datetime.now(timezone.utc).isoformat(), status="terminal",
              accepted=False, cases=cases, error=str(error)))
        raise


if __name__ == "__main__":
    main()
