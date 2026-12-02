//! **rustc → aarch64 首光**（v27 M6-98）：`--target aarch64-unknown-none` 的
//! no_core crate 经 forge 后端编成对象，与 clang 汇编的 crt0 用 `ld.lld` 链接，
//! 在 `qemu-system-aarch64` 上**真执行**并以 semihosting 退出码断言结果。
//!
//! 为什么值得单独一条：它同时钉住三处会让"换目标"静默坏掉的地方——
//!
//! 1. 对象文件必须按 `--target` 建（曾 `TargetConfig::host()` ⇒ 写出 x86_64 COFF）；
//! 2. 裸机目标的 ELF 格式由 rustc 的已解析目标提供，不在 Forge 猜测默认格式；
//! 3. arm64 的 `BL` 调用重定位由**目标约定数据**给出（`R_AARCH64_CALL26` 位段），
//!    不是 4 字节字节位移；以及 arm64 谱面的 StackAddr/Load/Store 降级规则
//!    （`main` 里就有栈槽与调用）。
//! 4. global_asm 子 rustc 必须使用同一目标；交付对象包含 Rust → asm → Rust 的引用。
//!
//! 缺 `clang`/`ld.lld`/QEMU/后端 dylib 时**明确 SKIP**（不假绿、也不误红）。

use std::io::Read;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::process::Stdio;
use std::time::{Duration, Instant};

#[path = "arm64_exec/atomic_access.rs"]
mod atomic_access;
#[path = "arm64_exec/drop_boundary.rs"]
mod drop_boundary;
#[path = "arm64_exec/integer_values.rs"]
mod integer_values;
#[path = "arm64_exec/panic_boundary.rs"]
mod panic_boundary;
#[path = "arm64_exec/volatile_access.rs"]
mod volatile_access;

fn workspace_root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("..")
        .join("..")
        .join("..")
}

fn backend_dll() -> PathBuf {
    workspace_root()
        .join("target")
        .join("debug")
        .join("forge_rustc.dll")
}

/// LLVM配置和PATH共用测试工具解析，不猜测安装器目录。
fn tool(name: &str) -> Option<PathBuf> {
    forge_test_model::tools::find_llvm(name)
}

/// QEMU system-mode aarch64：`QEMU_AARCH64`显式覆盖 → PATH。
fn qemu_aarch64() -> Option<PathBuf> {
    forge_test_model::tools::find_program("QEMU_AARCH64", "qemu-system-aarch64")
}

