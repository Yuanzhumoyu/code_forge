//! QEMU riscv64 执行器（B2）。
//!
//! 本机 Windows 无 user-mode `qemu-riscv64`，只有 system 模式
//! `qemu-system-riscv64.exe`。验证链路（实测校准过）：
//!
//! 1. 把编译产物（riscv64 机器码）打包成裸机 ELF：
//!    - 入口 0x8000_0000（QEMU virt 机器 RAM 基址；RAM 128MB）
//!    - crt0 壳：栈区放在完整代码／数据镜像之后；参数按序 `li a0..a7`；
//!      `jal x1, main`；返回后 UART 输出版本化结果记录，保留所选 a0／fa0 的完整位模式；
//!      sifive_test 仅用 0x5555 请求成功退出，不再承载返回值。
//!    - 机器码紧随 crt0；尾部预留栈区。
//! 2. 子进程运行：
//!    `qemu-system-riscv64 -M virt -bios none -kernel app.elf
//!     -display none -monitor none -serial stdio`
//! 3. 接收端同时要求进程成功退出与完整结果记录；异常、缺记录、截断、重复或
//!    超时均失败。宿主退出码宽度与结果载荷无关。
//!
//! QEMU 路径探测：`QEMU_RISCV64`显式文件路径或命令名 → PATH。找不到时
//! 矩阵记录 unavailable；原本只验证编译的用例可继续，但不能代替执行证据。

use super::channel::{self, Arguments, ResultChannel};
use super::guest_result::ResultKind;
use super::image::{Entry, ImageFunction, ImageInput};
use code_forge::backend::{CompiledArtifact, CompiledFunction, CompiledModule};
use std::path::PathBuf;
use std::process::Command;
mod memory;

/// QEMU system-mode riscv64 模拟器路径（None = 未找到）。
pub fn qemu_riscv64_path() -> Option<PathBuf> {
    forge_test_model::tools::find_program("QEMU_RISCV64", "qemu-system-riscv64")
}

// ─────────────────────────────────────────────────────────────
// RISC-V 指令编码 helper（RV64I 子集）
// ─────────────────────────────────────────────────────────────

/// addi rd, rs1, imm12（opcode 0x13, funct3=0）
fn inst_addi(rd: u32, rs1: u32, imm12: i64) -> [u8; 4] {
    let w = 0x13u32 | (rd & 0x1F) << 7 | (rs1 & 0x1F) << 15 | ((imm12 as u32 & 0xFFF) << 20);
    w.to_le_bytes()
}
/// lui rd, imm20（opcode 0x37）
fn inst_lui(rd: u32, imm20: u64) -> [u8; 4] {
    let w = 0x37u32 | (rd & 0x1F) << 7 | ((imm20 & 0xFFFFF) as u32) << 12;
    w.to_le_bytes()
}
/// slli rd, rs1, shamt（opcode 0x13, funct3=1）
fn inst_slli(rd: u32, rs1: u32, shamt: u32) -> [u8; 4] {
    let w = 0x13u32 | (rd & 0x1F) << 7 | (rs1 & 0x1F) << 15 | (shamt & 0x3F) << 20 | (1u32 << 12);
    w.to_le_bytes()
}
/// srli rd, rs1, shamt（opcode 0x13, funct3=5）
fn inst_srli(rd: u32, rs1: u32, shamt: u32) -> [u8; 4] {
    let w = 0x13u32 | (rd & 0x1F) << 7 | (rs1 & 0x1F) << 15 | (shamt & 0x3F) << 20 | (5u32 << 12);
    w.to_le_bytes()
}
/// or rd, rs1, rs2（opcode 0x33, funct3=6）
fn inst_or(rd: u32, rs1: u32, rs2: u32) -> [u8; 4] {
    let w = 0x33u32 | (rd & 0x1F) << 7 | (rs1 & 0x1F) << 15 | (rs2 & 0x1F) << 20 | (6u32 << 12);
    w.to_le_bytes()
}
/// `fmv.d.x`（opcode 0x53, funct3=0, **funct7=0x79**）：把 rs1（GPR）的 64 位**位模式**
/// 原样搬进 rd（FPR）。crt0 用它在不写浮点汇编的情况下装 `fa0..fa3`（见
/// [`gen_crt0_with`] 的 `Crt0Args::F64`）。要求 `mstatus.FS != Off`（crt0 已先置 Dirty）。
///
/// funct7 口径（曾写错成 0x39 → 非法指令 → QEMU 静默挂起，靠 PROBE dump 定位）：
/// `FMV.W.X = 0x78`、`FMV.D.X = 0x79`（与 `FMV.X.W = 0x70`、`FMV.X.D = 0x71` 成对）。
fn inst_fmv_d_x(rd: u32, rs1: u32) -> [u8; 4] {
    let w = 0x53u32 | (rd & 0x1F) << 7 | (rs1 & 0x1F) << 15 | (0x79u32 << 25);
    w.to_le_bytes()
}

