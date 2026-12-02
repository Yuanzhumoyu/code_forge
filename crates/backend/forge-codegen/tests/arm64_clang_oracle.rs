//! **arm64 对象级 oracle**（v27 P3）：把 A64 编码/对象层与**本机 clang** 独立对照。
//!
//! ## 为什么要有它
//!
//! 现有的 `arm64_tests.rs` / `arm64_tm_tests.rs` 用**手抄的 golden 常量**（当年由
//! `clang --target=aarch64-none-elf -c` + `llvm-objdump` 实测得到）。golden 能防回退，
//! 但防不了"当初抄错"——P3 要求的是**独立 oracle**：同一段汇编文本交给 clang 汇编，
//! 逐字节对照我们的编码器；编译产物再写成真实 ELF 对象，用 LLVM 工具核对
//! `.text` 字节/机器类型/重定位表的存在性。
//!
//! 本套件只验证编码及对象产物，不执行生成的 AArch64 机器码。
//! 真实客体调用由独立 QEMU 门禁交付执行证据。
//!
//! ## 独立编译证据
//!
//! 每项声明自己需要的 LLVM 工具；缺工具记录 unavailable，工具故障记录 failed。
//! 实际编译与对照断言完成后才记录 compiled，必需编译门禁不能以外层成功替代证据。
//! 产物落 `target/tmp/arm64-oracle/`（仓库规矩：跑出来的东西不进工作区）。

use std::path::{Path, PathBuf};

#[path = "oracle/toolchain.rs"]
mod toolchain;
use toolchain::{run, with_tools};

/// oracle 目录：`<workspace>/target/tmp/arm64-oracle`。
fn oracle_dir() -> PathBuf {
    let root = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("..")
        .join("..")
        .join("..");
    let dir = root.join("target").join("tmp").join("arm64-oracle");
    std::fs::create_dir_all(&dir).expect("创建 oracle 目录");
    dir
}

/// 用 clang 汇编一段 A64 文本，返回 `.text` 的字节（经 `llvm-objcopy -O binary`）。
fn clang_text_bytes(dir: &Path, tag: &str, lines: &[&str]) -> Vec<u8> {
    let src = dir.join(format!("{tag}.s"));
    let obj = dir.join(format!("{tag}.o"));
    let bin = dir.join(format!("{tag}.bin"));
    let mut text = String::from(".text\n");
    for l in lines {
        text.push_str(l);
        text.push('\n');
    }
    std::fs::write(&src, text).expect("写 oracle 汇编输入");
    run(
        "clang",
        &[
            "--target=aarch64-unknown-linux-gnu",
            "-c",
            "-x",
            "assembler",
            src.to_str().expect("oracle 输入路径"),
            "-o",
            obj.to_str().expect("oracle 对象路径"),
        ],
        dir,
    );
    run(
        "llvm-objcopy",
        &[
            "-O",
            "binary",
            "--only-section=.text",
            obj.to_str().expect("oracle 对象路径"),
            bin.to_str().expect("oracle 字节路径"),
        ],
        dir,
    );
    std::fs::read(&bin).expect("读 oracle .text 字节")
}

/// 我们这边的编码：逐条 `assemble` + `encode` 后拼接。
fn our_encoding(lines: &[&str]) -> Vec<u8> {
    use forge_codegen::arm64::{assemble, encode};
    let mut out = Vec::new();
    for l in lines {
        let inst = assemble(l).unwrap_or_else(|e| panic!("assemble `{l}`: {e}"));
        let bytes = encode(&inst).unwrap_or_else(|e| panic!("encode `{l}`: {e}"));
        out.extend(bytes);
    }
    out
}