fn run(cmd: &mut Command) -> std::process::Output {
    // 裸机异常可能陷入无限循环；超时必须终止并回收子进程。
    // 同时排空两个管道，避免编译器诊断填满管道后与 wait 相互等待。
    let timeout = if cmd.get_program().to_string_lossy().contains("qemu") {
        Duration::from_secs(30)
    } else {
        Duration::from_secs(300)
    };
    let mut child = cmd
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap_or_else(|e| panic!("启动 {cmd:?} 失败：{e}"));
    let drain = |mut pipe: Box<dyn Read + Send>| {
        std::thread::spawn(move || {
            let mut bytes = Vec::new();
            pipe.read_to_end(&mut bytes).unwrap();
            bytes
        })
    };
    let stdout = drain(Box::new(child.stdout.take().unwrap()));
    let stderr = drain(Box::new(child.stderr.take().unwrap()));
    let start = Instant::now();
    let mut timed_out = false;
    let status = loop {
        if let Some(status) = child.try_wait().unwrap() {
            break status;
        }
        if start.elapsed() >= timeout {
            timed_out = true;
            let _ = child.kill();
            break child.wait().unwrap();
        }
        std::thread::sleep(Duration::from_millis(20));
    };
    let output = std::process::Output {
        status,
        stdout: stdout.join().unwrap(),
        stderr: stderr.join().unwrap(),
    };
    assert!(
        !timed_out,
        "{cmd:?} 超时（{timeout:?}）：\n{}\n{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    output
}

fn assert_ok(out: &std::process::Output, what: &str) {
    assert!(
        out.status.success(),
        "{what} 失败：\n{}",
        String::from_utf8_lossy(&out.stderr)
    );
}

/// no_core crate：main → asm_bridge → pick 走真实 AAPCS64 调用及 CALL26 重定位，
/// 过对齐零静态对象经过 BSS，先由独立 crt0 验证初始零值，再由 Rust 写入并读回。
const PROBE_RS: &str = r#"
#![feature(no_core, lang_items, decl_macro, rustc_attrs, auto_traits)]
#![no_core]
#![no_main]
#![allow(internal_features)]

#[lang = "sized"]
trait Sized: MetaSized {}
#[lang = "meta_sized"]
trait MetaSized: PointeeSized {}
#[lang = "pointee_sized"]
trait PointeeSized {}
#[lang = "copy"]
trait Copy {}
impl Copy for u64 {}
#[lang = "freeze"]
unsafe auto trait Freeze {}
#[lang = "drop_glue"]
// no_core 夹具只使用无析构的整数存储；静态对象查询仍要求注册 drop_glue 语言项。
unsafe fn drop_in_place<T: PointeeSized>(_: *mut T) {}

#[rustc_builtin_macro]
macro global_asm() { /* compiler built-in */ }
global_asm!(
    ".text", ".globl asm_bridge", "asm_bridge:",
    "stp x29, x30, [sp, #-16]!", "bl pick", "ldp x29, x30, [sp], #16", "ret",
);
unsafe extern "C" { fn asm_bridge(a: u64, b: u64) -> u64; }

#[inline(never)]
#[unsafe(no_mangle)]
pub extern "C" fn pick(a: u64, _b: u64) -> u64 { a }

#[repr(C, align(64))]
pub struct State(u64);
#[unsafe(no_mangle)]
pub static mut ZERO_STATE: State = State(0);
#[unsafe(no_mangle)]
pub extern "C" fn main() -> u64 { unsafe {
    ZERO_STATE.0 = asm_bridge(42, ZERO_STATE.0);
    ZERO_STATE.0
} }
"#;

/// crt0：设栈 → `bl main` → semihosting `SYS_EXIT`（reason 0x20026，status=x0）。
/// 与 `forge-tests` 的 qemu 夹具同构，但这里刻意用 clang 汇编而不是手写字节。
/// AAPCS64 入口允许 FP/SIMD 保存与搬运，即使源程序只计算整数也须先启用它们。
const CRT0_S: &str = r#"
.text
.global _start
_start:
    mrs x9, cpacr_el1
    orr x9, x9, #0x300000
    msr cpacr_el1, x9
    isb
    ldr x0, =0x40080000
    mov sp, x0
    adrp x3, ZERO_STATE
    add x3, x3, :lo12:ZERO_STATE
    ldr x4, [x3]
    cbnz x4, bad_zero
    bl main
    b finish
bad_zero:
    mov x0, #1
finish:
    sub sp, sp, #16
    movz x2, #0x2, lsl #16
    movk x2, #0x26
    str x2, [sp]
    str x0, [sp, #8]
    mov x1, sp
    mov x0, #0x18
    hlt #0xf000
"#;

#[test]
fn rustc_aarch64_object_links_and_runs_under_qemu() {
    let dll = backend_dll();
    if !dll.is_file() {
        eprintln!(
            "SKIP: 后端 dylib 缺失（{}）——先 `cargo build -p forge-rustc`",
            dll.display()
        );
        return;
    }
    let (Some(clang), Some(ldlld)) = (tool("clang"), tool("ld.lld")) else {
        eprintln!("SKIP: 缺 clang / ld.lld（aarch64 交叉汇编/链接需要）");
        return;
    };
    let Some(qemu) = qemu_aarch64() else {
        eprintln!("SKIP: qemu-system-aarch64 未安装");
        return;
    };
    let rustc = std::env::var_os("RUSTC").map_or_else(|| "rustc".into(), PathBuf::from);

    let dir = workspace_root()
        .join("target")
        .join("tmp")
        .join("arm64-rustc-exec");
    std::fs::create_dir_all(&dir).expect("创建产物目录");
    let src = dir.join("probe.rs");
    let crt0_s = dir.join("crt0.s");
    let obj = dir.join("probe.o");
    let crt0_o = dir.join("crt0.o");
    let elf = dir.join("probe.elf");
    std::fs::write(&src, PROBE_RS).expect("写 probe.rs");
    std::fs::write(&crt0_s, CRT0_S).expect("写 crt0.s");

    // ① forge 后端编出 aarch64 对象。
    let out = run(Command::new(&rustc).current_dir(&dir).args([
        format!("-Zcodegen-backend={}", dll.display()).as_str(),
        "--target",
        "aarch64-unknown-none",
        "-C",
        "panic=abort",
        "-C",
        "opt-level=0",
        "--emit=obj",
        src.to_str().unwrap(),
        "-o",
        obj.to_str().unwrap(),
    ]));
    assert_ok(&out, "rustc --target aarch64-unknown-none");
    // ② 对象必须是 **ELF64 / AArch64**（不是 host 的 COFF/x86-64）。
    let bytes = std::fs::read(&obj).expect("读对象");
    // 合成保留各输入的段；核对 Rust 函数所属段，不能只看汇编段或 ELF 起始地址。
    {
        use object_file::{Object, ObjectSection, ObjectSymbol};
        let file = object_file::File::parse(bytes.as_slice()).unwrap();
        let zero = file
            .symbols()
            .find(|s| s.name() == Ok("ZERO_STATE"))
            .unwrap();
        let section = file
            .section_by_index(zero.section_index().unwrap())
            .unwrap();
        assert_eq!(section.kind(), object_file::SectionKind::UninitializedData);
        assert!(section.data().unwrap().is_empty());
        assert_eq!(zero.size(), 64);
        assert!(section.align() >= 64);
        for name in ["pick", "main"] {
            let symbol = file
                .symbols()
                .find(|s| s.is_definition() && s.name() == Ok(name))
                .unwrap();
            let section = file
                .section_by_index(symbol.section_index().unwrap())
                .unwrap();
            assert!(section.align() >= 4, "{name} 丢失编码入口对齐");
            assert_eq!(symbol.address() % 4, 0);
            let object_file::SymbolFlags::Elf { st_other, .. } = symbol.flags() else {
                panic!("ELF symbol flags required");
            };
            assert_eq!(
                st_other.visibility(),
                object_file::elf::STV_DEFAULT,
                "{name} 默认可见性不能在对象出口变成 hidden"
            );
        }
    }
    assert_eq!(
        &bytes[0..4],
        b"\x7fELF",
        "对象不是 ELF（目标三元组没生效？）"
    );
    let machine = u16::from_le_bytes([bytes[18], bytes[19]]);
    assert_eq!(
        machine, 183,
        "e_machine 必须是 EM_AARCH64(183)，实际 {machine}"
    );

    // ③ 独立 LLVM crt0 仅链接用户对象，不单独传 forge_global_asm.o。
    // 子 rustc 用错宿主目标会编译失败；合成遗漏汇编会在这里报 asm_bridge 未解析。
    let out = run(Command::new(clang).args([
        "--target=aarch64-unknown-none",
        "-c",
        crt0_s.to_str().unwrap(),
        "-o",
        crt0_o.to_str().unwrap(),
    ]));
    assert_ok(&out, "clang 汇编 crt0");
    let out = run(Command::new(ldlld).args([
        "-m",
        "aarch64elf",
        "-Ttext=0x40000000",
        "--entry=_start",
        crt0_o.to_str().unwrap(),
        obj.to_str().unwrap(),
        "-o",
        elf.to_str().unwrap(),
    ]));
    assert_ok(&out, "ld.lld 链接");
    assert!(elf.is_file(), "链接产物缺失");

    // ④ QEMU 真执行：先验证 BSS 零值，pick(42,0) 写入并读回 → 退出码 42。
    let out = run(Command::new(&qemu).args([
        "-M",
        "virt",
        "-cpu",
        "cortex-a57",
        "-kernel",
        elf.to_str().unwrap(),
        "-nographic",
        "-semihosting-config",
        "enable=on,target=native",
        "-monitor",
        "none",
        "-serial",
        "none",
        "-no-reboot",
    ]));
    let code = out
        .status
        .code()
        .unwrap_or_else(|| panic!("qemu 异常终止：\n{}", String::from_utf8_lossy(&out.stderr)));
    assert_eq!(
        code & 0xFF,
        42,
        "aarch64 执行结果应为 42（BSS 读写及 pick 调用），got {code}（产物：{}）",
        dir.display()
    );
}
/// **aarch64 + `core` 首光**（v27 M6-105）：`#![no_std]` crate 真的用到 LLVM 编的
/// `core`（`cmp::max/min`、`mem::size_of`），forge 后端编出对象，与
/// `libcore.rlib` + `libcompiler_builtins.rlib` 一起 `ld.lld` 链接后在 QEMU 真跑。
///
/// 为什么值得一条独立测试：
/// 1. **标准库来源**：离线装不上 `rust-std-aarch64-unknown-none`，但 `rust-src` 在本地
///    ⇒ 用 Cargo build-std 为目标编 `core`/`compiler_builtins`，所有探针共享缓存；
///    Cargo 检查工具链、源码和配置身份，升级后不能复用旧 rlib。
/// 2. **debug 溢出检查**：`opt-level=0` 默认开 `debug-assertions` ⇒ `a + b` 会发
///    `SaddOverflow`（走谱里的 `ADDS`+`CSEL` 标志规则）；结果正确即证明标志位序列对。
/// 3. 跨编译器边界（forge 编的 crate ↔ LLVM 编的 core）的 aapcs64 调用与返回。
const CORE_PROBE_RS: &str = r#"
#![no_std]
#![no_main]

use core::panic::PanicInfo;

#[panic_handler]
fn panic(_: &PanicInfo) -> ! {
    loop {}
}

#[unsafe(no_mangle)]
pub extern "C" fn forge_entry(a: i32, b: i32) -> i32 {
    let m = core::cmp::max(a, b);
    let n = core::cmp::min(a + 1, b + 2);
    let sz = core::mem::size_of::<u64>() as i32;
    m + n + sz
}
"#;

/// crt0（带实参与 `core` 调用）：`forge_entry(1,2)` = max(1,2)+min(2,4)+8 = 12。
/// 启用目标 ABI 可用的 FP/SIMD 文件，不能按探针源类型区分启动环境；
/// 完整保存义务也会产生浮点 load/store。未启用时会在序言陷入异常向量。
const CORE_CRT0_S: &str = r#"
.text
.global _start
_start:
    mrs x9, cpacr_el1
    orr x9, x9, #0x300000
    msr cpacr_el1, x9
    isb
    ldr x9, =0x40080000
    mov sp, x9
    mov x0, #1
    mov x1, #2
    bl forge_entry
    sub sp, sp, #16
    movz x2, #0x2, lsl #16
    movk x2, #0x26
    str x2, [sp]
    str x0, [sp, #8]
    mov x1, sp
    mov x0, #0x18
    hlt #0xf000
"#;

/// **core 链接所需的 mem* 兜底**（v27 M6-112）：带 debug-assertions 的 core 会把
/// `escape_ascii`/`dec2flt` 这类"只编不跑"的代码也拉进来，它们引用 `memset/memcpy/
/// memcmp/__udivti3`（`compiler_builtins` 的 mem feature 只覆盖 aarch64 的一部分）。
/// 不参与被测路径，只让链接通过；不带断言的两档用不到它们、链上也无害。
const CORE_STUBS_S: &str = r#"
.text
.global memcmp
memcmp:
    cbz x2, 2f
1:
    ldrb w3, [x0], #1
    ldrb w4, [x1], #1
    subs w5, w3, w4
    b.ne 3f
    subs x2, x2, #1
    b.ne 1b
2:
    mov x0, #0
    ret
3:
    mov x0, x5
    ret

.global memset
memset:
    mov x3, x0
    cbz x2, 2f
1:
    strb w1, [x3], #1
    subs x2, x2, #1
    b.ne 1b
2:
    ret

.global memcpy
memcpy:
    mov x3, x0
    cbz x2, 2f
1:
    ldrb w4, [x1], #1
    strb w4, [x3], #1
    subs x2, x2, #1
    b.ne 1b
2:
    ret

.global __udivti3
__udivti3:
    mov x0, #0
    mov x1, #0
    ret
"#;
#[test]
fn rustc_aarch64_core_probe_runs_under_qemu() {
    let dll = backend_dll();
    if !dll.is_file() {
        eprintln!("SKIP: 后端 dylib 缺失（先 `cargo build -p forge-rustc`）");
        return;
    }
    let (Some(clang), Some(ldlld)) = (tool("clang"), tool("ld.lld")) else {
        eprintln!("SKIP: 缺 clang / ld.lld");
        return;
    };
    let Some(qemu) = qemu_aarch64() else {
        eprintln!("SKIP: qemu-system-aarch64 未安装");
        return;
    };
    let rustc = std::env::var_os("RUSTC").map_or_else(|| "rustc".into(), PathBuf::from);

    let dir = workspace_root()
        .join("target")
        .join("tmp")
        .join("arm64-core-probe");
    let dir = dir.join("core_probe");
    let libraries =
        forge_test_model::sysroot::build(&workspace_root(), &rustc, "aarch64-unknown-none", run)
            .expect("Cargo 构建客体标准库");
    std::fs::create_dir_all(&dir).expect("创建测试产物目录");
    let core = &libraries.core.rlib;
    let cb = &libraries.compiler_builtins.rlib;

    let src = dir.join("probe_core.rs");
    let obj = dir.join("probe_core.o");
    let crt0_s = dir.join("crt0_core.s");
    let crt0_o = dir.join("crt0_core.o");
    let elf = dir.join("probe_core.elf");
    std::fs::write(&src, CORE_PROBE_RS).expect("写 probe_core.rs");
    std::fs::write(&crt0_s, CORE_CRT0_S).expect("写 crt0_core.s");

    let out = run(libraries.rustc_command(&rustc).current_dir(&dir).args([
        format!("-Zcodegen-backend={}", dll.display()).as_str(),
        "--target",
        "aarch64-unknown-none",
        "--edition",
        "2021",
        "--crate-type",
        "lib",
        "-C",
        "panic=abort",
        "-C",
        "opt-level=0",
        "--emit=obj",
        src.to_str().unwrap(),
        "-o",
        obj.to_str().unwrap(),
    ]));
    assert_ok(&out, "forge 编 #![no_std] + core 的 crate");

    let out = run(Command::new(&clang).args([
        "--target=aarch64-unknown-none",
        "-c",
        crt0_s.to_str().unwrap(),
        "-o",
        crt0_o.to_str().unwrap(),
    ]));
    assert_ok(&out, "clang 汇编 core crt0");
    // panic lang item 会拉入 core 的整个 CGU；裸机按入口保留可达段，
    // 不要求未调用的字符串／浮点解析函数也具备 libc。可达 panic 路径仍须完整链接。
    let out = run(Command::new(&ldlld).args([
        "-m",
        "aarch64elf",
        "-Ttext=0x40000000",
        "--entry=_start",
        "--gc-sections",
        crt0_o.to_str().unwrap(),
        obj.to_str().unwrap(),
        core.to_str().unwrap(),
        cb.to_str().unwrap(),
        "-o",
        elf.to_str().unwrap(),
    ]));
    assert_ok(&out, "ld.lld 链接 core 探针");
    let out = run(Command::new(&qemu).args([
        "-M",
        "virt",
        "-cpu",
        "cortex-a57",
        "-kernel",
        elf.to_str().unwrap(),
        "-nographic",
        "-semihosting-config",
        "enable=on,target=native",
        "-monitor",
        "none",
        "-serial",
        "none",
        "-no-reboot",
    ]));
    let code = out
        .status
        .code()
        .unwrap_or_else(|| panic!("qemu 异常终止：\n{}", String::from_utf8_lossy(&out.stderr)));
    assert_eq!(
        code & 0xFF,
        12,
        "core 探针结果应为 12（max(1,2)+min(2,4)+8），got {code}（产物：{}）",
        dir.display()
    );
}
/// **scaled 溢出真执行守卫**（v27 M6-107）：40 个跨调用活跃的标量值把寄存器压力拉满，
/// 溢出槽会落到 `sp + >255B`——只有 scaled `str/ldr [sp,#imm]` 能表达。该用例同时：
///
/// 1. QEMU 真跑出 `(Σ 期望 1039) % 100 = 39`；
/// 2. 对**对象字节**断言：机器码里 **没有** unscaled `stur/ldur`（顶层 0xF8），
///    但**有**至少一条 `str [sp, #imm>255]`（scaled imm12 的 imm ≥ 32）。
///
/// 为什么需要它：矩阵用例的帧都很浅（imm9 也能编过），单靠它们无法区分"换了 scaled
/// 形态"与"碰巧偏移还小"。
#[test]
fn rustc_aarch64_scaled_spill_probe_runs_under_qemu() {
    let dll = backend_dll();
    if !dll.is_file() {
        eprintln!("SKIP: 后端 dylib 缺失（先 `cargo build -p forge-rustc`）");
        return;
    }
    let (Some(clang), Some(ldlld)) = (tool("clang"), tool("ld.lld")) else {
        eprintln!("SKIP: 缺 clang / ld.lld");
        return;
    };
    let Some(qemu) = qemu_aarch64() else {
        eprintln!("SKIP: qemu-system-aarch64 未安装");
        return;
    };
    let rustc = std::env::var_os("RUSTC").map_or_else(|| "rustc".into(), PathBuf::from);

    let dir = workspace_root()
        .join("target")
        .join("tmp")
        .join("arm64-core-probe");
    let dir = dir.join("scaled_spill");
    let libraries =
        forge_test_model::sysroot::build(&workspace_root(), &rustc, "aarch64-unknown-none", run)
            .expect("Cargo 构建客体标准库");
    std::fs::create_dir_all(&dir).expect("创建测试产物目录");
    let core = &libraries.core.rlib;
    let cb = &libraries.compiler_builtins.rlib;

    // 40 个标量跨 `bump` 调用活跃 ⇒ 必然溢出（寄存器池装不下）。
    let mut src_text = String::from(
        r#"#![no_std]
#![no_main]

use core::panic::PanicInfo;

#[panic_handler]
fn panic(_: &PanicInfo) -> ! { loop {} }

#[inline(never)]
pub extern "C" fn bump(x: i64) -> i64 { x * 3 + 1 }

#[unsafe(no_mangle)]
pub extern "C" fn forge_entry(a: i32, b: i32) -> i32 {
"#,
    );
    for i in 0..40 {
        src_text.push_str(&format!("    let x{i} = (a as i64) + (b as i64) + {i};\n"));
    }
    src_text
        .push_str("    let x0 = bump(x0);\n    let x20 = bump(x20);\n    let x39 = bump(x39);\n");
    let sum = (0..40)
        .map(|i| format!("x{i}"))
        .collect::<Vec<_>>()
        .join(" + ");
    src_text.push_str(&format!("    let s = {sum};\n    (s % 100) as i32\n}}\n"));

    let src = dir.join("probe_scaled_spill.rs");
    let obj = dir.join("probe_scaled_spill.o");
    let crt0_s = dir.join("crt0_scaled_spill.s");
    let crt0_o = dir.join("crt0_scaled_spill.o");
    let elf = dir.join("probe_scaled_spill.elf");
    std::fs::write(&src, &src_text).expect("写 probe_scaled_spill.rs");
    std::fs::write(&crt0_s, CORE_CRT0_S).expect("写 crt0_scaled_spill.s");

    let out = run(libraries.rustc_command(&rustc).current_dir(&dir).args([
        format!("-Zcodegen-backend={}", dll.display()).as_str(),
        "--target",
        "aarch64-unknown-none",
        "--edition",
        "2021",
        "--crate-type",
        "lib",
        "-C",
        "panic=abort",
        "-C",
        "opt-level=0",
        "-C",
        "debug-assertions=off",
        "-C",
        "overflow-checks=off",
        "--emit=obj",
        src.to_str().unwrap(),
        "-o",
        obj.to_str().unwrap(),
    ]));
    assert_ok(&out, "forge 编 scaled 溢出探针");

    // 字节层断言：没有 unscaled STUR/LDUR（顶层 0xF8），且有 scaled imm12 ≥ 32（>255B）。
    let bytes = std::fs::read(&obj).expect("读对象");
    let mut unscaled = 0usize;
    let mut wide_scaled = 0usize;
    for w in bytes.windows(4).step_by(4) {
        let word = u32::from_le_bytes([w[0], w[1], w[2], w[3]]);
        if (word >> 24) == 0xF8 {
            unscaled += 1;
        }
        // `str/ldr x, [sp,#imm]`：顶层 0xF9、Rn=31、imm12（以 8 缩放）≥ 32。
        if (word >> 24) == 0xF9 && ((word >> 5) & 0x1F) == 31 && ((word >> 10) & 0xFFF) >= 32 {
            wide_scaled += 1;
        }
    }
    assert_eq!(
        unscaled,
        0,
        "溢出/帧件不应再发 unscaled STUR/LDUR（顶层 0xF8）：{unscaled} 条（产物：{}）",
        dir.display()
    );
    assert!(
        wide_scaled > 0,
        "应出现 scaled 且偏移 >255B 的 str/ldr [sp]（imm12≥32）：{wide_scaled} 条（产物：{}）",
        dir.display()
    );

    let out = run(Command::new(&clang).args([
        "--target=aarch64-unknown-none",
        "-c",
        crt0_s.to_str().unwrap(),
        "-o",
        crt0_o.to_str().unwrap(),
    ]));
    assert_ok(&out, "clang 汇编 scaled 溢出 crt0");
    let out = run(Command::new(&ldlld).args([
        "-m",
        "aarch64elf",
        "-Ttext=0x40000000",
        "--entry=_start",
        "--gc-sections",
        crt0_o.to_str().unwrap(),
        obj.to_str().unwrap(),
        core.to_str().unwrap(),
        cb.to_str().unwrap(),
        "-o",
        elf.to_str().unwrap(),
    ]));
    assert_ok(&out, "ld.lld 链接 scaled 溢出探针");
    let out = run(Command::new(&qemu).args([
        "-M",
        "virt",
        "-cpu",
        "cortex-a57",
        "-kernel",
        elf.to_str().unwrap(),
        "-nographic",
        "-semihosting-config",
        "enable=on,target=native",
        "-monitor",
        "none",
        "-serial",
        "none",
        "-no-reboot",
    ]));
    let code = out
        .status
        .code()
        .unwrap_or_else(|| panic!("qemu 异常终止：\n{}", String::from_utf8_lossy(&out.stderr)));
    assert_eq!(
        code & 0xFF,
        39,
        "scaled 溢出探针结果应为 39（Σ 1039 % 100），got {code}（产物：{}）",
        dir.display()
    );
}
/// **ZST 聚合字段守卫**（v27 M6-116）：`()` 字段没有内存表示。
///
/// 聚合构造的字段写入路径（`lower/statement.rs`）对每个字段都 `lower_operand` + `Store`；
/// 单位字段的 `map_type` 是 VOID ⇒ 造出 `Iconst ty=VOID`（`ValDesc.bits = 0`）⇒
/// `Store no matching rule`（真实 fmt/sort 程序在 O0 全部卡在这里）。ZST 字段跳过即修好。
///
/// 断言真执行：a=1,b=2 ⇒ S{a=3} ⇒ 3+3+1 = **7**。
#[test]
fn rustc_aarch64_zst_aggregate_probe_runs_under_qemu() {
    let dll = backend_dll();
    if !dll.is_file() {
        eprintln!("SKIP: 后端 dylib 缺失（先 `cargo build -p forge-rustc`）");
        return;
    }
    let (Some(clang), Some(ldlld)) = (tool("clang"), tool("ld.lld")) else {
        eprintln!("SKIP: 缺 clang / ld.lld");
        return;
    };
    let Some(qemu) = qemu_aarch64() else {
        eprintln!("SKIP: qemu-system-aarch64 未安装");
        return;
    };
    let rustc = std::env::var_os("RUSTC").map_or_else(|| "rustc".into(), PathBuf::from);

    let dir = workspace_root()
        .join("target")
        .join("tmp")
        .join("arm64-core-probe")
        .join("zst_agg");
    let libraries =
        forge_test_model::sysroot::build(&workspace_root(), &rustc, "aarch64-unknown-none", run)
            .expect("Cargo 构建客体标准库");
    std::fs::create_dir_all(&dir).expect("创建测试产物目录");
    let core = &libraries.core.rlib;
    let cb = &libraries.compiler_builtins.rlib;

    let src_text = r#"#![no_std]
#![no_main]

use core::panic::PanicInfo;

#[panic_handler]
fn panic(_: &PanicInfo) -> ! { loop {} }

struct S { a: i32, b: () }

#[unsafe(no_mangle)]
pub extern "C" fn forge_entry(a: i32, b: i32) -> i32 {
    let s = S { a: a + b, b: () };
    let t = (s.a, ());
    s.a + t.0 + a
}
"#;

    let src = dir.join("probe_zst_agg.rs");
    let obj = dir.join("probe_zst_agg.o");
    let crt0_s = dir.join("crt0_zst_agg.s");
    let crt0_o = dir.join("crt0_zst_agg.o");
    let elf = dir.join("probe_zst_agg.elf");
    std::fs::write(&src, src_text).expect("写 probe_zst_agg.rs");
    std::fs::write(&crt0_s, CORE_CRT0_S).expect("写 crt0_zst_agg.s");

    let out = run(libraries.rustc_command(&rustc).current_dir(&dir).args([
        format!("-Zcodegen-backend={}", dll.display()).as_str(),
        "--target",
        "aarch64-unknown-none",
        "--edition",
        "2021",
        "--crate-type",
        "lib",
        "-C",
        "panic=abort",
        "-C",
        "opt-level=0",
        "-C",
        "debug-assertions=off",
        "-C",
        "overflow-checks=off",
        "--emit=obj",
        src.to_str().unwrap(),
        "-o",
        obj.to_str().unwrap(),
    ]));
    assert_ok(&out, "forge 编 ZST 聚合探针");

    let out = run(Command::new(&clang).args([
        "--target=aarch64-unknown-none",
        "-c",
        crt0_s.to_str().unwrap(),
        "-o",
        crt0_o.to_str().unwrap(),
    ]));
    assert_ok(&out, "clang 汇编 ZST 聚合 crt0");
    let out = run(Command::new(&ldlld).args([
        "-m",
        "aarch64elf",
        "-Ttext=0x40000000",
        "--entry=_start",
        crt0_o.to_str().unwrap(),
        obj.to_str().unwrap(),
        core.to_str().unwrap(),
        cb.to_str().unwrap(),
        "-o",
        elf.to_str().unwrap(),
    ]));
    assert_ok(&out, "ld.lld 链接 ZST 聚合探针");
    let out = run(Command::new(&qemu).args([
        "-M",
        "virt",
        "-cpu",
        "cortex-a57",
        "-kernel",
        elf.to_str().unwrap(),
        "-nographic",
        "-semihosting-config",
        "enable=on,target=native",
        "-monitor",
        "none",
        "-serial",
        "none",
        "-no-reboot",
    ]));
    let code = out
        .status
        .code()
        .unwrap_or_else(|| panic!("qemu 异常终止：\n{}", String::from_utf8_lossy(&out.stderr)));
    assert_eq!(
        code & 0xFF,
        7,
        "ZST 聚合探针结果应为 7（got {code}；产物：{}）",
        dir.display()
    );
}
/// **大帧守卫**（v27 M6-115）：帧 > 4095 字节时 `sub sp, sp, #imm12` 一条写不出来。
///
/// 之前只在 `frame_alloc` 上按槽的 `min/max` 分块；`frame_set`（fp ← sp + frame）
/// 仍是一条 `add imm12`，实测 `[u64; 600]`（4800B，帧 5936B）直接编译失败：
/// `Addimmx: immediate 5936 out of range [0, 4095]`。现在两处都按槽范围分块，
/// 落点仍是 frame_size（中间值不参与语义）。
///
/// 断言真执行：a=1 ⇒ big[i] = 3i+1 ⇒ big[0]+big[599] = 1+1798 = **1799**。
#[test]
fn rustc_aarch64_big_frame_probe_runs_under_qemu() {
    let dll = backend_dll();
    if !dll.is_file() {
        eprintln!("SKIP: 后端 dylib 缺失（先 `cargo build -p forge-rustc`）");
        return;
    }
    let (Some(clang), Some(ldlld)) = (tool("clang"), tool("ld.lld")) else {
        eprintln!("SKIP: 缺 clang / ld.lld");
        return;
    };
    let Some(qemu) = qemu_aarch64() else {
        eprintln!("SKIP: qemu-system-aarch64 未安装");
        return;
    };
    let rustc = std::env::var_os("RUSTC").map_or_else(|| "rustc".into(), PathBuf::from);

    let dir = workspace_root()
        .join("target")
        .join("tmp")
        .join("arm64-core-probe")
        .join("big_frame");
    let libraries =
        forge_test_model::sysroot::build(&workspace_root(), &rustc, "aarch64-unknown-none", run)
            .expect("Cargo 构建客体标准库");
    std::fs::create_dir_all(&dir).expect("创建测试产物目录");
    let core = &libraries.core.rlib;
    let cb = &libraries.compiler_builtins.rlib;

    let src_text = r#"#![no_std]
#![no_main]

use core::panic::PanicInfo;

#[panic_handler]
fn panic(_: &PanicInfo) -> ! { loop {} }

#[unsafe(no_mangle)]
pub extern "C" fn forge_entry(a: i32) -> i32 {
    let mut big = [0u64; 600];
    let mut i = 0usize;
    while i < big.len() {
        big[i] = (i as u64).wrapping_mul(3).wrapping_add(a as u64);
        i += 1;
    }
    big[0].wrapping_add(big[599]) as i32
}
"#
    .to_string();

    let src = dir.join("probe_big_frame.rs");
    let crt0_s = dir.join("crt0_big_frame.s");
    let crt0_o = dir.join("crt0_big_frame.o");
    std::fs::write(&src, &src_text).expect("写 probe_big_frame.rs");
    std::fs::write(&crt0_s, CORE_CRT0_S).expect("写 crt0_big_frame.s");

    for opt in ["0", "2"] {
        let obj = dir.join(format!("probe_big_frame_o{opt}.o"));
        let elf = dir.join(format!("probe_big_frame_o{opt}.elf"));
        let out = run(libraries.rustc_command(&rustc).current_dir(&dir).args([
            format!("-Zcodegen-backend={}", dll.display()).as_str(),
            "--target",
            "aarch64-unknown-none",
            "--edition",
            "2021",
            "--crate-type",
            "lib",
            "-C",
            "panic=abort",
            "-C",
            &format!("opt-level={opt}"),
            "-C",
            "debug-assertions=off",
            "-C",
            "overflow-checks=off",
            "--emit=obj",
            src.to_str().unwrap(),
            "-o",
            obj.to_str().unwrap(),
        ]));
        assert_ok(&out, &format!("forge 编大帧探针（O{opt}）"));

        let out = run(Command::new(&clang).args([
            "--target=aarch64-unknown-none",
            "-c",
            crt0_s.to_str().unwrap(),
            "-o",
            crt0_o.to_str().unwrap(),
        ]));
        assert_ok(&out, "clang 汇编大帧 crt0");
        let out = run(Command::new(&ldlld).args([
            "-m",
            "aarch64elf",
            "-Ttext=0x40000000",
            "--entry=_start",
            "--gc-sections",
            crt0_o.to_str().unwrap(),
            obj.to_str().unwrap(),
            core.to_str().unwrap(),
            cb.to_str().unwrap(),
            "-o",
            elf.to_str().unwrap(),
        ]));
        assert_ok(&out, &format!("ld.lld 链接大帧探针（O{opt}）"));
        let out = run(Command::new(&qemu).args([
            "-M",
            "virt",
            "-cpu",
            "cortex-a57",
            "-kernel",
            elf.to_str().unwrap(),
            "-nographic",
            "-semihosting-config",
            "enable=on,target=native",
            "-monitor",
            "none",
            "-serial",
            "none",
            "-no-reboot",
        ]));
        let code = out.status.code().unwrap_or_else(|| {
            panic!(
                "qemu 异常终止（O{opt}）：\n{}",
                String::from_utf8_lossy(&out.stderr)
            )
        });
        assert_eq!(
            code & 0xFF,
            1799 & 0xFF,
            "大帧探针结果应为 1799（got {code}，O{opt}；产物：{}）",
            dir.display()
        );
    }
}
/// **fmt 守卫**（v27 M6-118）：`core::fmt` 整数格式化 + 手写排序真执行。
///
/// 根因：`frame_layout_info` 的 **fp-inside** 分支只把栈槽平移设成 `fp_push_bytes`
/// （=16），漏了 callee-saved 保存区（x19..x28，最多 80B）。于是局部槽会落进
/// `[fp - fp_push - cs_bytes, fp)`：QEMU gdbstub 写观察点实测 `write_str` 的局部
/// `fp-0x40` 正是 `x24` 的保存槽 ⇒ 返回后 `x24` 被局部值覆盖 ⇒ 内层
/// `core::fmt::write` 的 `blr x24` 跳到 0。修法：栈槽平移 = `fp_push + cs_bytes`。
///
/// 断言真执行：a=1,b=2 ⇒ s=165、v[0]=3、v[9]=30、count_ones(165)=4、collatz(27)=111、
/// 格式化 `"165:3:30"` 长 8 ⇒ 165+3+30+4+111+8 = 321 ⇒ 低 8 位 **65**。
#[test]
fn rustc_aarch64_fmt_probe_runs_under_qemu() {
    let dll = backend_dll();
    if !dll.is_file() {
        eprintln!("SKIP: 后端 dylib 缺失（先 `cargo build -p forge-rustc`）");
        return;
    }
    let (Some(clang), Some(ldlld)) = (tool("clang"), tool("ld.lld")) else {
        eprintln!("SKIP: 缺 clang / ld.lld");
        return;
    };
    let Some(qemu) = qemu_aarch64() else {
        eprintln!("SKIP: qemu-system-aarch64 未安装");
        return;
    };
    let rustc = std::env::var_os("RUSTC").map_or_else(|| "rustc".into(), PathBuf::from);

    let dir = workspace_root()
        .join("target")
        .join("tmp")
        .join("arm64-core-probe")
        .join("fmt");
    let libraries =
        forge_test_model::sysroot::build(&workspace_root(), &rustc, "aarch64-unknown-none", run)
            .expect("Cargo 构建客体标准库");
    std::fs::create_dir_all(&dir).expect("创建测试产物目录");
    let core = &libraries.core.rlib;
    let cb = &libraries.compiler_builtins.rlib;

    let src_text = r#"#![no_std]
#![no_main]

use core::fmt::Write;
use core::panic::PanicInfo;

#[panic_handler]
fn panic(_: &PanicInfo) -> ! { loop {} }

struct Buf { data: [u8; 64], len: usize }

impl Write for Buf {
    fn write_str(&mut self, s: &str) -> core::fmt::Result {
        let mut i = 0usize;
        while i < s.len() {
            if self.len < self.data.len() {
                self.data[self.len] = s.as_bytes()[i];
                self.len += 1;
            }
            i += 1;
        }
        Ok(())
    }
}

fn collatz(mut x: u32) -> u32 {
    let mut steps = 0;
    while x != 1 {
        if x % 2 == 0 { x /= 2; } else { x = x * 3 + 1; }
        steps += 1;
    }
    steps
}

#[unsafe(no_mangle)]
pub extern "C" fn forge_entry(a: i32, b: i32) -> i32 {
    let mut v = [0i32; 10];
    let mut i = 0usize;
    while i < v.len() { v[i] = (a + b) * (i as i32 + 1); i += 1; }
    let mut s = 0i32;
    let mut k = 0usize;
    while k < v.len() { s += v[k]; k += 1; }
    let mut i2 = 1usize;
    while i2 < v.len() {
        let mut j = i2;
        while j > 0 && v[j - 1] > v[j] {
            let t = v[j - 1];
            v[j - 1] = v[j];
            v[j] = t;
            j -= 1;
        }
        i2 += 1;
    }
    let mut buf = Buf { data: [0u8; 64], len: 0 };
    let _ = write!(buf, "{}:{}:{}", s, v[0], v[9]);
    let opt: Option<i32> = if s > 0 { Some(s) } else { None };
    let bits = match opt { Some(x) => x.count_ones() as i32, None => 0 };
    let steps = collatz(27) as i32;
    (s + v[0] + v[9] + bits + steps + buf.len as i32) & 0xFF
}
"#;

    let src = dir.join("probe_fmt.rs");
    let crt0_s = dir.join("crt0_fmt.s");
    let crt0_o = dir.join("crt0_fmt.o");
    let stubs_s = dir.join("stubs_fmt.s");
    let stubs_o = dir.join("stubs_fmt.o");
    std::fs::write(&src, src_text).expect("写 probe_fmt.rs");
    std::fs::write(&crt0_s, CORE_CRT0_S).expect("写 crt0_fmt.s");
    std::fs::write(&stubs_s, CORE_STUBS_S).expect("写 stubs_fmt.s");

    for (src_s, out_o, what) in [(&crt0_s, &crt0_o, "crt0"), (&stubs_s, &stubs_o, "stubs")] {
        let out = run(Command::new(&clang).args([
            "--target=aarch64-unknown-none",
            "-c",
            src_s.to_str().unwrap(),
            "-o",
            out_o.to_str().unwrap(),
        ]));
        assert_ok(&out, &format!("clang 汇编 fmt {what}"));
    }

    // **O0/O1/O2 全档**（v27 M6-119）：O1/O2 会跑 IR pass 与 verifier——这一档是
    // 「`const-fold`/`pre` 产出合法 IR」与「优化后语义不变」的双重证明。
    for level in ["0", "1", "2"] {
        let obj = dir.join(format!("probe_fmt_o{level}.o"));
        let elf = dir.join(format!("probe_fmt_o{level}.elf"));
        let out = run(libraries.rustc_command(&rustc).current_dir(&dir).args([
            format!("-Zcodegen-backend={}", dll.display()).as_str(),
            "--target",
            "aarch64-unknown-none",
            "--edition",
            "2021",
            "--crate-type",
            "lib",
            "-C",
            "panic=abort",
            "-C",
            &format!("opt-level={level}"),
            "-C",
            "debug-assertions=off",
            "-C",
            "overflow-checks=off",
            "--emit=obj",
            src.to_str().unwrap(),
            "-o",
            obj.to_str().unwrap(),
        ]));
        assert_ok(&out, &format!("forge 编 fmt 探针（-O{level}）"));
        let out = run(Command::new(&ldlld).args([
            "-m",
            "aarch64elf",
            "-Ttext=0x40000000",
            "--entry=_start",
            crt0_o.to_str().unwrap(),
            stubs_o.to_str().unwrap(),
            obj.to_str().unwrap(),
            core.to_str().unwrap(),
            cb.to_str().unwrap(),
            "-o",
            elf.to_str().unwrap(),
        ]));
        assert_ok(&out, &format!("ld.lld 链接 fmt 探针（-O{level}）"));
        let out = run(Command::new(&qemu).args([
            "-M",
            "virt",
            "-cpu",
            "cortex-a57",
            "-kernel",
            elf.to_str().unwrap(),
            "-nographic",
            "-semihosting-config",
            "enable=on,target=native",
            "-monitor",
            "none",
            "-serial",
            "none",
            "-no-reboot",
        ]));
        let code = out.status.code().unwrap_or_else(|| {
            panic!(
                "qemu 异常终止（-O{level}）：\n{}",
                String::from_utf8_lossy(&out.stderr)
            )
        });
        assert_eq!(
            code & 0xFF,
            65,
            "fmt 探针 -O{level} 结果应为 65（got {code}；产物：{}）",
            dir.display()
        );
    }
}

/// **core::slice::sort_unstable 守卫**（v27 M6-122）：真实排序入口真执行。
///
/// 这是迄今最"重"的 core 程序：`ipnsort`/`smallsort`/`CopyOnDrop` + `ptr::swap`/
/// `ptr::copy`/`copy_nonoverlapping` + 函数项比较器（`&mut <i32 as PartialOrd>::lt`）。
/// 它一次性暴露了四类后端缺陷（全部在本轮修掉）：
///
/// - `CopyNonOverlapping` 每元素固定 8 字节（i32 越界 4 字节 + 4 对齐地址 `str x`
///   ⇒ arm64 Data Abort），且 `ptr::copy` 缺 memmove 反向分支（元素右移被复制成
///   `[2,2,4,3]`）；
/// - 小聚合（`MaybeUninit<[u8;4]>`）被 `map_type` 兜成 PTR ⇒ `swap_chunk` 用 8 字节
///   读写 4 字节对象；
/// - `TerminatorKind::Drop` 只连边、不调 drop glue ⇒ `CopyOnDrop` 从不写回 gap 元素；
/// - `size_of_val_raw::<[T]>` 按 unsized layout 得 0 ⇒ `swap_nonoverlapping` 整个跳过。
///
/// 修前 `[2,1].sort_unstable()` 得 `[2,2]`；修后对 16 元乱序数组排序并校验
/// 连续性（返回 `v[0]+v[15]==15`）。
///
/// 跑 **-O0/O1/O2 三档**（v27 M6-123）：`-O1+` 时 rustc 的 MIR inliner 会把
/// `#[inline]` 实例标成 available-externally 且不进 CGU 分区，而 forge 优化器
/// 没有内联 pass ⇒ 直接调用点会留未定义符号（`CopyOnDrop::drop`/`revswap`）。
/// 后端现在按 lowering 期登记的"被引用实例"做 fixpoint，把缺失实例补编进一个
/// 合成 CGU（`upstream_monomorphization` 为 None 的才补），三档都能链接真跑。
#[test]
fn rustc_aarch64_sort_probe_runs_under_qemu() {
    let dll = backend_dll();
    if !dll.is_file() {
        eprintln!("SKIP: 后端 dylib 缺失（先 `cargo build -p forge-rustc`）");
        return;
    }
    let (Some(clang), Some(ldlld)) = (tool("clang"), tool("ld.lld")) else {
        eprintln!("SKIP: 缺 clang / ld.lld");
        return;
    };
    let Some(qemu) = qemu_aarch64() else {
        eprintln!("SKIP: qemu-system-aarch64 未安装");
        return;
    };
    let rustc = std::env::var_os("RUSTC").map_or_else(|| "rustc".into(), PathBuf::from);

    let dir = workspace_root()
        .join("target")
        .join("tmp")
        .join("arm64-core-probe")
        .join("sort");
    let libraries =
        forge_test_model::sysroot::build(&workspace_root(), &rustc, "aarch64-unknown-none", run)
            .expect("Cargo 构建客体标准库");
    std::fs::create_dir_all(&dir).expect("创建测试产物目录");
    let core = &libraries.core.rlib;
    let cb = &libraries.compiler_builtins.rlib;

    let src_text = r#"#![no_std]
#![no_main]

use core::cmp::Ordering;
use core::panic::PanicInfo;

#[panic_handler]
fn panic(_: &PanicInfo) -> ! { loop {} }


#[unsafe(no_mangle)]
pub extern "C" fn forge_entry(a: i32, b: i32) -> i32 {
    let _ = (a, b);
    // ≤8B 枚举必须按**单个 8 字节值**传（KD-08）：按 rustc pair 拆两半时 hi 是
    // 1 字节 tag（`Option<i32>`），值被截成低 8 位。这里覆盖返回 + from_str 两路。
    #[inline(never)]
    fn opt_probe() -> Option<i32> { Some(0x1234) }
    match opt_probe() {
        Some(0x1234) => {}
        _ => return 207,
    }
    let parsed = "12345".parse::<i32>();
    if parsed.is_err() { return 208; }
    let n = parsed.ok().unwrap_or(0);
    if n != 12345 || ((n >> 8) & 0xFF) != 0x30 { return 209; }
    // -O2 会把 `Ok(0x12345678)` 常量传播成 8 字节聚合常量；必须按字节物化，
    // 落到标量兜底会变成全零（KD-08/O2 症状：match 得 0）。
    let pending: Result<i32, i32> = if a > 0 { Ok(0x12345678) } else { Err(1) };
    if pending != Ok(0x12345678) { return 206; }
    let mut v: [i32; 16] = [9, 3, 14, 1, 7, 12, 5, 2, 15, 8, 6, 11, 4, 13, 10, 0];
    v.sort_unstable();
    let mut k = 1usize;
    while k < v.len() {
        if v[k] != v[k - 1] + 1 { return 201; }
        k += 1;
    }
    // `Ord::cmp`（三路比较 `BinOp::Cmp` ⇒ `Ordering` repr(i8)，Less=-1 是负值）：
    // -O0 不内联/不常量折叠这条路径，负判别参与 switchInt 时必须按符号扩展
    //（否则 A64 的 32 位 CMPIMMW 用 0xFF 比 0xFFFF_FFFF 恒假）。
    let mut m = 0i32;
    if matches!(7.cmp(&3), Ordering::Greater) { m |= 1; }
    if matches!(3.cmp(&7), Ordering::Less) { m |= 2; }
    if matches!(5.cmp(&5), Ordering::Equal) { m |= 4; }
    if m != 7 { return 100 + m; }
    // `&str → &[u8]` 的胖指针 transmute（-O2 把 `str::as_bytes` 内联成它）：
    // 常量不在栈槽里，必须按 ScalarPair 写 ptr+len（旧实现写 `null`，
    // `PtrMetadata` 读 len=0）。
    let s: &str = "abcd";
    if s.as_bytes().len() != 4 { return 202; }
    if s.as_bytes()[0] != b'a' { return 203; }
    // `core::fmt`：自定义 `Write` + 多参 `write!`（kitchen 组合里的 fmt 段；
    // 曾因 `fmt::write` 的 `blr x24` 被保存槽覆盖而跳 0，见 M6-118）。
    struct Buf {
        data: [u8; 64],
        len: usize,
    }
    impl core::fmt::Write for Buf {
        fn write_str(&mut self, t: &str) -> core::fmt::Result {
            let mut j = 0usize;
            while j < t.len() {
                if self.len < self.data.len() {
                    self.data[self.len] = t.as_bytes()[j];
                    self.len += 1;
                }
                j += 1;
            }
            Ok(())
        }
    }
    let mut buf = Buf { data: [0u8; 64], len: 0 };
    let even = v.iter().copied().filter(|x| x % 2 == 0).sum::<i32>();
    use core::fmt::Write as _;
    if write!(&mut buf, "{}:{}", even, 12345).is_err() { return 210; }
    if buf.len != 8 { return 211; }
    if buf.data[0] != b'5' || buf.data[2] != b':' { return 212; }
    (v[0] + v[15]) & 0xFF
}
"#;

    let src = dir.join("probe_sort.rs");
    let crt0_s = dir.join("crt0_sort.s");
    let crt0_o = dir.join("crt0_sort.o");
    let stubs_s = dir.join("stubs_sort.s");
    let stubs_o = dir.join("stubs_sort.o");
    std::fs::write(&src, src_text).expect("写 probe_sort.rs");
    std::fs::write(&crt0_s, CORE_CRT0_S).expect("写 crt0_sort.s");
    std::fs::write(&stubs_s, CORE_STUBS_S).expect("写 stubs_sort.s");
    for (src_s, out_o, what) in [(&crt0_s, &crt0_o, "crt0"), (&stubs_s, &stubs_o, "stubs")] {
        let out = run(Command::new(&clang).args([
            "--target=aarch64-unknown-none",
            "-c",
            src_s.to_str().unwrap(),
            "-o",
            out_o.to_str().unwrap(),
        ]));
        assert_ok(&out, &format!("clang 汇编 sort {what}"));
    }

    // **O0/O1/O2 全档**（v27 M6-123）：-O1+ 的 MIR inliner 会把 `#[inline]`
    // 实例标成 available-externally 且不进 CGU 分区；这次靠后端的"按需补编"
    // 把被引用但未发射的实例补进合成 CGU，所以三档都能链接并真跑。
    for level in ["0", "1", "2"] {
        let obj = dir.join(format!("probe_sort_o{level}.o"));
        let elf = dir.join(format!("probe_sort_o{level}.elf"));
        let out = run(libraries.rustc_command(&rustc).current_dir(&dir).args([
            format!("-Zcodegen-backend={}", dll.display()).as_str(),
            "--target",
            "aarch64-unknown-none",
            "--edition",
            "2021",
            "--crate-type",
            "lib",
            "-C",
            "panic=abort",
            "-C",
            &format!("opt-level={level}"),
            "-C",
            "debug-assertions=off",
            "-C",
            "overflow-checks=off",
            "--emit=obj",
            src.to_str().unwrap(),
            "-o",
            obj.to_str().unwrap(),
        ]));
        assert_ok(&out, &format!("forge 编 sort 探针（-O{level}）"));
        let out = run(Command::new(&ldlld).args([
            "-m",
            "aarch64elf",
            "-Ttext=0x40000000",
            "--entry=_start",
            crt0_o.to_str().unwrap(),
            stubs_o.to_str().unwrap(),
            obj.to_str().unwrap(),
            core.to_str().unwrap(),
            cb.to_str().unwrap(),
            "-o",
            elf.to_str().unwrap(),
        ]));
        assert_ok(&out, &format!("ld.lld 链接 sort 探针（-O{level}）"));
        let out = run(Command::new(&qemu).args([
            "-M",
            "virt",
            "-cpu",
            "cortex-a57",
            "-kernel",
            elf.to_str().unwrap(),
            "-nographic",
            "-semihosting-config",
            "enable=on,target=native",
            "-monitor",
            "none",
            "-serial",
            "none",
            "-no-reboot",
        ]));
        let code = out.status.code().unwrap_or_else(|| {
            panic!(
                "qemu 异常终止（sort 探针 -O{level}）：\n{}",
                String::from_utf8_lossy(&out.stderr)
            )
        });
        assert_eq!(
            code & 0xFF,
            15,
            "sort 探针 -O{level} 结果应为 15（排序后连续 0..15，首尾和；got {code}；\
             产物：{}）",
            dir.display()
        );
    }
}

/// **KD-03 残余守卫**（v27）：`slice::sort_unstable` 在 **O2（LICM 全开）**下真执行后
/// 仍然有序。历史上 LICM 外提 `Iconst` 会把 `insert_tail` 的内层
/// `ptr::copy_nonoverlapping` 拷贝循环的计数器初值提到外层 preheader ⇒ 第二次进入内层
/// 循环时计数器带着上一轮的值 ⇒ 少拷贝元素，排序结果错（arm64 实测 14/16 元素错；
/// O0/O1 不跑 LICM、x86 不复现）。根因是块参数别名路径让"实参的生产指令"兼任内层
/// 循环的初始化器；修复 = 外提规则排除"块参数实参值"（见 forge-opt licm.rs）。
///
/// 断言：三档都 exit 0（不匹配元素个数 0；正确排序后 v[k] == k）。
#[test]
fn rustc_aarch64_licm_sort_probe_runs_under_qemu() {
    let dll = backend_dll();
    if !dll.is_file() {
        eprintln!("SKIP: 后端 dylib 缺失（先 `cargo build -p forge-rustc`）");
        return;
    }
    let (Some(clang), Some(ldlld)) = (tool("clang"), tool("ld.lld")) else {
        eprintln!("SKIP: 缺 clang / ld.lld");
        return;
    };
    let Some(qemu) = qemu_aarch64() else {
        eprintln!("SKIP: qemu-system-aarch64 未安装");
        return;
    };
    let rustc = std::env::var_os("RUSTC").map_or_else(|| "rustc".into(), PathBuf::from);

    let dir = workspace_root()
        .join("target")
        .join("tmp")
        .join("arm64-core-probe")
        .join("licm_sort");
    std::fs::create_dir_all(&dir).expect("创建产物目录");
    let libraries =
        forge_test_model::sysroot::build(&workspace_root(), &rustc, "aarch64-unknown-none", run)
            .expect("Cargo 构建客体标准库");
    std::fs::create_dir_all(&dir).expect("创建测试产物目录");
    let core = &libraries.core.rlib;
    let cb = &libraries.compiler_builtins.rlib;

    let src_text = r#"#![no_std]
#![no_main]

use core::panic::PanicInfo;

#[panic_handler]
fn panic(_: &PanicInfo) -> ! { loop {} }

#[unsafe(no_mangle)]
pub extern "C" fn forge_entry(a: i32, b: i32) -> i32 {
    let _ = (a, b);
    let mut v: [i32; 16] = [9, 3, 14, 1, 7, 12, 5, 2, 15, 8, 6, 11, 4, 13, 10, 0];
    v.sort_unstable();
    let mut bad = 0i32;
    let mut k = 0usize;
    while k < 16 {
        if v[k] != k as i32 { bad += 1; }
        k += 1;
    }
    bad
}
"#;
    let src = dir.join("probe_licm_sort.rs");
    let crt0_s = dir.join("crt0_licm_sort.s");
    let crt0_o = dir.join("crt0_licm_sort.o");
    let stubs_s = dir.join("stubs_licm_sort.s");
    let stubs_o = dir.join("stubs_licm_sort.o");
    std::fs::write(&src, src_text).expect("写 probe_licm_sort.rs");
    std::fs::write(&crt0_s, CORE_CRT0_S).expect("写 crt0_licm_sort.s");
    std::fs::write(&stubs_s, CORE_STUBS_S).expect("写 stubs_licm_sort.s");
    for (src_s, out_o, what) in [(&crt0_s, &crt0_o, "crt0"), (&stubs_s, &stubs_o, "stubs")] {
        let out = run(Command::new(&clang).args([
            "--target=aarch64-unknown-none",
            "-c",
            src_s.to_str().unwrap(),
            "-o",
            out_o.to_str().unwrap(),
        ]));
        assert_ok(&out, &format!("clang 汇编 licm-sort {what}"));
    }

    // O2 = LICM 全开（回归目标）；O0/O1 作对照（O1 不跑 LICM）。
    for level in ["0", "1", "2"] {
        let obj = dir.join(format!("probe_licm_sort_o{level}.o"));
        let elf = dir.join(format!("probe_licm_sort_o{level}.elf"));
        let out = run(libraries.rustc_command(&rustc).current_dir(&dir).args([
            format!("-Zcodegen-backend={}", dll.display()).as_str(),
            "--target",
            "aarch64-unknown-none",
            "--edition",
            "2021",
            "--crate-type",
            "lib",
            "-C",
            "panic=abort",
            "-C",
            &format!("opt-level={level}"),
            "-C",
            "debug-assertions=off",
            "-C",
            "overflow-checks=off",
            "--emit=obj",
            src.to_str().unwrap(),
            "-o",
            obj.to_str().unwrap(),
        ]));
        assert_ok(&out, &format!("forge 编 licm-sort 探针（-O{level}）"));
        let out = run(Command::new(&ldlld).args([
            "-m",
            "aarch64elf",
            "-Ttext=0x40000000",
            "--entry=_start",
            crt0_o.to_str().unwrap(),
            stubs_o.to_str().unwrap(),
            obj.to_str().unwrap(),
            core.to_str().unwrap(),
            cb.to_str().unwrap(),
            "-o",
            elf.to_str().unwrap(),
        ]));
        assert_ok(&out, &format!("ld.lld 链接 licm-sort 探针（-O{level}）"));
        let out = run(Command::new(&qemu).args([
            "-M",
            "virt",
            "-cpu",
            "cortex-a57",
            "-kernel",
            elf.to_str().unwrap(),
            "-nographic",
            "-semihosting-config",
            "enable=on,target=native",
            "-monitor",
            "none",
            "-serial",
            "none",
            "-no-reboot",
        ]));
        let code = out.status.code().unwrap_or_else(|| {
            panic!(
                "qemu 异常终止（licm-sort 探针 -O{level}）：\n{}",
                String::from_utf8_lossy(&out.stderr)
            )
        });
        assert_eq!(
            code & 0xFF,
            0,
            "licm-sort 探针 -O{level} 应返回 0（排序后 v[k]==k；got {code}；产物：{}）",
            dir.display()
        );
    }
}

/// **KD-11 守卫**：`f32` 形参在函数内有调用（跨调用存活）时，收参必须把 ABI FPR
/// 落点写进该形参的 spill 槽。x86_64/aarch64 的浮点寄存器都是 caller-saved ⇒
/// regalloc 一定 spill；旧生成器只对 GPR 形参做"ABI 寄存器 → spill 槽"（条件
/// `!class.is_fp()`），FPR 形参的槽从未写入 ⇒ reload 读未初始化值，`1.0 + 9.0` 得
/// **9.0**（期望 10.0）。O0/O1/O2 三档都跑（O0 也必须有 call 才会触发 spill）。
#[test]
fn rustc_aarch64_float_param_live_across_call_runs_under_qemu() {
    let dll = backend_dll();
    if !dll.is_file() {
        eprintln!("SKIP: 后端 dylib 缺失（先 `cargo build -p forge-rustc`）");
        return;
    }
    let (Some(clang), Some(ldlld)) = (tool("clang"), tool("ld.lld")) else {
        eprintln!("SKIP: 缺 clang / ld.lld");
        return;
    };
    let Some(qemu) = qemu_aarch64() else {
        eprintln!("SKIP: qemu-system-aarch64 未安装");
        return;
    };
    let rustc = std::env::var_os("RUSTC").map_or_else(|| "rustc".into(), PathBuf::from);

    let dir = workspace_root()
        .join("target")
        .join("tmp")
        .join("arm64-core-probe")
        .join("param_f32");
    std::fs::create_dir_all(&dir).expect("创建产物目录");
    // 复用 sort 探针的 core/compiler_builtins 缓存（66MB，避免按目录重建）。
    let libraries =
        forge_test_model::sysroot::build(&workspace_root(), &rustc, "aarch64-unknown-none", run)
            .expect("Cargo 构建客体标准库");
    std::fs::create_dir_all(&dir).expect("创建测试产物目录");
    let core = &libraries.core.rlib;
    let cb = &libraries.compiler_builtins.rlib;

    let src_text = r#"#![no_std]
#![no_main]

use core::panic::PanicInfo;

#[panic_handler]
fn panic(_: &PanicInfo) -> ! { loop {} }

#[inline(never)]
fn helper() -> f32 { 9.0 }

#[inline(never)]
fn f(x: f32) -> f32 {
    let y = helper();
    x + y
}

#[unsafe(no_mangle)]
pub extern "C" fn forge_entry(_a: i32, _b: i32) -> i32 {
    // 只测 KD-11（f32 形参跨调用）。**不要**写成 `a as f32`：那条路径在 O2 曾因
    // SCCP 误重写浮点常量而错值（已修，见 M6-143），用常量直传可把两者分开。
    let x = 1.0f32;
    if f(x) == 10.0 { 10 } else { 9 }
}
"#;
    let src = dir.join("probe_float_param.rs");
    let crt0_s = dir.join("crt0_float_param.s");
    let crt0_o = dir.join("crt0_float_param.o");
    let stubs_s = dir.join("stubs_float_param.s");
    let stubs_o = dir.join("stubs_float_param.o");
    std::fs::write(&src, src_text).expect("写 probe_float_param.rs");
    std::fs::write(&crt0_s, CORE_CRT0_S).expect("写 crt0_float_param.s");
    std::fs::write(&stubs_s, CORE_STUBS_S).expect("写 stubs_float_param.s");
    for (src_s, out_o, what) in [(&crt0_s, &crt0_o, "crt0"), (&stubs_s, &stubs_o, "stubs")] {
        let out = run(Command::new(&clang).args([
            "--target=aarch64-unknown-none",
            "-c",
            src_s.to_str().unwrap(),
            "-o",
            out_o.to_str().unwrap(),
        ]));
        assert_ok(&out, &format!("clang 汇编 float-param {what}"));
    }

    for level in ["0", "1", "2"] {
        let obj = dir.join(format!("probe_float_param_o{level}.o"));
        let elf = dir.join(format!("probe_float_param_o{level}.elf"));
        let out = run(libraries.rustc_command(&rustc).current_dir(&dir).args([
            format!("-Zcodegen-backend={}", dll.display()).as_str(),
            "--target",
            "aarch64-unknown-none",
            "--edition",
            "2021",
            "--crate-type",
            "lib",
            "-C",
            "panic=abort",
            "-C",
            &format!("opt-level={level}"),
            "-C",
            "debug-assertions=off",
            "-C",
            "overflow-checks=off",
            "--emit=obj",
            src.to_str().unwrap(),
            "-o",
            obj.to_str().unwrap(),
        ]));
        assert_ok(&out, &format!("forge 编 float-param 探针（-O{level}）"));
        let out = run(Command::new(&ldlld).args([
            "-m",
            "aarch64elf",
            "-Ttext=0x40000000",
            "--entry=_start",
            crt0_o.to_str().unwrap(),
            stubs_o.to_str().unwrap(),
            obj.to_str().unwrap(),
            core.to_str().unwrap(),
            cb.to_str().unwrap(),
            "-o",
            elf.to_str().unwrap(),
        ]));
        assert_ok(&out, &format!("ld.lld 链接 float-param 探针（-O{level}）"));
        let out = run(Command::new(&qemu).args([
            "-M",
            "virt",
            "-cpu",
            "cortex-a57",
            "-kernel",
            elf.to_str().unwrap(),
            "-nographic",
            "-semihosting-config",
            "enable=on,target=native",
            "-monitor",
            "none",
            "-serial",
            "none",
            "-no-reboot",
        ]));
        let code = out.status.code().unwrap_or_else(|| {
            panic!(
                "qemu 异常终止（float-param 探针 -O{level}）：\n{}",
                String::from_utf8_lossy(&out.stderr)
            )
        });
        assert_eq!(
            code & 0xFF,
            10,
            "float-param 探针 -O{level} 应返回 10（1.0 + 9.0；got {code}；产物：{}）",
            dir.display()
        );
    }
}

/// **KD-09 守卫**：rustc 端到端 `Simd<f32,4>` 的“向量值跨多次 lane 读取存活”形态。
///
/// 根因（v27 M6-145）：`Icmp` 对 **i32 操作数**用了 64 位 `CMPREGX`——`Iconst` 的
/// i32 常量按 X 宽符号扩展（-10 → 0xFFFF…F6），而运行时 i32（如 `f32 as i32` 的
/// 结果）只有低 32 位有效 ⇒ `-10 != -10` 恒真。修法：`rs1_width == 32` 走
/// `CMPREGW`。这里用完整 SIMD 链（splat/add/mul/sub/div + `-q` + 四次 lane 读取
/// + `r[0] as i32 != -10`），O0/O1/O2 真执行期望 146。
#[test]
fn rustc_aarch64_simd_live_vector_probe_runs_under_qemu() {
    let dll = backend_dll();
    if !dll.is_file() {
        eprintln!("SKIP: 后端 dylib 缺失（先 `cargo build -p forge-rustc`）");
        return;
    }
    let (Some(clang), Some(ldlld)) = (tool("clang"), tool("ld.lld")) else {
        eprintln!("SKIP: 缺 clang / ld.lld");
        return;
    };
    let Some(qemu) = qemu_aarch64() else {
        eprintln!("SKIP: qemu-system-aarch64 未安装");
        return;
    };
    let rustc = std::env::var_os("RUSTC").map_or_else(|| "rustc".into(), PathBuf::from);

    let dir = workspace_root()
        .join("target")
        .join("tmp")
        .join("arm64-core-probe")
        .join("simd_live");
    std::fs::create_dir_all(&dir).expect("创建产物目录");
    let libraries =
        forge_test_model::sysroot::build(&workspace_root(), &rustc, "aarch64-unknown-none", run)
            .expect("Cargo 构建客体标准库");
    std::fs::create_dir_all(&dir).expect("创建测试产物目录");
    let core = &libraries.core.rlib;
    let cb = &libraries.compiler_builtins.rlib;

    let src_text = r#"#![no_std]
#![no_main]
#![feature(portable_simd)]
use core::panic::PanicInfo;
use core::simd::Simd;
#[panic_handler]
fn panic(_: &PanicInfo) -> ! { loop {} }
#[unsafe(no_mangle)]
pub extern "C" fn forge_entry(_a: i32, _b: i32) -> i32 {
    let x = Simd::<f32,4>::from_array([1.0, 2.0, 3.0, 4.0]);
    let y = Simd::<f32,4>::splat(10.0);
    let q = (((x + y) * y) - y) / y;
    let r = -q;
    let sum = (q[0] as i32) + (q[1] as i32) + (q[2] as i32) + (q[3] as i32);
    if sum != 46 { return 100 + sum; }
    if (r[0] as i32) != -10 { return 150; }
    146
}
"#;
    let src = dir.join("probe_simd_live.rs");
    let crt0_s = dir.join("crt0_simd_live.s");
    let crt0_o = dir.join("crt0_simd_live.o");
    let stubs_s = dir.join("stubs_simd_live.s");
    let stubs_o = dir.join("stubs_simd_live.o");
    std::fs::write(&src, src_text).expect("写 probe_simd_live.rs");
    std::fs::write(&crt0_s, CORE_CRT0_S).expect("写 crt0_simd_live.s");
    std::fs::write(&stubs_s, CORE_STUBS_S).expect("写 stubs_simd_live.s");
    for (src_s, out_o, what) in [(&crt0_s, &crt0_o, "crt0"), (&stubs_s, &stubs_o, "stubs")] {
        let out = run(Command::new(&clang).args([
            "--target=aarch64-unknown-none",
            "-c",
            src_s.to_str().unwrap(),
            "-o",
            out_o.to_str().unwrap(),
        ]));
        assert_ok(&out, &format!("clang 汇编 simd-live {what}"));
    }

    for level in ["0", "1", "2"] {
        let obj = dir.join(format!("probe_simd_live_o{level}.o"));
        let elf = dir.join(format!("probe_simd_live_o{level}.elf"));
        let out = run(libraries.rustc_command(&rustc).current_dir(&dir).args([
            format!("-Zcodegen-backend={}", dll.display()).as_str(),
            "--target",
            "aarch64-unknown-none",
            "--edition",
            "2021",
            "--crate-type",
            "lib",
            "-C",
            "panic=abort",
            "-C",
            &format!("opt-level={level}"),
            "-C",
            "debug-assertions=off",
            "-C",
            "overflow-checks=off",
            "--emit=obj",
            src.to_str().unwrap(),
            "-o",
            obj.to_str().unwrap(),
        ]));
        assert_ok(&out, &format!("forge 编 simd-live 探针（-O{level}）"));
        let out = run(Command::new(&ldlld).args([
            "-m",
            "aarch64elf",
            "-Ttext=0x40000000",
            "--entry=_start",
            crt0_o.to_str().unwrap(),
            stubs_o.to_str().unwrap(),
            obj.to_str().unwrap(),
            core.to_str().unwrap(),
            cb.to_str().unwrap(),
            "-o",
            elf.to_str().unwrap(),
        ]));
        assert_ok(&out, &format!("ld.lld 链接 simd-live 探针（-O{level}）"));
        let out = run(Command::new(&qemu).args([
            "-M",
            "virt",
            "-cpu",
            "cortex-a57",
            "-kernel",
            elf.to_str().unwrap(),
            "-nographic",
            "-semihosting-config",
            "enable=on,target=native",
            "-monitor",
            "none",
            "-serial",
            "none",
            "-no-reboot",
        ]));
        let code = out.status.code().unwrap_or_else(|| {
            panic!(
                "qemu 异常终止（simd-live 探针 -O{level}）：\n{}",
                String::from_utf8_lossy(&out.stderr)
            )
        });
        assert_eq!(
            code & 0xFF,
            146,
            "simd-live 探针 -O{level} 应返回 146（sum=46 且 r[0]=-10；got {code}；产物：{}）",
            dir.display()
        );
    }
}

/// **迭代器守卫**（v27 M6-117）：`v.iter()` / `next()` / `.copied().sum()` 真执行。
///
/// 根因（v27 M6-116 补漏）：结构体逐字段构造循环**没有跳过 ZST 字段**——
/// `Iter` 的 `_marker: PhantomData`（0 字节）被写成 8 字节，写到 `fp-16`，
/// 即被调方（`Iter::new`）的 **x29 保存槽**；返回后调用者 fp 变 0，下一条
/// fp 相对 store 直接 Data Abort（QEMU `-d int`：FAR=-0x20、ELR 在
/// `slice::<impl [T]>::iter`；gdbstub 写观察点抓到真凶 PC 写 0 到该槽）。
///
/// 断言真执行：a=1 ⇒ v=[1,2,3,4] ⇒ 两个 10 相加 = **20**。
#[test]
fn rustc_aarch64_iterator_probe_runs_under_qemu() {
    let dll = backend_dll();
    if !dll.is_file() {
        eprintln!("SKIP: 后端 dylib 缺失（先 `cargo build -p forge-rustc`）");
        return;
    }
    let (Some(clang), Some(ldlld)) = (tool("clang"), tool("ld.lld")) else {
        eprintln!("SKIP: 缺 clang / ld.lld");
        return;
    };
    let Some(qemu) = qemu_aarch64() else {
        eprintln!("SKIP: qemu-system-aarch64 未安装");
        return;
    };
    let rustc = std::env::var_os("RUSTC").map_or_else(|| "rustc".into(), PathBuf::from);

    let dir = workspace_root()
        .join("target")
        .join("tmp")
        .join("arm64-core-probe")
        .join("iterator");
    let libraries =
        forge_test_model::sysroot::build(&workspace_root(), &rustc, "aarch64-unknown-none", run)
            .expect("Cargo 构建客体标准库");
    std::fs::create_dir_all(&dir).expect("创建测试产物目录");
    let core = &libraries.core.rlib;
    let cb = &libraries.compiler_builtins.rlib;

    let src_text = r#"#![no_std]
#![no_main]

use core::panic::PanicInfo;

#[panic_handler]
fn panic(_: &PanicInfo) -> ! { loop {} }

#[unsafe(no_mangle)]
pub extern "C" fn forge_entry(a: i32, b: i32) -> i32 {
    let _ = b;
    let mut v = [0i32; 4];
    let mut i = 0usize;
    while i < v.len() { v[i] = a + i as i32; i += 1; }
    let mut s1 = 0i32;
    let mut it = v.iter();
    while let Some(x) = it.next() { s1 += *x; }
    let s2: i32 = v.iter().copied().sum();
    // 闭包适配器（`Map`/`Filter`）：-O0 不内联，闭包经 `FnMut::call_mut`
    // 间接调用；`Map` 是 16 字节 ZST-尾巴聚合（Pair 几何）+ 闭包环境，
    // 曾因 ABI 分类不一致（Map::fold 的 self 当指针读）死循环。
    let s3: i32 = v.iter().copied().map(|x| x * 2).sum();
    if s3 != 20 { return 140; }
    let s4: i32 = v.iter().copied().filter(|x| x % 2 == 0).sum();
    if s4 != 6 { return 141; }

    (s1 + s2) & 0xFF
}
"#;

    let src = dir.join("probe_iter.rs");
    let crt0_s = dir.join("crt0_iter.s");
    let crt0_o = dir.join("crt0_iter.o");
    std::fs::write(&src, src_text).expect("写 probe_iter.rs");
    std::fs::write(&crt0_s, CORE_CRT0_S).expect("写 crt0_iter.s");

    let stubs_s = dir.join("stubs_iter.s");
    let stubs_o = dir.join("stubs_iter.o");
    std::fs::write(&stubs_s, CORE_STUBS_S).expect("写 stubs_iter.s");
    let out = run(Command::new(&clang).args([
        "--target=aarch64-unknown-none",
        "-c",
        crt0_s.to_str().unwrap(),
        "-o",
        crt0_o.to_str().unwrap(),
    ]));
    assert_ok(&out, "clang 汇编迭代器 crt0");
    let out = run(Command::new(&clang).args([
        "--target=aarch64-unknown-none",
        "-c",
        stubs_s.to_str().unwrap(),
        "-o",
        stubs_o.to_str().unwrap(),
    ]));
    assert_ok(&out, "clang 汇编迭代器 stubs");

    // **O0/O1/O2 全档**（v27 M6-120）：这条用例曾只在 O0 跑——O1 暴露了 `const-fold`
    // 按结果位宽（i1）截断比较操作数的缺陷（`0 < 4` 折成 false → `ub_checks` 断言 panic）。
    for level in ["0", "1", "2"] {
        let obj = dir.join(format!("probe_iter_o{level}.o"));
        let elf = dir.join(format!("probe_iter_o{level}.elf"));
        let out = run(libraries.rustc_command(&rustc).current_dir(&dir).args([
            format!("-Zcodegen-backend={}", dll.display()).as_str(),
            "--target",
            "aarch64-unknown-none",
            "--edition",
            "2021",
            "--crate-type",
            "lib",
            "-C",
            "panic=abort",
            "-C",
            &format!("opt-level={level}"),
            "-C",
            "debug-assertions=off",
            "-C",
            "overflow-checks=off",
            "--emit=obj",
            src.to_str().unwrap(),
            "-o",
            obj.to_str().unwrap(),
        ]));
        assert_ok(&out, &format!("forge 编迭代器探针（-O{level}）"));
        let out = run(Command::new(&ldlld).args([
            "-m",
            "aarch64elf",
            "-Ttext=0x40000000",
            "--entry=_start",
            crt0_o.to_str().unwrap(),
            stubs_o.to_str().unwrap(),
            obj.to_str().unwrap(),
            core.to_str().unwrap(),
            cb.to_str().unwrap(),
            "-o",
            elf.to_str().unwrap(),
        ]));
        assert_ok(&out, &format!("ld.lld 链接迭代器探针（-O{level}）"));
        let out = run(Command::new(&qemu).args([
            "-M",
            "virt",
            "-cpu",
            "cortex-a57",
            "-kernel",
            elf.to_str().unwrap(),
            "-nographic",
            "-semihosting-config",
            "enable=on,target=native",
            "-monitor",
            "none",
            "-serial",
            "none",
            "-no-reboot",
        ]));
        let code = out.status.code().unwrap_or_else(|| {
            panic!(
                "qemu 异常终止（-O{level}）：\n{}",
                String::from_utf8_lossy(&out.stderr)
            )
        });
        assert_eq!(
            code & 0xFF,
            20,
            "迭代器探针 -O{level} 结果应为 20（got {code}；产物：{}）",
            dir.display()
        );
    }
}

/// **core 真程序守卫**（v27 M6-111）：`core::mem::swap` + 循环在 **O0/O2 两档**都要跑对。
///
/// 这条用例覆盖的是本轮修掉的两个数据缺口：
///
/// 1. arm64 的 `B`/`B_*`/`CBZ`/`CBNZ` 原先**没有 `effect`** ⇒ 生成物
///    `is_branch()`/`branch_targets()` 恒假/恒空 ⇒ 活区间的 CFG **没有分支边**
///    （循环回边丢失）⇒ "preheader 定义、循环头使用"的值被当成已死，寄存器在循环体里
///    被复用（`core::mem::swap` 的循环上界被指针冲掉，指针越界 fault）；
/// 2. 修好 CFG 后溢出压力真实上升，出现"一条指令要 3 个 scratch"⇒ 谱面 scratch 从
///    2 个补到 3 个。
///
/// 断言真执行结果：a=1,b=2 ⇒ swap 后 (y−x)+(x+y)+Σ[1,2,3] = −1+3+6 = **8**。
#[test]
fn rustc_aarch64_core_swap_probe_runs_under_qemu() {
    let dll = backend_dll();
    if !dll.is_file() {
        eprintln!("SKIP: 后端 dylib 缺失（先 `cargo build -p forge-rustc`）");
        return;
    }
    let (Some(clang), Some(ldlld)) = (tool("clang"), tool("ld.lld")) else {
        eprintln!("SKIP: 缺 clang / ld.lld");
        return;
    };
    let Some(qemu) = qemu_aarch64() else {
        eprintln!("SKIP: qemu-system-aarch64 未安装");
        return;
    };
    let rustc = std::env::var_os("RUSTC").map_or_else(|| "rustc".into(), PathBuf::from);

    let dir = workspace_root()
        .join("target")
        .join("tmp")
        .join("arm64-core-probe");
    let dir = dir.join("core_swap");
    let libraries =
        forge_test_model::sysroot::build(&workspace_root(), &rustc, "aarch64-unknown-none", run)
            .expect("Cargo 构建客体标准库");
    std::fs::create_dir_all(&dir).expect("创建测试产物目录");
    let core = &libraries.core.rlib;
    let cb = &libraries.compiler_builtins.rlib;

    let src_text = r#"#![no_std]
#![no_main]

use core::panic::PanicInfo;

#[panic_handler]
fn panic(_: &PanicInfo) -> ! { loop {} }

// `GlobalAddr` 的真实使用：静态数据的地址由 MOVW 四片重定位给出，必须能读回 5
//（只编不跑不算数——链接器给错片/漏片时这里会读成垃圾）。
static MAGIC: i32 = 5;

// 运行时输入保留高 32 位，检查位运算选择 X 指令；elem 不是标量宽度。
#[inline(never)]
fn wide_logic(x: u64, y: u64) -> bool {
    (x & y) == 0x0100000000000000 &&
    (x | y) == 0xf100000000001234 &&
    (x ^ y) == 0xf000000000001234
}

#[unsafe(no_mangle)]
pub extern "C" fn forge_entry(a: i32, b: i32) -> i32 {
    let mut x = a;
    let mut y = b;
    core::mem::swap(&mut x, &mut y);
    let arr = [1i32, 2, 3];
    let mut s = 0i32;
    let mut i = 0usize;
    while i < arr.len() {
        s += arr[i];
        i += 1;
    }
    let m = unsafe { core::ptr::read_volatile(&MAGIC as *const i32) };
    if !wide_logic(core::hint::black_box(0xf100000000000000), core::hint::black_box(0x0100000000001234)) { return 99; }
    (y - x) + (x + y) + s + m
}
"#;
    let src = dir.join("probe_core_swap.rs");
    let crt0_s = dir.join("crt0_core_swap.s");
    let crt0_o = dir.join("crt0_core_swap.o");
    std::fs::write(&src, src_text).expect("写 probe_core_swap.rs");
    std::fs::write(&crt0_s, CORE_CRT0_S).expect("写 crt0_core_swap.s");
    let out = run(Command::new(&clang).args([
        "--target=aarch64-unknown-none",
        "-c",
        crt0_s.to_str().unwrap(),
        "-o",
        crt0_o.to_str().unwrap(),
    ]));
    assert_ok(&out, "clang 汇编 core swap crt0");
    let stubs_s = dir.join("core_stubs.s");
    let stubs_o = dir.join("core_stubs.o");
    std::fs::write(&stubs_s, CORE_STUBS_S).expect("写 core_stubs.s");
    let out = run(Command::new(&clang).args([
        "--target=aarch64-unknown-none",
        "-c",
        stubs_s.to_str().unwrap(),
        "-o",
        stubs_o.to_str().unwrap(),
    ]));
    assert_ok(&out, "clang 汇编 core stubs");

    // 第三档是 **debug-assertions 开** 的 O0：这一档会编出 core 的
    // precondition/overflow 检查，覆盖 `GlobalAddr`（MOVW 四片重定位）与
    // `UmulOverflow`（UDIV 判溢出）——正是 v27 M6-112 新增的两条数据。
    for (label, level, dbg_off, want) in [
        ("o0", "0", true, 13i32),
        ("o2", "2", true, 13i32),
        ("o0dbg", "0", false, 13i32),
    ] {
        let obj = dir.join(format!("probe_core_swap_{label}.o"));
        let elf = dir.join(format!("probe_core_swap_{label}.elf"));
        let mut compile_flags: Vec<String> = vec![
            format!("-Zcodegen-backend={}", dll.display()),
            "--target".into(),
            "aarch64-unknown-none".into(),
            "--edition".into(),
            "2021".into(),
            "--crate-type".into(),
            "lib".into(),
            "-C".into(),
            "panic=abort".into(),
            "-C".into(),
            format!("opt-level={level}"),
            "-C".into(),
            "overflow-checks=off".into(),
            "--emit=obj".into(),
            src.to_str().unwrap().into(),
            "-o".into(),
            obj.to_str().unwrap().into(),
        ];
        if dbg_off {
            compile_flags.push("-C".into());
            compile_flags.push("debug-assertions=off".into());
        }
        let out = run(libraries
            .rustc_command(&rustc)
            .current_dir(&dir)
            .args(&compile_flags));
        assert_ok(&out, &format!("forge 编 core swap 探针（{label}）"));
        let out = run(Command::new(&ldlld).args([
            "-m",
            "aarch64elf",
            "-Ttext=0x40000000",
            "--entry=_start",
            crt0_o.to_str().unwrap(),
            stubs_o.to_str().unwrap(),
            obj.to_str().unwrap(),
            core.to_str().unwrap(),
            cb.to_str().unwrap(),
            "-o",
            elf.to_str().unwrap(),
        ]));
        assert_ok(&out, &format!("ld.lld 链接 core swap 探针（{label}）"));
        let out = run(Command::new(&qemu).args([
            "-M",
            "virt",
            "-cpu",
            "cortex-a57",
            "-kernel",
            elf.to_str().unwrap(),
            "-nographic",
            "-semihosting-config",
            "enable=on,target=native",
            "-monitor",
            "none",
            "-serial",
            "none",
            "-no-reboot",
        ]));
        let code = out.status.code().unwrap_or_else(|| {
            panic!(
                "qemu 异常终止（{label}）：\n{}",
                String::from_utf8_lossy(&out.stderr)
            )
        });
        assert_eq!(
            code & 0xFF,
            want & 0xFF,
            "core swap 探针 {label} 应返回 13（含静态数据 5），got {code}（产物：{}）",
            dir.display()
        );
    }
}

/// 解析 ELF64 的节表：返回 `(名字, 数据偏移, 大小)`（足够本文件的 `.debug_frame` 断言）。
fn elf64_sections(bytes: &[u8]) -> Vec<(String, usize, usize)> {
    let u16_at = |o: usize| u16::from_le_bytes([bytes[o], bytes[o + 1]]) as usize;
    let u32_at = |o: usize| {
        u32::from_le_bytes([bytes[o], bytes[o + 1], bytes[o + 2], bytes[o + 3]]) as usize
    };
    let u64_at = |o: usize| {
        u64::from_le_bytes([
            bytes[o],
            bytes[o + 1],
            bytes[o + 2],
            bytes[o + 3],
            bytes[o + 4],
            bytes[o + 5],
            bytes[o + 6],
            bytes[o + 7],
        ]) as usize
    };
    if bytes.len() < 64 || &bytes[..4] != b"\x7fELF" || bytes[4] != 2 {
        return Vec::new();
    }
    let shoff = u64_at(0x28);
    let shentsize = u16_at(0x3A);
    let shnum = u16_at(0x3C);
    let shstrndx = u16_at(0x3E);
    let mut out = Vec::new();
    let str_base = shoff + shstrndx * shentsize;
    let str_off = u64_at(str_base + 0x18);
    for i in 0..shnum {
        let h = shoff + i * shentsize;
        if h + 64 > bytes.len() {
            break;
        }
        let name_off = u32_at(h);
        let off = u64_at(h + 0x18);
        let size = u64_at(h + 0x20);
        let start = str_off + name_off;
        let end = bytes[start..]
            .iter()
            .position(|&b| b == 0)
            .map_or(start, |n| start + n);
        let name = String::from_utf8_lossy(&bytes[start..end]).into_owned();
        out.push((name, off, size));
    }
    out
}

/// AArch64 对象的独立 CFI 解码：检查后端帧发射事件经 rustc 到 ELF 的整条路径，
/// 包括建立 FP 与尾声恢复；不依赖架构扫描器或固定的某一种 DW_CFA 编码。
#[test]
fn rustc_aarch64_debug_frame_cfi_present() {
    let dll = backend_dll();
    if !dll.is_file() {
        eprintln!("SKIP: 后端 dylib 缺失（先 `cargo build -p forge-rustc`）");
        return;
    }
    let rustc = std::env::var_os("RUSTC").map_or_else(|| "rustc".into(), PathBuf::from);
    let dir = workspace_root()
        .join("target")
        .join("tmp")
        .join("arm64-core-probe")
        .join("debug_frame");
    let libraries =
        forge_test_model::sysroot::build(&workspace_root(), &rustc, "aarch64-unknown-none", run)
            .expect("Cargo 构建客体标准库");
    std::fs::create_dir_all(&dir).expect("创建测试产物目录");
    let src_text = r#"#![no_std]
#![no_main]

use core::panic::PanicInfo;

#[panic_handler]
fn panic(_: &PanicInfo) -> ! { loop {} }

#[inline(never)]
pub extern "C" fn bump(x: i64) -> i64 { x * 3 + 1 }

#[unsafe(no_mangle)]
pub extern "C" fn forge_entry(a: i32, b: i32) -> i32 {
    (bump((a as i64) + (b as i64)) & 0xFF) as i32
}
"#;
    let src = dir.join("probe_debug_frame.rs");
    let obj = dir.join("probe_debug_frame.o");
    std::fs::write(&src, src_text).expect("写 probe_debug_frame.rs");
    let out = run(libraries.rustc_command(&rustc).current_dir(&dir).args([
        format!("-Zcodegen-backend={}", dll.display()).as_str(),
        "--target",
        "aarch64-unknown-none",
        "--edition",
        "2021",
        "--crate-type",
        "lib",
        "-C",
        "panic=abort",
        "-C",
        "opt-level=0",
        "-C",
        "debuginfo=2",
        "--emit=obj",
        src.to_str().unwrap(),
        "-o",
        obj.to_str().unwrap(),
    ]));
    assert_ok(&out, "forge 编 debug_frame 探针");

    let bytes = std::fs::read(&obj).expect("读对象");
    let sections = elf64_sections(&bytes);
    let df = sections
        .iter()
        .find(|(n, _, _)| n == ".debug_frame")
        .unwrap_or_else(|| {
            panic!(
                "对象缺 .debug_frame（节：{:?}；产物：{}）",
                sections
                    .iter()
                    .map(|(n, _, _)| n.as_str())
                    .collect::<Vec<_>>(),
                dir.display()
            )
        });
    assert!(df.2 > 0, ".debug_frame 不应为空（产物：{}）", dir.display());
    let body = &bytes[df.1..df.1 + df.2];
    validate_frame_rows(body);
}

/// 独立消费 CIE/FDE 指令边界，不在原始字节里查某个编码子串；同一 CFA 语义
/// 可以由 def_cfa 或 def_cfa_register 表达，后者不是后端必须遵守的合同。
fn validate_frame_rows(bytes: &[u8]) {
    fn leb(bytes: &[u8], at: &mut usize) -> u64 {
        let mut value = 0;
        for shift in (0..70).step_by(7) {
            let byte = bytes[*at];
            *at += 1;
            value |= u64::from(byte & 127) << shift;
            if byte & 128 == 0 {
                return value;
            }
        }
        panic!("invalid LEB128")
    }
    let mut start = 0;
    let mut fdes = 0;
    while start < bytes.len() {
        let length = u32::from_le_bytes(bytes[start..start + 4].try_into().unwrap()) as usize;
        let end = start + 4 + length;
        assert!(end <= bytes.len());
        let id = u32::from_le_bytes(bytes[start + 4..start + 8].try_into().unwrap());
        let mut at = start + 8;
        if id == u32::MAX {
            assert_eq!(&bytes[at..at + 6], &[4, 0, 8, 0, 1, 1]);
            at += 6;
            assert_eq!(leb(bytes, &mut at), 30);
        } else {
            fdes += 1;
            at += 16; // target address and range
        }
        let mut pc = 0;
        let mut fp_row = None;
        let mut sp_after_fp = None;
        let mut restores = Vec::new();
        while at < end {
            let op = bytes[at];
            at += 1;
            match op {
                0 => {}
                0x40..=0x7f => pc += u32::from(op & 63),
                2 => {
                    pc += u32::from(bytes[at]);
                    at += 1;
                }
                3 => {
                    pc += u32::from(u16::from_le_bytes(bytes[at..at + 2].try_into().unwrap()));
                    at += 2;
                }
                4 => {
                    pc += u32::from_le_bytes(bytes[at..at + 4].try_into().unwrap());
                    at += 4;
                }
                0x0c | 0x12 => {
                    let reg = leb(bytes, &mut at);
                    let _offset = leb(bytes, &mut at);
                    if reg == 29 {
                        fp_row = Some(pc);
                    }
                    if reg == 31 && fp_row.is_some() {
                        sp_after_fp = Some(pc);
                    }
                }
                0x11 => {
                    leb(bytes, &mut at);
                    leb(bytes, &mut at);
                }
                0x07 | 0x08 => {
                    let reg = leb(bytes, &mut at);
                    if op == 0x08 {
                        restores.push(reg);
                    }
                }
                0x0a | 0x0b => {}
                _ => panic!("unexpected CFI opcode {op:#x}"),
            }
        }
        assert_eq!(at, end);
        if id != u32::MAX {
            assert!(fp_row.is_some_and(|fp| sp_after_fp.is_some_and(|sp| sp > fp)));
            assert!(restores.contains(&29) && restores.contains(&30));
        }
        start = end;
    }
    assert!(fdes > 0);
}