/// fmv.x.d：读取浮点返回位模式，保留 NaN 载荷和负零，不能以 fcvt 数值转换代替。
fn inst_fmv_x_d(rd: u32, rs1: u32) -> [u8; 4] {
    let w = 0x53u32 | (rd & 0x1F) << 7 | (rs1 & 0x1F) << 15 | (0x71u32 << 25);
    w.to_le_bytes()
}

/// `fmv.w.x`（opcode 0x53, funct3=0, funct7=0x78）：取 rs1 的**低 32 位**位模式进 rd（FPR）。
fn inst_fmv_w_x(rd: u32, rs1: u32) -> [u8; 4] {
    let w = 0x53u32 | (rd & 0x1F) << 7 | (rs1 & 0x1F) << 15 | (0x78u32 << 25);
    w.to_le_bytes()
}
/// jal rd, imm20（opcode 0x6F）
fn inst_jal(rd: u32, imm: i64) -> [u8; 4] {
    let v = imm as u32 & 0x1F_FFFF;
    let enc =
        (v >> 20 & 1) << 31 | (v >> 1 & 0x3FF) << 21 | (v >> 11 & 1) << 20 | (v >> 12 & 0xFF) << 12;
    let w = 0x6Fu32 | (rd & 0x1F) << 7 | enc;
    w.to_le_bytes()
}

/// `lui`+`addi` 的位段拆分：(hi20, lo12)。`addi` 加的是符号扩展 12 位，
/// 故 hi20 需 `+0x800` 预补偿。
fn li32_parts(v: i32) -> (u64, i64) {
    let v = v as i64;
    let hi = (((v + 0x800) >> 12) & 0xFFFFF) as u64;
    let lo = v << 52 >> 52; // 低 12 位符号扩展（-2048..=2047）
    (hi, lo)
}

/// `lui hi20; addi lo12` 在 RV64 上实际装入的 64 位值（`lui` 符号扩展）。
/// 不是所有 i32 都可达：`+0x800` 预补偿在 `0x7FFF_F800..=0x7FFF_FFFF`
/// 溢出到 hi20=0x80000（负），结果比目标少 2^32——这些值走分段路径。
fn li32_eval(hi: u64, lo: i64) -> i64 {
    ((((hi as u32) << 12) as i32) as i64).wrapping_add(lo)
}

/// 32 位有符号立即数 → `lui` + `addi`。RV64 上结果符号扩展到 64 位；
/// 调用方需保证 `li32_eval` 精确，或只依赖低 32 位（见 `inst_li64` 分段路径）。
fn inst_li32(rd: u32, v: i32) -> Vec<u8> {
    let (hi, lo) = li32_parts(v);
    let mut out = Vec::new();
    out.extend(inst_lui(rd, hi));
    out.extend(inst_addi(rd, rd, lo));
    out
}

/// 64 位立即数 → 指令序列（精确，无静默截断）。
///
/// - 小值（±2047）→ 单 `addi`；
/// - `lui`+`addi` 精确可达 → 两条；
/// - 其余 → 高 32 位左移 32（`slli` 丢弃 `lui` 的符号扩展位）+ 低 32 位
///   零扩展（`slli`/`srli` 对）后 `or` 合并，scratch 用 t0(x5)。分段路径
///   只依赖各半的低 32 位，故不受 `li32_eval` 的不可达窗口影响。
///
/// 早期版本只有前两个分支且无精确性检查，>32 位的值被静默算成 0（`lui` 的
/// hi20 被 `& 0xFFFFF` 截掉）——矩阵用例传 `0x2_0000_0000` 时实际收到 0，
/// 断言拿到的是"比较 0 与 0"的结果而非被测语义（混宽 icmp 用例实证）。
fn inst_li64(rd: u32, v: i64) -> Vec<u8> {
    let mut out = Vec::new();
    if (-2048..2048).contains(&v) {
        out.extend(inst_addi(rd, 0, v));
        return out;
    }
    let (hi20, lo12) = li32_parts(v as i32);
    if v == (v as i32) as i64 && li32_eval(hi20, lo12) == v {
        out.extend(inst_li32(rd, v as i32));
        return out;
    }
    const SCRATCH: u32 = 5; // t0——非参数寄存器，crt0 中无后续依赖
    debug_assert_ne!(rd, SCRATCH, "li64 目标不能是 scratch t0");
    out.extend(inst_li32(rd, (v >> 32) as i32));
    out.extend(inst_slli(rd, rd, 32));
    out.extend(inst_li32(SCRATCH, v as i32));
    out.extend(inst_slli(SCRATCH, SCRATCH, 32));
    out.extend(inst_srli(SCRATCH, SCRATCH, 32));
    out.extend(inst_or(rd, rd, SCRATCH));
    out
}

// ─────────────────────────────────────────────────────────────
// 裸机 ELF 打包（手写最小 ELF64：header + 1 个 PT_LOAD）
// ─────────────────────────────────────────────────────────────