/// 比较真实 GNU 依赖使用的 A64 汇编，与 LLVM 汇编器独立对拍。这里只验证编码，
/// 不把可选指令在 LLVM 上可汇编误当成宿主能执行，更不把结果当作时序证明。
#[test]
fn a64_dit_barriers_and_neon_narrow_match_clang() {
    with_tools(
        "a64_dit_barriers_and_neon_narrow_match_clang",
        &["clang", "llvm-objcopy"],
        || {
            use forge_codegen::arm64::{assemble, decode, disassemble, encode};
            use forge_isa_runtime::machine::inst::MachineInst;
            let mut lines = Vec::<String>::new();
            for line in [
                "mrs x19, dit",
                "mrs xzr, dit",
                "msr dit, x20",
                "msr dit, xzr",
                "sb",
                "isb sy",
                "isb",
            ] {
                lines.push(line.into());
            }
            for i in 0..=15 {
                lines.push(format!("msr dit, #{i}"));
            }
            for domain in [
                "oshld", "oshst", "osh", "nshld", "nshst", "nsh", "ishld", "ishst", "ish", "ld",
                "st", "sy",
            ] {
                lines.push(format!("dsb {domain}"));
            }
            for arr in ["8b", "16b", "4h", "8h", "2s", "4s", "2d"] {
                lines.push(format!("cmeq v29.{arr}, v17.{arr}, v3.{arr}"));
            }
            for (dst, src, limit) in [("8b", "8h", 8), ("4h", "4s", 16), ("2s", "2d", 32)] {
                for shift in 1..=limit {
                    lines.push(format!("shrn v3.{dst}, v31.{src}, #{shift}"));
                }
                for bad in [-1, 0, limit + 1] {
                    let line = format!("shrn v3.{dst}, v31.{src}, #{bad}");
                    assert!(
                        assemble(&line).and_then(|inst| encode(&inst)).is_err(),
                        "{line}"
                    );
                }
            }
            for line in [
                "cmeq v29.8b, v17.16b, v3.8b",
                "cmeq v0.1d, v1.1d, v2.1d",
                "shrn v0.8b, v1.4s, #4",
                "msr dit, #16",
                "mrs sp, dit",
                "msr dit, sp",
            ] {
                assert!(
                    assemble(line).and_then(|inst| encode(&inst)).is_err(),
                    "{line}"
                );
            }
            // 只有独立汇编器的输入带 .arch；Forge 必须从每条指令保留自己的 requires。
            let mut reference = vec![".arch armv8.5-a"];
            reference.extend(lines.iter().map(String::as_str));
            let bytes = clang_text_bytes(&oracle_dir(), "dit-barriers-neon-narrow", &reference);
            assert_eq!(bytes.len(), 4 * lines.len());
            for (line, expected) in lines.iter().zip(bytes.as_chunks::<4>().0) {
                let expected = &expected[..];
                let inst = assemble(line).unwrap_or_else(|e| panic!("{line}: {e}"));
                let features: &[&str] = if line.starts_with("msr ") || line.starts_with("mrs ") {
                    &["dit"]
                } else if line == "sb" {
                    &["sb"]
                } else {
                    &[]
                };
                assert_eq!(inst.required_features(), features, "{line}");
                assert_eq!(encode(&inst).unwrap(), expected, "{line}");
                let (decoded, n) = decode(expected).unwrap_or_else(|| panic!("decode {line}"));
                assert_eq!(n, 4);
                let printed = disassemble(&decoded);
                assert_eq!(our_encoding(&[&printed]), expected, "{line} -> {printed}");
            }
        },
    );
}

