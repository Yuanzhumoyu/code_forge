//! QEMU aarch64 执行器（UART 结果记录 + semihosting 成功退出）。
//!
//! 验证链路（2026-09 本机实测校准）：
//!   1. 编译产物（aarch64 机器码）打包成裸机 ELF（ENTRY=0x4000_0000，
//!      QEMU virt RAM 基址）。
//!   2. crt0 壳（32 位定宽指令字节流）：
//!      - 设栈：完整代码／数据镜像之后预留独立栈区，再将栈顶装入 sp
//!      - 参数按序 mov x0..x7
//!      - `bl <main>`（imm26 构建期回填）
//!      - 返回后经 PL011 UART 输出所选 x0／d0 位模式的版本化记录；
//!        semihosting 退出块：arg block（reason=0x20026
//!        ADP_Stopped_ApplicationExit, status=0）→
//!        mov x1,sp; mov x0,#0x18; hlt #0xf000 → QEMU
//!        `-semihosting-config enable=on,target=native` 返回退出码
//!        进程状态与客体结果分别验证。
//!      - main 机器码紧随退出块（LR=bl+4 → 回主，不会误入 main）。
//!   3. 子进程：`qemu-system-aarch64 -M virt -cpu max -kernel
//!      app.elf -display none -semihosting-config enable=on,target=native
//!      -monitor none -serial stdio -no-reboot`；结果记录缺失或进程异常均失败。
//!
//! QEMU 路径：`QEMU_AARCH64`显式文件路径或命令名 → PATH。缺失时调用方
//! 矩阵记录 unavailable；原本只验证编译的用例可继续，但不能代替执行证据。

use super::channel::{self, Arguments, ResultChannel};
use super::guest_result::ResultKind;
use super::image::{Entry, ImageFunction, ImageInput};
use code_forge::backend::{CompiledArtifact, CompiledFunction, CompiledModule};
use std::path::PathBuf;
use std::process::Command;
mod memory;

/// QEMU system-mode aarch64 模拟器路径（None = 未找到）。
pub fn qemu_aarch64_path() -> Option<PathBuf> {
    forge_test_model::tools::find_program("QEMU_AARCH64", "qemu-system-aarch64")
}

const ENTRY: u64 = 0x4000_0000;
// 裸机夹具的资源预算，不是目标 ABI 的帧大小。栈放在完整镜像之后，
// 不再以固定绝对地址覆盖大型函数；RAM 大小与 QEMU 的 -m 参数保持一致。
const RAM_MIB: u64 = 128;
const STACK_BYTES: u64 = 8 * 1024 * 1024;
const EM_AARCH64: u16 = 183;

/// 完整单函数产物进入与模块相同的地址布局和重定位路径。
pub fn exec_aarch64(compiled: &CompiledArtifact, args: &[u64]) -> Result<u64, String> {
    channel::validate(compiled, args, Arguments::Integer, ResultChannel::Integer)?;
    execute_artifact(compiled, args, false, ResultKind::Integer)
}

pub fn exec_aarch64_f64_args(compiled: &CompiledArtifact, args: &[u64]) -> Result<u64, String> {
    channel::validate(compiled, args, Arguments::F64, ResultChannel::Integer)?;
    execute_artifact(compiled, args, true, ResultKind::Integer)
}

pub fn exec_aarch64_f64(compiled: &CompiledArtifact) -> Result<f64, String> {
    channel::validate(compiled, &[], Arguments::Integer, ResultChannel::F64)?;
    execute_artifact(compiled, &[], false, ResultKind::F64).map(f64::from_bits)
}

fn execute_artifact(
    compiled: &CompiledArtifact,
    args: &[u64],
    floating: bool,
    result: ResultKind,
) -> Result<u64, String> {
    let input = ImageInput::artifact(compiled)?;
    let elf = build_elf(&input, Entry::Code(0), args, floating, result)?;
    let qemu = qemu_aarch64_path().ok_or("qemu-system-aarch64 未找到")?;
    run_qemu(&qemu, &elf)
}

/// 无源码签名的手写汇编按调用方声明的结果寄存器执行。
pub fn exec_aarch64_single_code(code: &CompiledFunction, args: &[u64]) -> Result<u64, String> {
    exec_aarch64_code(&[(0, code.clone())], 0, args)
}