/// 裸机 RAM 中的镜像入口与专用栈区大小。
const ENTRY: u64 = 0x8000_0000;
const STACK_BYTES: usize = 0x4000; // 16KB 栈区（image 尾部）
// LP64D 的整数 a0..a7 与浮点 fa0..fa7 使用相同的类内编号。
// 这是启动壳的 ABI 事实；通用执行接口不维护架构或参数数量名单。
const ARGUMENT_REGISTERS: [u32; 8] = [10, 11, 12, 13, 14, 15, 16, 17];

fn stack_top(image_bytes: usize) -> u64 {
    // 代码超过 64 KiB 后固定栈顶会落进代码，保存返回地址即覆写指令。
    // 从最终镜像末尾按页对齐预留，单函数和模块共用同一个布局。
    let start = image_bytes.checked_add(4095).expect("image too large") & !4095;
    let end = start
        .checked_add(STACK_BYTES)
        .expect("stack extent overflow");
    assert!(
        end <= 128 * 1024 * 1024,
        "image and stack exceed QEMU virt RAM"
    );
    ENTRY + end as u64
}

/// crt0 的参数装载方式。
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Crt0Args {
    /// 整数：`li a0..a7`（LP64D 的整型参数寄存器）。
    Int,
    /// f64：`li a0; fmv.d.x fa{i}, a0` 逐个装（位模式原样进浮点参数寄存器）。
    F64,
    /// f32：`li a0; fmv.w.x fa{i}, a0`（只取低位 32 位）。
    F32,
}

/// crt0：li sp + 参数 li a0..a7 + jal x1, main + exit_seq（sifive_test）。
/// `main_off` = main 相对镜像起点的字节偏移（jal 目标；单函数 = crt0 末尾，
/// 模块版 = 函数布局偏移）。返回 crt0 字节。
#[cfg(test)]
fn gen_crt0(args: &[u64], main_off: usize, stack: u64) -> Vec<u8> {
    gen_crt0_with(args, main_off, Crt0Args::Int, stack, ResultKind::Integer)
}

fn gen_crt0_with(
    args: &[u64],
    main_off: usize,
    arg_kind: Crt0Args,
    stack: u64,
    result: ResultKind,
) -> Vec<u8> {
    gen_crt0_layout(args, main_off, arg_kind, stack, result).0
}

/// 两遍布局显式交付入口跳转字段的位置，不从启动指令数量或退出块长度倒算。
fn gen_crt0_layout(
    args: &[u64],
    main_off: usize,
    arg_kind: Crt0Args,
    stack: u64,
    result: ResultKind,
) -> (Vec<u8>, usize) {
    gen_crt0_memory(args, main_off, arg_kind, stack, result, ENTRY)
}

fn gen_crt0_memory(
    args: &[u64],
    main_off: usize,
    arg_kind: Crt0Args,
    stack: u64,
    result: ResultKind,
    read_only_end: u64,
) -> (Vec<u8>, usize) {
    let mut crt0: Vec<u8> = Vec::new();
    // 栈顶按页对齐且处于 RAM 的低 32 位地址，固定三条指令让两遍布局长度一致。
    assert!(stack.is_multiple_of(4096) && stack <= u32::MAX as u64);
    crt0.extend(inst_lui(2, (stack >> 12) & 0xFFFFF));
    crt0.extend(inst_slli(2, 2, 32));
    crt0.extend(inst_srli(2, 2, 32));
    // mstatus.FS = Dirty（bits 14:13 = 11）：QEMU 复位 FS=Off → 浮点指令
    // 非法（fadd/feq/fmv/fcvt 等）→ 挂起。crt0 显式置位：
    //   lui t0, 6（0x6000 >> 12 = 6）；csrrs x0, mstatus(0x300), t0
    // 编码：csr 0x300<<20 | rs1 t0(5)<<15 | funct3 010<<12 | rd x0<<7 | 0x73
    //   = 0x3002_A073（注意 funct3 必须是 010=CSRRS；0x3002_F073 是 CSRRC
    //   清位，FS 设不上 → 浮点仍非法 → QEMU 挂起——曾用该错值排查数小时）
    crt0.extend(inst_lui(5, 6));
    crt0.extend(0x3002_A073u32.to_le_bytes()); // csrrs x0, mstatus, t0(x5)
    let vector_address = crt0.len();
    memory::fixed_address(&mut crt0, 6, ENTRY);
    memory::csr(&mut crt0, 0x305, 6); // mtvec 指向本镜像的同步异常处理块。
    memory::setup(&mut crt0, read_only_end);
    // 参数数量在镜像入口检查，逐项装入声明的 ABI 寄存器，不能静默截掉尾部参数。
    // - 整数 → `li a0..a7`（inst_li64 精确装载任意 64 位值）；
    // - f64 → 先 `li a0, <位模式>`，再 `fmv.d.x fa{i}, a0`（位模式原样进 FP 寄存器；
    //   a0 只是中转，每个参数处理完立刻搬走，故复用同一个中转寄存器安全）。
    for (&reg, &arg) in ARGUMENT_REGISTERS.iter().zip(args) {
        // 每个参数保留最大八条 li64 的空间；解析入口后扩展高位不改变链接地址。
        let end = crt0.len() + 32;
        let rd = if arg_kind == Crt0Args::Int { reg } else { 10 };
        crt0.extend(inst_li64(rd, arg as i64));
        while crt0.len() < end {
            crt0.extend(inst_addi(0, 0, 0)); // nop
        }
        match arg_kind {
            Crt0Args::Int => {}
            Crt0Args::F64 => {
                crt0.extend(inst_fmv_d_x(reg, 10));
            }
            Crt0Args::F32 => {
                crt0.extend(inst_fmv_w_x(reg, 10));
            }
        }
    }
    // virt 的 NS16550 UART：t3=设备、t4=发送值、t5=状态；返回寄存器保持到载荷发完。
    // 这些是此执行器的机器事实，共享结果接收端不包含设备地址或寄存器目录。
    let result_move = match result {
        ResultKind::Integer => inst_addi(29, 10, 0), // t4=a0
        ResultKind::F64 => inst_fmv_x_d(29, 10),     // t4=fa0 的位模式
    };
    let exit_seq = report(super::guest_result::HEADER, result_move);
    // jal x1, main —— jal 的 imm = main 绝对偏移 - jal 自身绝对位置
    let jal_abs = crt0.len();
    let jal_imm = main_off as i64 - jal_abs as i64;
    crt0.extend(inst_jal(1, jal_imm));
    crt0.extend(&exit_seq);
    let vector = ENTRY + crt0.len() as u64;
    let mut address = Vec::new();
    memory::fixed_address(&mut address, 6, vector);
    crt0[vector_address..vector_address + address.len()].copy_from_slice(&address);
    // mcause 的精确位模式经异常记录返回；不能把缺失结果或超时当成权限拒绝。
    let cause = (0x73u32 | (31 << 7) | (2 << 12) | (0x342 << 20)).to_le_bytes();
    crt0.extend(cause); // csrr t6,mcause；正常报告的暂存寄存器不会覆盖它。
    crt0.extend(report(
        super::guest_result::ERROR_HEADER,
        inst_addi(29, 31, 0),
    ));
    (crt0, jal_abs)
}