/// **编码 oracle**：覆盖后端会发射的 A64 家族（ALU 立即数/寄存器、乘除、移位、
/// 访存、MOVZ/MOVK、分支寄存/返回、NOP）。
#[test]
fn a64_encoding_table_matches_clang_oracle() {
    with_tools(
        "a64_encoding_table_matches_clang_oracle",
        &["clang", "llvm-objcopy"],
        || {
            use forge_codegen::arm64::assemble;
            // 先剔除本谱不接受的写法（失败点归"表写错"，不是对照失败）。
            let table: &[&str] = &[
                "mov sp, x29",
                "mov x29, sp",
                "mov sp, sp",
                "mov wsp, w29",
                "mov w29, wsp",
                "mov wsp, wsp",
                "mov xzr, x1",
                "mov x1, xzr",
                "add sp, sp, #16",
                "adds xzr, sp, #16",
                "add x0, xzr, x1",
                "add sp, sp, w1, uxtw #0",
                "add wsp, wsp, w1, uxtw #0",
                "and sp, xzr, #255",
                "ldr xzr, [sp, #8]",
                "str wzr, [sp, #4]",
                "stp xzr, xzr, [sp, #-16]!",
                "csel w0, w1, wzr, eq",
                "add x0, x0, #42",
                "add w1, w2, #7",
                "sub x3, x4, #16",
                "subs x5, x6, x7, lsl #0",
                "add x8, x9, x10, lsl #3",
                "sub w11, w12, w13, lsl #2",
                "add x14, x15, x16, lsl #0",
                "sub x17, x18, x19, lsl #0",
                "mul x0, x1, x2",
                "sdiv x3, x4, x5",
                "udiv x6, x7, x8",
                "lslv x0, x1, x2",
                "lsrv x3, x4, x5",
                "asrv x6, x7, x8",
                "lslv w9, w10, w11",
                "lsrv w12, w13, w14",
                "asrv w15, w16, w17",
                "fadd d0, d0, d1",
                "fsub s2, s3, s4",
                "fmul d5, d6, d7",
                "fdiv s8, s9, s10",
                "fmax d11, d12, d13",
                "fmin s14, s15, s16",
                "fcmp d0, d1",
                "fneg d5, d6",
                "fabs s7, s8",
                "fsqrt s0, s1",
                "fsqrt d31, d30",
                "fcvt d9, s10",
                "fcvt s11, d12",
                "scvtf s13, w14",
                "ucvtf d15, x16",
                "fmadd s0, s1, s2, s3",
                "fmadd d4, d5, d6, d7",
                "frintp s8, s9",
                "frintp d10, d11",
                "frintm s12, s13",
                "frintm d14, d15",
                "fmov x0, d1",
                "fmov d2, x3",
                "fmov w4, s5",
                "fmov s6, w7",
                "fcvtzs w17, s18",
                "fcvtzu x19, d20",
                "movz x9, #0x1234",
                "movk x10, #0xabcd, lsl #16",
                "mov x11, x12",
                "ldr x13, [x14, #8]",
                "str x15, [x16, #8]",
                "ldur x17, [x18, #-8]",
                "stur x19, [x20, #-8]",
                "ldr w21, [x22, #4]",
                "str w23, [x24, #4]",
                "br x25",
                "blr x26",
                "ret x30",
                "nop",
            ];
            // 表里的每条都必须能被本谱汇编器接受（否则是表写错，明确红）。
            for l in table {
                if let Err(e) = assemble(l) {
                    panic!("oracle 表里的 `{l}` 不被本谱汇编器接受：{e}");
                }
            }
            let dir = oracle_dir();
            let clang_bytes = clang_text_bytes(&dir, "encoding_table", table);
            let ours = our_encoding(table);
            // 逐条定位差异：整段相等固然好，失败时要指出**哪一条**。
            let mut off = 0usize;
            for l in table {
                let n = forge_codegen::arm64::encode(&assemble(l).expect("表已校验"))
                    .expect("encode")
                    .len();
                let a = &ours[off..off + n];
                let b = &clang_bytes[off..off + n];
                assert_eq!(
                    a,
                    b,
                    "编码与 clang oracle 不一致：`{l}`\n  ours  = {a:02x?}\n  clang = {b:02x?}\n  dir={}",
                    dir.display()
                );
                off += n;
            }
            assert_eq!(
                ours.len(),
                clang_bytes.len(),
                "总字节数不一致（表/伪指令展开？）"
            );
        },
    );
}