pub fn exec_aarch64_code_f64(code: &CompiledFunction) -> Result<f64, String> {
    let functions = [(0, code.clone())];
    let input = ImageInput::code(
        &functions,
        Some(&code_forge::backend::arm64::RelocPatcherImpl),
    )?;
    let elf = build_elf(&input, Entry::Code(0), &[], false, ResultKind::F64)?;
    let qemu = qemu_aarch64_path().ok_or("qemu-system-aarch64 未找到")?;
    run_qemu(&qemu, &elf).map(f64::from_bits)
}

pub fn exec_aarch64_code_f64_args(code: &CompiledFunction, args: &[u64]) -> Result<u64, String> {
    let functions = [(0, code.clone())];
    let input = ImageInput::code(
        &functions,
        Some(&code_forge::backend::arm64::RelocPatcherImpl),
    )?;
    let elf = build_elf(&input, Entry::Code(0), args, true, ResultKind::Integer)?;
    let qemu = qemu_aarch64_path().ok_or("qemu-system-aarch64 未找到")?;
    run_qemu(&qemu, &elf)
}

/// 完整模块执行；原始编号、对象布局及编码器来自编译产物。
pub fn exec_aarch64_module(
    module: &CompiledModule,
    main: &str,
    args: &[u64],
) -> Result<u64, String> {
    exec_aarch64_modules(&[module], 0, main, args)
}

/// 多模块声明按导出名称解析，私有符号及相同局部编号分别保留所属模块。
pub fn exec_aarch64_modules(
    modules: &[&CompiledModule],
    main_module: usize,
    main: &str,
    args: &[u64],
) -> Result<u64, String> {
    let input = ImageInput::compiled(modules)?;
    let elf = build_elf(
        &input,
        Entry::Named {
            module: main_module,
            name: main,
        },
        args,
        false,
        ResultKind::Integer,
    )?;
    let qemu = qemu_aarch64_path().ok_or("qemu-system-aarch64 未找到")?;
    run_qemu(&qemu, &elf)
}

/// 独立 ABI 参照的裸代码入口：编号和 A64 补丁器由调用方及此执行器明确交付。
pub fn exec_aarch64_code(
    functions: &[(u32, CompiledFunction)],
    main: u32,
    args: &[u64],
) -> Result<u64, String> {
    let input = ImageInput::code(
        functions,
        Some(&code_forge::backend::arm64::RelocPatcherImpl),
    )?;
    let elf = build_elf(&input, Entry::Code(main), args, false, ResultKind::Integer)?;
    let qemu = qemu_aarch64_path().ok_or("qemu-system-aarch64 未找到")?;
    run_qemu(&qemu, &elf)
}