fn report(header: [u8; 8], result_move: [u8; 4]) -> Vec<u8> {
    let mut exit_seq = Vec::new();
    exit_seq.extend(inst_li64(28, 0x1000_0000));
    exit_seq.extend(inst_addi(29, 0, 3));
    exit_seq.extend((0x23u32 | (3 << 7) | (28 << 15) | (29 << 20)).to_le_bytes());
    for byte in header {
        exit_seq.extend(inst_addi(29, 0, i64::from(byte)));
        uart_byte(&mut exit_seq);
    }
    exit_seq.extend(result_move);
    for _ in 0..8 {
        uart_byte(&mut exit_seq);
        exit_seq.extend(inst_srli(29, 29, 8));
    }
    exit_seq.extend(inst_li64(16, 0x100000)); // a6 = 0x100000（TEST 寄存器）
    exit_seq.extend(inst_li64(15, 0x5555)); // 成功退出，进程状态不再混入客体返回值。
    // sw a5, 0(a6)：opcode 0x23, funct3=2, rs1=16(a6)<<15, rs2=15(a5)<<20
    let sw = 0x23u32 | (15u32 << 20) | (2u32 << 12) | (16u32 << 15);
    exit_seq.extend(sw.to_le_bytes());
    // 设备未退出时自旋，宿主超时会终止并回收进程，不将缺失退出视为成功。
    exit_seq.extend(0x63u32.to_le_bytes());
    exit_seq
}

/// 等待 THRE 后输出 t4 的低字节；MMIO 状态轮询只使用 t5。
fn uart_byte(out: &mut Vec<u8>) {
    out.extend((0x03u32 | (30 << 7) | (4 << 12) | (28 << 15) | (5 << 20)).to_le_bytes()); // lbu t5,5(t3)
    out.extend((0x13u32 | (30 << 7) | (7 << 12) | (30 << 15) | (32 << 20)).to_le_bytes()); // andi t5,t5,32
    // beq t5,zero,-8；B 型分散立即数，回到 LSR 读取。
    out.extend((0xfe00_0ce3u32 | (30 << 15)).to_le_bytes());
    out.extend((0x23u32 | (28 << 15) | (29 << 20)).to_le_bytes()); // sb t4,0(t3)
}