/// **NEON 编码 oracle**（v27 KD-05）：新增的 V128 NEON 指令逐条与本机 clang 对拍。
///
/// 表里的文本就是 **clang/GAS 语法**（`add.16b v0, v0, v0`、`umov x0, v0.d[0]`、
/// `mov v0.s[0], w0`）——这批新指令的槽一律是 D 视图 `fpr`（`[reg.fpr64]` 的规范名
/// 就是 `V0..V31`），所以同一行文本既喂本谱汇编器也喂 clang，比较的是**字节**：
/// 任何一个 match/opcode 字段写错，这里立刻红。
///
/// 覆盖：整数加/减/乘（.16b/.8h/.2d）、位运算（and/orr/eor.16b）、Q 搬运、
/// lane 提取（umov w/x）、lane 插入（INS general）、splat（DUP element/general）。
#[test]
fn a64_neon_encoding_matches_clang_oracle() {
    with_tools(
        "a64_neon_encoding_matches_clang_oracle",
        &["clang", "llvm-objcopy"],
        || {
            use forge_codegen::arm64::assemble;
            // 期望字（all-zero 寄存器形态）写在每行上方注释。
            let table: &[&str] = &[
                // add.16b = 0x4E208400 / add.8h = 0x4E608400 / add.2d = 0x4EE08400
                "add.16b v0, v0, v0",
                "add.8h v0, v0, v0",
                "add.2d v0, v0, v0",
                // sub.16b = 0x6E208400 / sub.8h = 0x6E608400 / sub.2d = 0x6EE08400
                "sub.16b v0, v0, v0",
                "sub.8h v0, v0, v0",
                "sub.2d v0, v0, v0",
                // mul.16b = 0x4E209C00 / mul.8h = 0x4E609C00（无 64 位 lane 整数乘）
                "mul.16b v0, v0, v0",
                "mul.8h v0, v0, v0",
                // and.16b = 0x4E201C00 / orr.16b = 0x4EA01C00 / eor.16b = 0x6E201C00
                "and.16b v0, v0, v0",
                "orr.16b v0, v0, v0",
                "eor.16b v0, v0, v0",
                // Q 搬运（Vbitcast / Vinsert 的整向量拷贝）= 0x4EA11C20（rd=0,rn=1,rm=1）
                "orr v0.16b, v1.16b, v1.16b",
                // lane 提取（umov w/x，随后由 fmov 进标量 FPR）：
                // umov w0,v0.s[0..3] = 0x0E043C00/0x0E0C3C00/0x0E143C00/0x0E1C3C00
                "umov w0, v0.s[0]",
                "umov w0, v0.s[1]",
                "umov w0, v0.s[2]",
                "umov w0, v0.s[3]",
                // umov x0,v0.d[0..1] = 0x4E083C00/0x4E183C00
                "umov x0, v0.d[0]",
                "umov x0, v0.d[1]",
                // 标量 FPR ↔ GPR（M6-102；这里钉 NEON 浮点 lane 路径用到的四条）：
                // fmov s0,w0 = 0x1E270000 / fmov d0,x0 = 0x9E670000 /
                // fmov w0,s0 = 0x1E260000 / fmov x0,d0 = 0x9E660000
                "fmov s0, w0",
                "fmov d0, x0",
                "fmov w0, s0",
                "fmov x0, d0",
                // lane 插入（INS general）：mov v0.s[0..3],w0 =
                // 0x4E041C00/0x4E0C1C00/0x4E141C00/0x4E1C1C00；mov v0.d[0..1],x0 =
                // 0x4E081C00/0x4E181C00
                "mov v0.s[0], w0",
                "mov v0.s[1], w0",
                "mov v0.s[2], w0",
                "mov v0.s[3], w0",
                "mov v0.d[0], x0",
                "mov v0.d[1], x0",
                // splat：DUP (general) = dup v0.4s,w0 0x4E040C00 / dup v0.2d,x0 0x4E080C00
                // （浮点 splat 由 `fmov w/x, s/d` + DUP (general) 两步构成，两条都在本表里）
                "dup.4s v0, w0",
                "dup.2d v0, x0",
            ];
            // 先确认本谱都收（失败点归"模板/表写错"，不是对照失败）。
            for l in table {
                if let Err(e) = assemble(l) {
                    panic!("neon oracle 表里的 `{l}` 不被本谱汇编器接受：{e}");
                }
            }
            let dir = oracle_dir();
            let clang_bytes = clang_text_bytes(&dir, "neon_encoding_table", table);
            let ours = our_encoding(table);
            let mut off = 0usize;
            for l in table {
                let n = forge_codegen::arm64::encode(&assemble(l).expect("表已校验"))
                    .expect("encode")
                    .len();
                let a = &ours[off..off + n];
                let b = &clang_bytes[off..off + n];
                let word = u32::from_le_bytes([a[0], a[1], a[2], a[3]]);
                assert_eq!(
                    a,
                    b,
                    "NEON 编码与 clang oracle 不一致：`{l}`（ours={word:#010x}）\n  ours  = {a:02x?}\n  clang = {b:02x?}\n  dir={}",
                    dir.display()
                );
                off += n;
            }
            assert_eq!(ours.len(), clang_bytes.len(), "总字节数不一致");
        },
    );
}