/// 独立调用者可与编译产物混排，编译实例能力借用至客体执行结束。
pub fn exec_aarch64_mixed(
    functions: &[ImageFunction<'_>],
    main: u32,
    args: &[u64],
) -> Result<u64, String> {
    let input = ImageInput::mixed(functions)?;
    let elf = build_elf(&input, Entry::Code(main), args, false, ResultKind::Integer)?;
    let qemu = qemu_aarch64_path().ok_or("qemu-system-aarch64 未找到")?;
    run_qemu(&qemu, &elf)
}
// ─────────────────── 指令发射小工具 ───────────────────

fn w(b: &mut Vec<u8>, inst: u32) {
    b.extend_from_slice(&inst.to_le_bytes());
}

/// movz/movk 载入 64 位常量到 xRd。
/// 全字 = op9 基值（[31:23]）<<23 | hw<<21 | imm16<<5 | rd：
///   movz x 基 0x1A5<<23=0xD2800000；movk x 基 0x1E5<<23=0xF2800000
fn mov_imm(b: &mut Vec<u8>, rd: u32, val: u64) {
    let mut v = val;
    let mut hw = 0u32;
    while hw < 4 {
        let part = (v & 0xFFFF) as u32;
        let top: u32 = if hw == 0 { 0x1A5 } else { 0x1E5 };
        w(b, (top << 23) | (hw << 21) | (part << 5) | rd);
        v >>= 16;
        hw += 1;
        if v == 0 {
            break;
        }
    }
}

/// 参数高位在入口解析后按 ABI 准备；固定槽长保证补齐高位不会移动函数地址。
fn mov_argument(b: &mut Vec<u8>, rd: u32, val: u64) {
    let end = b.len() + 16;
    mov_imm(b, rd, val);
    while b.len() < end {
        w(b, 0xD503_201F); // nop
    }
}

/// add xd, xm, #0（mov sp, xm 等 sp 语义必须走 ADD——ORR rd=31 写 xzr 无效）
fn mov_sp_reg(b: &mut Vec<u8>, rd: u32, rm: u32) {
    // add imm X：0x91000000 | (rn<<5) | rd（imm=0）
    w(b, 0x91000000u32 | (rm << 5) | rd);
}

fn hlt(b: &mut Vec<u8>) {
    w(b, 0xD4400000 | (0xF000 << 5)); // hlt #0xf000（semihosting；imm16 在 [21:5]）
}

fn bl_here(b: &mut Vec<u8>) -> usize {
    // bl #0 占位（返回该指令字节偏移以便回填 imm26）
    let off = b.len();
    w(b, 0x94000000);
    off
}

/// crt0 前缀：设栈 + 参数 + bl 占位 + semihosting 退出块。
/// 返回 (bytes, bl_off) —— bl_off 由调用方回填跳 main。
fn crt0_with_exit(
    args: &[u64],
    f64_args: bool,
    result: ResultKind,
    root: u64,
    vectors: u64,
) -> (Vec<u8>, usize) {
    let mut b: Vec<u8> = Vec::new();
    // 固定四条指令预留完整地址，回填时长度不变，函数与重定位位置不会漂移。
    for hw in 0..4 {
        w(
            &mut b,
            (if hw == 0 { 0xD2800000 } else { 0xF2800000 }) | (hw << 21),
        );
    }
    mov_sp_reg(&mut b, 31, 0); // mov sp, x0（add 形式）
    // **开 FP/SIMD**（v27 M6-101）：A64 复位时 CPACR_EL1.FPEN=0，访问 d/v 寄存器
    // 会 trap 到异常向量（实测：浮点用例在 `fmov d0, x9` 处跳 0x200 死循环）。
    // 无条件开（整数路径无害）：mov x9,#0x300000; msr cpacr_el1,x9; isb。
    w(&mut b, 0xD2A0_0609);
    w(&mut b, 0xD518_1049);
    w(&mut b, 0xD503_3FDF);
    memory::setup(&mut b, root, vectors);
    for (i, a) in args.iter().enumerate().take(8) {
        if f64_args {
            // 浮点实参走 AAPCS64 的 d0..d7：位模式先进 x9，再 `fmov dN, x9`
            // （0x9E670000 | (M<<5) | N，M=9）。
            mov_argument(&mut b, 9, *a);
            w(&mut b, 0x9E67_0000 | (9 << 5) | i as u32);
        } else {
            mov_argument(&mut b, i as u32, *a);
        }
    }
    let bl_off = bl_here(&mut b);
    // ── 退出块（main ret 后执行；LR 指向 bl+4=本块开头）──
    // virt 的 PL011 UART，x9=设备、x10=载荷、w11=状态；不向通用接收端泄漏设备知识。
    report(
        &mut b,
        super::guest_result::HEADER,
        match result {
            ResultKind::Integer => 0xAA00_03EA, // mov x10,x0
            ResultKind::F64 => 0x9E66_000A,     // fmov x10,d0
        },
    );
    (b, bl_off)
}

/// 正常返回与异常共用有界记录发射；具体返回／异常寄存器由入口交付搬运指令。
fn report(b: &mut Vec<u8>, header: [u8; 8], result_move: u32) {
    mov_imm(b, 9, 0x0900_0000);
    mov_imm(b, 10, 0x60);
    w(b, 0xB900_0000 | (11 << 10) | (9 << 5) | 10);
    mov_imm(b, 10, 0x301);
    w(b, 0xB900_0000 | (12 << 10) | (9 << 5) | 10);
    for byte in header {
        mov_imm(b, 10, u64::from(byte));
        uart_byte(b);
    }
    w(b, result_move);
    for _ in 0..8 {
        uart_byte(b);
        w(b, 0xD348_FD4A); // lsr x10,x10,#8
    }
    // sub sp, sp, #16（d10043ff 形式：sub sp,sp,#16）
    w(b, 0xD10043FF);
    mov_imm(b, 2, 0x20026);
    w(b, 0xF90003E2); // str x2, [sp]
    w(b, 0xF90007FF); // str xzr, [sp, #8]：工具成功状态，不承载客体值
    mov_sp_reg(b, 1, 31); // mov x1, sp（add 形式）
    mov_imm(b, 0, 0x18);
    hlt(b);
    w(b, 0x14000000); // b .（保险自旋，正常不会到达）
}

/// 等待 TXFF 清零后发送 x10 的低字节；状态轮询使用独立 w11。
fn uart_byte(out: &mut Vec<u8>) {
    w(out, 0xB940_0000 | (6 << 10) | (9 << 5) | 11); // ldr w11,[x9,#0x18]
    w(out, 0x3700_0000 | (5 << 19) | (0x3fff << 5) | 11); // tbnz w11,#5,-4
    w(out, 0x3900_0000 | (9 << 5) | 10); // strb w10,[x9]
}

// ─────────────────── ELF 打包 ───────────────────

fn build_elf(
    input: &ImageInput<'_>,
    entry: Entry<'_>,
    args: &[u64],
    f64_args: bool,
    result: ResultKind,
) -> Result<Vec<u8>, String> {
    super::image::validate_target(input, "arm64")?;
    if args.len() > 8 {
        return Err("aarch64 guest entry supports at most 8 register arguments".into());
    }
    let (prefix, _) = crt0_with_exit(args, f64_args, result, ENTRY, ENTRY);
    let mut linked = input.link(
        &prefix,
        ENTRY,
        4096,
        (RAM_MIB * 1024 * 1024 - STACK_BYTES) as usize,
    )?;
    let args = channel::guest_call(
        &linked,
        &entry,
        args,
        if f64_args {
            Arguments::F64
        } else {
            Arguments::Integer
        },
        match result {
            ResultKind::Integer => ResultChannel::Integer,
            ResultKind::F64 => ResultChannel::F64,
        },
        code_forge::backend::arm64::TargetMachine::new(),
    )?;
    let map = memory::append(
        &mut linked,
        (RAM_MIB * 1024 * 1024 - STACK_BYTES - 4096) as usize,
    )?;
    let (prepared, bl_off) = crt0_with_exit(&args, f64_args, result, map.root, map.vectors);
    if prepared.len() != prefix.len() {
        return Err("aarch64 crt0 layout changed".into());
    }
    linked.bytes[..prepared.len()].copy_from_slice(&prepared);
    let main_start = entry.offset(&linked)?;
    let mut code = linked.bytes[..linked.data_start].to_vec();
    let data = linked.bytes.split_off(linked.data_start);
    let data_vaddr = ENTRY
        .checked_add(linked.data_start as u64)
        .ok_or("guest data address overflow")?;
    // crt0 的分支也使用执行器明确持有的编码器，范围与对齐检查交给统一重定位框架。
    let branch = code_forge::Relocation {
        endian: code_forge::ir::Endianness::Little,
        offset: bl_off,
        kind: code_forge::RelocKind::relative(4, 0),
        symbol: code_forge::SymbolRef::CodeOffset(main_start as u64),
        addend: 0,
        reloc: "".into(),
    };
    code_forge::backend::machine::reloc_patcher::apply_relocation(
        &mut code,
        &branch,
        ENTRY + main_start as u64,
        ENTRY,
        Some(&code_forge::backend::arm64::RelocPatcherImpl),
    )
    .map_err(|e| e.to_string())?;
    let image_end = data_vaddr
        .checked_add(data.len() as u64)
        .ok_or("image size overflow")?;
    let stack_top = image_end
        .checked_add(0xFFF)
        .map(|v| v & !0xFFF)
        .and_then(|v| v.checked_add(STACK_BYTES))
        .ok_or("stack address overflow")?;
    if stack_top > ENTRY + RAM_MIB * 1024 * 1024 {
        return Err("aarch64 test image and stack exceed QEMU RAM budget".into());
    }
    for hw in 0..4 {
        let imm = ((stack_top >> (hw * 16)) & 0xFFFF) as u32;
        let word =
            (if hw == 0 { 0xD2800000 } else { 0xF2800000 }) | ((hw as u32) << 21) | (imm << 5);
        code[hw * 4..hw * 4 + 4].copy_from_slice(&word.to_le_bytes());
    }

    let text_off = 0x1000u64;
    let data_off = text_off + code.len() as u64;
    // 数据段**虚拟地址**按页对齐（与程序头 p_vaddr 同口径）：全局地址补丁必须用它。
    let hdr_len = 64u64;
    let phentsize = 56u64;
    let phnum = if data.is_empty() { 1u64 } else { 2u64 };

    let mut e: Vec<u8> = Vec::new();
    // ELF64 header（little endian）
    e.extend(&[0x7F, b'E', b'L', b'F', 2, 1, 1, 0, 0, 0, 0, 0, 0, 0, 0, 0]);
    e.extend(&2u16.to_le_bytes()); // ET_EXEC
    e.extend(&EM_AARCH64.to_le_bytes());
    e.extend(&1u32.to_le_bytes()); // version
    e.extend(&ENTRY.to_le_bytes());
    e.extend(&hdr_len.to_le_bytes()); // phoff
    e.extend(&0u64.to_le_bytes()); // shoff
    e.extend(&0u32.to_le_bytes()); // flags
    e.extend(&(hdr_len as u16).to_le_bytes());
    e.extend(&(phentsize as u16).to_le_bytes());
    e.extend(&(phnum as u16).to_le_bytes());
    e.extend(&0u16.to_le_bytes());
    e.extend(&0u16.to_le_bytes());
    e.extend(&0u16.to_le_bytes());
    debug_assert_eq!(e.len(), 64);

    // PT_LOAD helper（aarch64：seg 地址须 4K 对齐语义可放宽——QEMU 接受）
    let ph = |off: u64, vaddr: u64, filesz: u64, flags: u32| {
        let mut p: Vec<u8> = Vec::new();
        p.extend(&1u32.to_le_bytes()); // PT_LOAD
        p.extend(&flags.to_le_bytes());
        p.extend(&off.to_le_bytes());
        p.extend(&vaddr.to_le_bytes());
        p.extend(&vaddr.to_le_bytes());
        p.extend(&filesz.to_le_bytes());
        p.extend(&filesz.to_le_bytes());
        p.extend(&0x1000u64.to_le_bytes());
        p
    };
    e.extend(ph(text_off, ENTRY, code.len() as u64, 5)); // R+X
    if !data.is_empty() {
        e.extend(ph(data_off, data_vaddr, data.len() as u64, 6)); // R+W
    }
    while (e.len() as u64) < text_off {
        e.push(0);
    }
    e.extend_from_slice(&code);
    if !data.is_empty() {
        while (e.len() as u64) < data_off {
            e.push(0);
        }
        e.extend_from_slice(&data);
    }
    Ok(e)
}

fn run_qemu(qemu: &PathBuf, elf: &[u8]) -> Result<u64, String> {
    let _qemu_guard = super::qemu_serialize();
    // LSE 原子（ARMv8.1）需要能执行它的 CPU 模型：默认 `max`（全特性，含 LSE/原子），
    // 老机型（cortex-a57）只够非原子路径。`FORGE_A64_CPU` 可覆盖（如做基线回归）。
    let cpu = std::env::var("FORGE_A64_CPU").unwrap_or_else(|_| "max".to_string());
    if let Ok(d) = std::env::var("FORGE_A64_DUMP") {
        let _ = std::fs::write(d, elf);
    }
    super::guest_result::run(
        elf,
        |path| {
            let mut command = Command::new(qemu);
            command
                .args([
                    "-M",
                    "virt",
                    "-m",
                    &RAM_MIB.to_string(),
                    "-cpu",
                    &cpu,
                    "-kernel",
                ])
                .arg(path)
                .args([
                    "-display",
                    "none",
                    "-semihosting-config",
                    "enable=on,target=native",
                    "-monitor",
                    "none",
                    "-serial",
                    "stdio",
                    "-no-reboot",
                ]);
            if let Ok(trace) = std::env::var("FORGE_A64_TRACE") {
                command.args(["-d", "in_asm", "-D", &trace]);
            }
            command
        },
        super::guest_result::timeout(),
    )
    .map_err(|e| format!("qemu-aarch64: {e}"))
}

#[cfg(test)]
mod tests;