/// 把镜像（crt0+code+栈）包成最小 ELF64。
fn wrap_elf(image: &[u8]) -> Vec<u8> {
    // ── ELF header（64 字节）──
    let mut elf = Vec::new();
    elf.extend_from_slice(&[0x7F, b'E', b'L', b'F']); // magic
    elf.push(2); // ELFCLASS64
    elf.push(1); // ELFDATA2LSB
    elf.push(1); // EV_CURRENT
    elf.push(0); // ELFOSABI_NONE
    elf.push(0); // EI_ABIVERSION
    elf.extend([0u8; 7]); // padding（e_ident 共 16 字节）
    elf.extend(&2u16.to_le_bytes()); // ET_EXEC
    elf.extend(&243u16.to_le_bytes()); // e_machine = EM_RISCV
    elf.extend(&1u32.to_le_bytes()); // e_version
    elf.extend(&ENTRY.to_le_bytes()); // e_entry
    elf.extend(&64u64.to_le_bytes()); // e_phoff
    elf.extend(&0u64.to_le_bytes()); // e_shoff
    elf.extend(&0u32.to_le_bytes()); // e_flags
    elf.extend(&64u16.to_le_bytes()); // e_ehsize
    elf.extend(&56u16.to_le_bytes()); // e_phentsize
    elf.extend(&1u16.to_le_bytes()); // e_phnum
    elf.extend(&0u16.to_le_bytes()); // e_shentsize
    elf.extend(&0u16.to_le_bytes()); // e_shnum
    elf.extend(&0u16.to_le_bytes()); // e_shstrndx

    // ── Program header（56 字节）：PT_LOAD，vaddr=ENTRY、offset=120 ──
    elf.extend(&1u32.to_le_bytes()); // p_type = PT_LOAD
    elf.extend(&7u32.to_le_bytes()); // p_flags = PF_R|PF_W|PF_X
    elf.extend(&120u64.to_le_bytes()); // p_offset = 120（ELF 头之后）
    elf.extend(&ENTRY.to_le_bytes()); // p_vaddr
    elf.extend(&ENTRY.to_le_bytes()); // p_paddr
    elf.extend(&(image.len() as u64).to_le_bytes()); // p_filesz
    elf.extend(&(image.len() as u64).to_le_bytes()); // p_memsz
    elf.extend(&4096u64.to_le_bytes()); // p_align

    elf.extend_from_slice(image);
    elf
}

/// 运行 ELF，进程生命周期与有界结果接收由两套 QEMU 共用的实现管理。
fn run_qemu(elf: &[u8], label: &str) -> Result<u64, String> {
    let _qemu_guard = super::qemu_serialize();
    let qemu = qemu_riscv64_path().ok_or_else(|| {
        "QEMU riscv64 未找到（设置 QEMU_RISCV64 或安装 qemu-system-riscv64）".to_string()
    })?;
    // 调试钩子：FORGE_QEMU_DUMP=路径 时保存 ELF 供 qemu -d in_asm 分析
    if let Ok(dump) = std::env::var("FORGE_QEMU_DUMP") {
        let _ = std::fs::write(&dump, elf);
    }
    if let Ok(dp) = std::env::var("FGE_QEMU_DUMP") {
        let dir = std::env::temp_dir();
        static S2: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
        let n = S2.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let p = dir.join(format!("fge3_{label}_{}_{}.elf", std::process::id(), n));
        let _ = std::fs::write(&p, elf);
        let _ = dp;
    }
    super::guest_result::run(
        elf,
        |path| {
            let mut command = Command::new(&qemu);
            command
                .args(["-M", "virt", "-cpu", "rv64", "-bios", "none", "-kernel"])
                .arg(path)
                .args(["-display", "none", "-monitor", "none", "-serial", "stdio"]);
            command
        },
        super::guest_result::timeout(),
    )
    .map_err(|e| format!("qemu-riscv64 ({label}): {e}"))
}

/// 单函数也消费完整产物，返回寄存器的完整位模式由调用方解释。
pub fn exec_riscv64(compiled: &CompiledArtifact, args: &[u64]) -> Result<u64, String> {
    channel::validate(compiled, args, Arguments::Integer, ResultChannel::Integer)?;
    execute_artifact(compiled, args, Crt0Args::Int, ResultKind::Integer)
}

pub fn exec_riscv64_f64_args(compiled: &CompiledArtifact, args: &[u64]) -> Result<u64, String> {
    channel::validate(compiled, args, Arguments::F64, ResultChannel::Integer)?;
    execute_artifact(compiled, args, Crt0Args::F64, ResultKind::Integer)
}

pub fn exec_riscv64_f64(compiled: &CompiledArtifact) -> Result<f64, String> {
    channel::validate(compiled, &[], Arguments::Integer, ResultChannel::F64)?;
    execute_artifact(compiled, &[], Crt0Args::Int, ResultKind::F64).map(f64::from_bits)
}

pub fn exec_riscv64_f32_args(compiled: &CompiledArtifact, args: &[u32]) -> Result<u64, String> {
    let args: Vec<u64> = args.iter().map(|&v| u64::from(v)).collect();
    channel::validate(compiled, &args, Arguments::F32, ResultChannel::Integer)?;
    execute_artifact(compiled, &args, Crt0Args::F32, ResultKind::Integer)
}