/// **Vconst 材料化的整段字节 oracle**（v27 KD-05）：把 `[[lower.Vconst]]` 生成的
/// 那 10 条指令文本同时交给本谱汇编器与本机 clang，**逐字节**比对。
///
/// 10 条 = 低半 4 片 + `fmov d` + 高半 4 片 + `INS d[1]`。两组常量：
/// ① `[1.0f32, 2.0, 3.0, 4.0]`（lo = 0x40000000_3F800000、hi = 0x40800000_40400000）；
/// ② 四片各不相同的 0x12345678_9ABCDEF0 / 0xFEDCBA98_76543210（分片错位会在②暴露）。
/// 期望字（x0/v0 形态）都写在各自的数组里。
#[test]
fn a64_neon_vconst_materialization_matches_clang_oracle() {
    with_tools(
        "a64_neon_vconst_materialization_matches_clang_oracle",
        &["clang", "llvm-objcopy"],
        || {
            use forge_codegen::arm64::assemble;
            let dir = oracle_dir();
            let groups: &[(&[&str], [u32; 10])] = &[
                (
                    &[
                        "movz x0, #0x4000, lsl #48",
                        "movk x0, #0x0000, lsl #32",
                        "movk x0, #0x3f80, lsl #16",
                        "movk x0, #0x0000",
                        "fmov d0, x0",
                        "movz x0, #0x4080, lsl #48",
                        "movk x0, #0x0000, lsl #32",
                        "movk x0, #0x4040, lsl #16",
                        "movk x0, #0x0000",
                        "mov v0.d[1], x0",
                    ],
                    [
                        0xD2E8_0000,
                        0xF2C0_0000,
                        0xF2A7_F000,
                        0xF280_0000,
                        0x9E67_0000,
                        0xD2E8_1000,
                        0xF2C0_0000,
                        0xF2A8_0800,
                        0xF280_0000,
                        0x4E18_1C00,
                    ],
                ),
                (
                    &[
                        "movz x0, #0x1234, lsl #48",
                        "movk x0, #0x5678, lsl #32",
                        "movk x0, #0x9abc, lsl #16",
                        "movk x0, #0xdef0",
                        "fmov d0, x0",
                        "movz x0, #0xfedc, lsl #48",
                        "movk x0, #0xba98, lsl #32",
                        "movk x0, #0x7654, lsl #16",
                        "movk x0, #0x3210",
                        "mov v0.d[1], x0",
                    ],
                    [
                        0xD2E2_4680,
                        0xF2CA_CF00,
                        0xF2B3_5780,
                        0xF29B_DE00,
                        0x9E67_0000,
                        0xD2FF_DB80,
                        0xF2D7_5300,
                        0xF2AE_CA80,
                        0xF286_4200,
                        0x4E18_1C00,
                    ],
                ),
            ];
            for (g, (table, want)) in groups.iter().enumerate() {
                for l in *table {
                    if let Err(e) = assemble(l) {
                        panic!("vconst 材料化序列 #{g} 里的 `{l}` 不被本谱汇编器接受：{e}");
                    }
                }
                let tag = format!("neon_vconst_table{g}");
                let clang_bytes = clang_text_bytes(&dir, &tag, table);
                let ours = our_encoding(table);
                for (i, l) in table.iter().enumerate() {
                    let a = &ours[i * 4..i * 4 + 4];
                    let b = &clang_bytes[i * 4..i * 4 + 4];
                    assert_eq!(
                        a, b,
                        "vconst 材料化 #{g} 第 {i} 条与 clang oracle 不一致：`{l}`\n  ours  = {a:02x?}\n  clang = {b:02x?}"
                    );
                    assert_eq!(
                        u32::from_le_bytes([a[0], a[1], a[2], a[3]]),
                        want[i],
                        "vconst 材料化 #{g} 第 {i} 条（`{l}`）编码与文档期望字不符"
                    );
                }
                assert_eq!(ours.len(), clang_bytes.len(), "总字节数不一致");
            }
        },
    );
}