fn execute_artifact(
    compiled: &CompiledArtifact,
    args: &[u64],
    kind: Crt0Args,
    result: ResultKind,
) -> Result<u64, String> {
    let input = ImageInput::artifact(compiled)?;
    let elf = build_module_elf(&input, Entry::Code(0), args, kind, result)?;
    run_qemu(&elf, "artifact")
}

pub fn exec_riscv64_single_code(code: &CompiledFunction, args: &[u64]) -> Result<u64, String> {
    exec_riscv64_code(&[(0, code.clone())], 0, args)
}

pub fn exec_riscv64_code_f64(code: &CompiledFunction) -> Result<f64, String> {
    let functions = [(0, code.clone())];
    let input = ImageInput::code(
        &functions,
        Some(&code_forge::backend::riscv64::RelocPatcherImpl),
    )?;
    let elf = build_module_elf(&input, Entry::Code(0), &[], Crt0Args::Int, ResultKind::F64)?;
    run_qemu(&elf, "code-f64").map(f64::from_bits)
}

pub fn exec_riscv64_code_f64_args(code: &CompiledFunction, args: &[u64]) -> Result<u64, String> {
    let functions = [(0, code.clone())];
    let input = ImageInput::code(
        &functions,
        Some(&code_forge::backend::riscv64::RelocPatcherImpl),
    )?;
    let elf = build_module_elf(
        &input,
        Entry::Code(0),
        args,
        Crt0Args::F64,
        ResultKind::Integer,
    )?;
    run_qemu(&elf, "code-f64-args")
}

// ─────────────────────────────────────────────────────────────
// 模块执行：多函数打包 + Function 引用重定位（跨函数 Call/递归）
// ─────────────────────────────────────────────────────────────

/// 完整模块执行：原始 FuncRef、GlobalId、数据表达式和实例能力直接进入链接。
pub fn exec_riscv64_module(
    module: &CompiledModule,
    main: &str,
    args: &[u64],
) -> Result<u64, String> {
    exec_riscv64_modules(&[module], 0, main, args)
}

pub fn exec_riscv64_modules(
    modules: &[&CompiledModule],
    main_module: usize,
    main: &str,
    args: &[u64],
) -> Result<u64, String> {
    let input = ImageInput::compiled(modules)?;
    let elf = build_module_elf(
        &input,
        Entry::Named {
            module: main_module,
            name: main,
        },
        args,
        Crt0Args::Int,
        ResultKind::Integer,
    )?;
    run_qemu(&elf, "module")
}

/// 手写机器码参照显式使用裸代码入口，不补造编译产物。
pub fn exec_riscv64_code(
    functions: &[(u32, CompiledFunction)],
    main: u32,
    args: &[u64],
) -> Result<u64, String> {
    let input = ImageInput::code(
        functions,
        Some(&code_forge::backend::riscv64::RelocPatcherImpl),
    )?;
    let elf = build_module_elf(
        &input,
        Entry::Code(main),
        args,
        Crt0Args::Int,
        ResultKind::Integer,
    )?;
    run_qemu(&elf, "code")
}

/// 显式混排裸代码与真实编译实例，客体不按 ISA 名替换产物补丁器。
pub fn exec_riscv64_mixed(
    functions: &[ImageFunction<'_>],
    main: u32,
    args: &[u64],
) -> Result<u64, String> {
    let input = ImageInput::mixed(functions)?;
    let elf = build_module_elf(
        &input,
        Entry::Code(main),
        args,
        Crt0Args::Int,
        ResultKind::Integer,
    )?;
    run_qemu(&elf, "mixed")
}

fn build_module_elf(
    input: &ImageInput<'_>,
    entry: Entry<'_>,
    args: &[u64],
    kind: Crt0Args,
    result: ResultKind,
) -> Result<Vec<u8>, String> {
    super::image::validate_target(input, "riscv64")?;
    if args.len() > ARGUMENT_REGISTERS.len() {
        return Err(format!(
            "riscv64 guest entry supports at most {} register arguments",
            ARGUMENT_REGISTERS.len()
        ));
    }
    let prefix = gen_crt0_with(args, 0, kind, ENTRY, result);
    let mut linked = input.link(&prefix, ENTRY, 4096, 128 * 1024 * 1024 - STACK_BYTES - 4096)?;
    let args = channel::guest_call(
        &linked,
        &entry,
        args,
        match kind {
            Crt0Args::Int => Arguments::Integer,
            Crt0Args::F64 => Arguments::F64,
            Crt0Args::F32 => Arguments::F32,
        },
        match result {
            ResultKind::Integer => ResultChannel::Integer,
            ResultKind::F64 => ResultChannel::F64,
        },
        code_forge::backend::riscv64::TargetMachine::new(),
    )?;
    let main = entry.offset(&linked)?;
    let stack = stack_top(linked.bytes.len());
    // 入口先放零位移，再以真实地址进行有范围检查的 JAL 补丁。
    let (mut crt0, jal) = gen_crt0_memory(
        &args,
        0,
        kind,
        stack,
        result,
        ENTRY + linked.read_only_end as u64,
    );
    if crt0.len() != prefix.len() {
        return Err("riscv64 crt0 layout changed".into());
    }
    let branch = code_forge::Relocation {
        endian: code_forge::ir::Endianness::Little,
        offset: jal,
        kind: code_forge::RelocKind::relative(4, 0),
        symbol: code_forge::SymbolRef::CodeOffset(main as u64),
        addend: 0,
        reloc: "".into(),
    };
    code_forge::backend::machine::reloc_patcher::apply_relocation(
        &mut crt0,
        &branch,
        ENTRY + main as u64,
        ENTRY,
        Some(&code_forge::backend::riscv64::RelocPatcherImpl),
    )
    .map_err(|e| e.to_string())?;
    linked.bytes[..crt0.len()].copy_from_slice(&crt0);
    linked.bytes.resize((stack - ENTRY) as usize, 0);
    Ok(wrap_elf(&linked.bytes))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn qemu_path_detected_or_none() {
        let _ = qemu_riscv64_path();
    }

    #[test]
    fn elf_header_layout() {
        let cf = CompiledFunction {
            target: super::super::artifact::target(
                "riscv64",
                code_forge::ir::DataLayout::parse("e-p:64:64-n32:64-S128").unwrap(),
                &[32, 64],
            ),
            alignment: 4,
            code: vec![0x67, 0x80, 0x00, 0x00], // ret
            code_size: 4,
            relocations: vec![],
            line_entries: vec![],
            cfi: None, // riscv 机器码无 x86 prologue——scan 必 None
            stack_objects: Vec::new(),
        };
        let functions = [(0, cf)];
        let input = ImageInput::code(
            &functions,
            Some(&code_forge::backend::riscv64::RelocPatcherImpl),
        )
        .unwrap();
        let elf = build_module_elf(
            &input,
            Entry::Code(0),
            &[],
            Crt0Args::Int,
            ResultKind::Integer,
        )
        .unwrap();
        assert_eq!(&elf[0..4], &[0x7F, b'E', b'L', b'F']);
        assert_eq!(u16::from_le_bytes([elf[18], elf[19]]), 243, "e_machine");
        assert_eq!(u16::from_le_bytes([elf[56], elf[57]]), 1, "e_phnum");
        assert!(elf.len() > 120);
    }

    #[test]
    fn stack_does_not_overlap_large_code_images() {
        for size in [4, 65532, 65536, 95232, 1024 * 1024] {
            let code = vec![0x13; size];
            let function = CompiledFunction {
                target: super::super::artifact::target(
                    "riscv64",
                    code_forge::ir::DataLayout::parse("e-p:64:64-n32:64-S128").unwrap(),
                    &[32, 64],
                ),
                alignment: 4,
                code: code.clone(),
                code_size: code.len(),
                relocations: vec![],
                line_entries: vec![],
                cfi: None,
                stack_objects: vec![],
            };
            let functions = [(0, function)];
            let input = ImageInput::code(
                &functions,
                Some(&code_forge::backend::riscv64::RelocPatcherImpl),
            )
            .unwrap();
            let elf = build_module_elf(
                &input,
                Entry::Code(0),
                &[],
                Crt0Args::Int,
                ResultKind::Integer,
            )
            .unwrap();
            // 解码真实 crt0 的栈装载序列，并与 ELF 已映射范围核对。
            let stack = eval_li_seq(&elf[120..132], 2);
            let main = gen_crt0(&[], 0, ENTRY).len();
            let code_end = ENTRY + (main + size) as u64;
            assert!(stack - STACK_BYTES as u64 >= code_end);
            assert_eq!(stack, ENTRY + (elf.len() - 120) as u64);
            assert_eq!(&elf[120 + main..120 + main + size], &code);
            assert!(stack.is_multiple_of(16));
        }
    }

    /// 解释 `inst_li64` 生成的序列（addi/lui/slli/srli/or 子集），返回 rd 的
    /// 最终值。长度断言证明不了装载值正确——这里直接求值比对。
    fn eval_li_seq(seq: &[u8], rd: u32) -> u64 {
        let mut regs = [0u64; 32];
        for c in seq.as_chunks::<4>().0 {
            let w = u32::from_le_bytes(*c);
            let d = ((w >> 7) & 0x1F) as usize;
            let f3 = (w >> 12) & 7;
            let s1 = ((w >> 15) & 0x1F) as usize;
            let val = match w & 0x7F {
                // lui：imm20 << 12 后符号扩展到 64 位
                0x37 => (w & 0xFFFF_F000) as i32 as i64 as u64,
                0x13 => {
                    let shamt = (w >> 20) & 0x3F;
                    let imm12 = ((w as i32) >> 20) as i64; // 算术右移 → 符号扩展
                    match f3 {
                        0 => regs[s1].wrapping_add(imm12 as u64), // addi
                        1 => regs[s1] << shamt,                   // slli
                        5 => regs[s1] >> shamt,                   // srli
                        _ => panic!("eval_li_seq: 未预期 funct3={f3}"),
                    }
                }
                0x33 => {
                    assert_eq!(f3, 6, "eval_li_seq: 只应出现 OR");
                    regs[s1] | regs[((w >> 20) & 0x1F) as usize]
                }
                op => panic!("eval_li_seq: 未预期 opcode 0x{op:02x}"),
            };
            if d != 0 {
                regs[d] = val;
            }
        }
        regs[rd as usize]
    }

    #[test]
    fn li64_sequences() {
        // 三条路径的指令数：单 addi / lui+addi / 分段（li32×2 + slli×2 + srli + or）
        assert_eq!(inst_li64(10, 42).len(), 4);
        assert_eq!(inst_li64(10, 0x1234_5678).len(), 8);
        assert_eq!(inst_li64(10, 0x1234_5678_9ABC_DEF0).len(), 32);
        // 值精确性：小值 / 32 位边界 / lui+addi 不可达窗口 / 超 32 位 / 负值
        for v in [
            0i64,
            42,
            -42,
            2047,
            -2048,
            4096,
            0x1234_5678,
            -0x1234_5678,
            0x7FFF_F7FF,
            0x7FFF_F800, // lui+addi 不可达窗口下界 → 分段路径
            i32::MAX as i64,
            i32::MIN as i64,
            0x2_0000_0000, // 矩阵混宽用例实参
            0x2_0000_00FF,
            -0x2_0000_0000,
            0x1234_5678_9ABC_DEF0,
            i64::MAX,
            i64::MIN,
        ] {
            assert_eq!(
                eval_li_seq(&inst_li64(10, v), 10),
                v as u64,
                "li64({v:#x}) 装载值错误"
            );
        }
    }

    #[test]
    fn jal_imm4_encodes_correctly() {
        // jal x1, 4：imm=4 → 位段 [20|10:1|11|19:12] 应为 0x0040_00EF 级
        let bytes = inst_jal(1, 4);
        let w = u32::from_le_bytes(bytes);
        assert_eq!(w & 0x7F, 0x6F, "JAL opcode");
        assert_eq!(w, 0x0040_00EF, "jal x1, +4 标准编码");
    }

    #[test]
    fn module_main_not_found_error() {
        use code_forge::backend::CompileSession;
        use code_forge::prelude::{FunctionBuilder, FunctionSignature, TypeContext, TypeId};
        let sig = FunctionSignature::new(&[], &[TypeId::I64]);
        let mut b = FunctionBuilder::new("only", TypeContext::new(), sig);
        b.create_block_here();
        let c = b.constant(1i64);
        b.ret(&[c]);
        let mut module = code_forge::ir::Module::new();
        module.add_function(b.finish().expect("build"));
        let compiled = CompileSession::new(code_forge::backend::riscv64::TargetMachine::new())
            .compile_module(&module)
            .unwrap();
        let err = exec_riscv64_module(&compiled, "missing", &[]).unwrap_err();
        assert!(err.contains("missing"), "err: {err}");
    }

    #[test]
    fn qemu_exec_module_cross_function() {
        crate::exec::evidence::with_tool(
            "qemu_exec_module_cross_function",
            "qemu-system-riscv64",
            qemu_riscv64_path(),
            || {
                // 真实跨函数 Call：callee(a,b)=a+b；main()=callee(20,22)=42。
                // 覆盖：Call lowering（jal ra, Function 引用）→ reloc patch（生成的补丁器）
                // → QEMU 模块执行。
                use code_forge::backend::CompileSession;
                use code_forge::prelude::{
                    FunctionBuilder, FunctionSignature, Module, TypeContext, TypeId,
                };

                let mut module = Module::new();
                let sig_c = FunctionSignature::new(
                    &[(TypeId::I64, "a"), (TypeId::I64, "b")],
                    &[TypeId::I64],
                );
                let mut bc = FunctionBuilder::new("callee", TypeContext::new(), sig_c);
                let (blk, p) =
                    bc.create_block_with_params(&[(TypeId::I64, "a"), (TypeId::I64, "b")]);
                bc.switch_to_block(blk);
                let s = bc.iadd(p[0], p[1]);
                bc.ret(&[s]);
                let _callee_ref = module.add_function(bc.finish().expect("callee"));

                let sig_m = FunctionSignature::new(&[], &[TypeId::I64]);
                let mut bm = FunctionBuilder::new("main", TypeContext::new(), sig_m);
                bm.create_block_here();
                let a = bm.constant(20i64);
                let b2 = bm.constant(22i64);
                let r = bm.call(_callee_ref, &[a, b2], &[TypeId::I64]);
                bm.ret(&r);
                let _main_ref = module.add_function(bm.finish().expect("main"));

                let compiled =
                    CompileSession::new(code_forge::backend::riscv64::TargetMachine::new())
                        .compile_module(&module)
                        .unwrap();
                let value = exec_riscv64_module(&compiled, "main", &[]).unwrap();
                assert_eq!(value, 42, "跨函数 Call 模块应返回 42");
            },
        );
    }
}