/// **对象级 oracle**：编译一个 arm64 函数 → 写真实 ELF 对象 → LLVM 工具核对。
#[test]
fn a64_object_matches_compiled_bytes_and_clang_toolchain() {
    with_tools(
        "a64_object_matches_compiled_bytes_and_clang_toolchain",
        &["clang", "llvm-objcopy", "llvm-objdump", "llvm-readobj"],
        || {
            use forge_codegen::CompileSession;
            use forge_ir::{FunctionBuilder, FunctionSignature, TypeContext, TypeId};

            // 一个带序言、尾声和算术的函数；此对象参照不验证调用执行。
            let sig =
                FunctionSignature::new(&[(TypeId::I64, "a"), (TypeId::I64, "b")], &[TypeId::I64]);
            let mut b = FunctionBuilder::new("a64_oracle_add", TypeContext::new(), sig);
            let (entry, ps) = b.create_block_with_params(&[(TypeId::I64, "a"), (TypeId::I64, "b")]);
            b.switch_to_block(entry);
            let v = b.iadd(ps[0], ps[1]);
            b.ret(&[v]);
            let func = b.finish().expect("build");
            let config = forge_object::TargetConfig::new(
                forge_object::target::BinaryFormat::Elf,
                forge_object::target::Architecture::Aarch64,
                forge_object::target::Endianness::Little,
            )
            .expect("aarch64 ELF target");
            let cf = CompileSession::new(forge_codegen::arm64::TargetMachine::new())
                .with_options(
                    forge_codegen::CompileOptions::off()
                        .with_object_target(Some(std::sync::Arc::new(config.clone()))),
                )
                .compile(&func)
                .expect("arm64 compile")
                .function;
            assert!(!cf.code.is_empty(), "arm64 函数应有机器码");

            // 写 ELF64/AArch64 对象。
            let dir = oracle_dir();
            let obj_path = dir.join("a64_oracle_add.o");
            {
                let mut writer = forge_object::ObjectWriter::new(&config).expect("writer");
                writer
                    .add_function("a64_oracle_add", &cf)
                    .expect("add function");
                std::fs::write(&obj_path, writer.write_to_vec().expect("write")).expect("写对象");
            }

            // ① 对象里的 .text 必须与编译结果**逐字节相同**（对象层不丢/不改字节）。
            let bin = dir.join("a64_oracle_add.text");
            run(
                "llvm-objcopy",
                &[
                    "-O",
                    "binary",
                    "--only-section=.text",
                    obj_path.to_str().unwrap(),
                    bin.to_str().unwrap(),
                ],
                &dir,
            );
            let text = std::fs::read(&bin).expect("读 .text");
            assert_eq!(
                text, cf.code,
                "对象 .text 与编译结果不一致（对象层改写了函数字节）"
            );

            // ② ELF 头：AArch64 + REL（不是 COFF/别的机器）。
            let out = run(
                "llvm-readobj",
                &["--file-headers", obj_path.to_str().unwrap()],
                &dir,
            );
            let headers = String::from_utf8_lossy(&out.stdout);
            assert!(
                headers.contains("elf64-littleaarch64")
                    || headers.to_lowercase().contains("arch: aarch64"),
                "ELF 头应是 AArch64 小端 ELF64：\n{headers}"
            );

            // ③ 反汇编可读：函数入口有反汇编、且以 ret 收尾（对象层的 .text 能被独立工具解码）。
            let out = run(
                "llvm-objdump",
                &["-d", "--no-show-raw-insn", obj_path.to_str().unwrap()],
                &dir,
            );
            let dis = String::from_utf8_lossy(&out.stdout);
            assert!(
                dis.contains("<a64_oracle_add>:") && dis.contains("ret"),
                "反汇编应含函数条目与 ret：\n{dis}"
            );
        },
    );
}
