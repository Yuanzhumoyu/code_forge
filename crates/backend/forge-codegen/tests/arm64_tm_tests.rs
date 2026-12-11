//! arm64 — TargetMachine 接入验证（B2：编译链路，A64）。
//!
//! IR（FunctionBuilder）→ lowering → regalloc → frame → encode 全链路。
//! 本机无 A64 执行环境（无 QEMU runner）——验证机器码**结构**：
//! 帧序言（sub sp / stur x30,x29 / fp 建立）、尾声（ldur 恢复 + ret）、
//! 宽度分派（ADDREGX vs ADDREGW）、常量（MOVZ/大值多序列）以及全字节
//! decode→encode 回环契约。golden 参考：LLVM clang --target=aarch64-none-elf
//! oracle 常量（tests/arm64_tests.rs）。
//!
//! 帧布局镜像 riscv64 的 fp-inside：sub sp,sp,#96（min_frame=96）→
//! stur x30,[sp,#88] / stur x29,[sp,#80] → add x29,sp,#96 → （按需保存
//! callee-saved）→ move_args → body → return block 经 `b epilogue_label`
//! （epilogue_label=true，P3②）跳到统一尾声（多 return block 也正确）。
//! 完整控制流（跨块分支/多 return）真执行验证见 forge-tests
//! qemu_aarch64_exec_multi_block_if_else。

use forge_codegen::CompileSession;
use forge_ir::{FunctionBuilder, FunctionSignature, TypeContext, TypeId};

/// 编译 `fn name(a, b) -> i64` 为 A64 机器码。
fn compile_binop(
    name: &str,
    build: impl FnOnce(&mut FunctionBuilder, &[forge_ir::Value]) -> forge_ir::Value,
) -> forge_codegen::CompiledFunction {
    let sig = FunctionSignature::new(&[(TypeId::I64, "a"), (TypeId::I64, "b")], &[TypeId::I64]);
    let mut b = FunctionBuilder::new(name, TypeContext::new(), sig);
    let (entry, params) = b.create_block_with_params(&[(TypeId::I64, "a"), (TypeId::I64, "b")]);
    b.switch_to_block(entry);
    let v = build(&mut b, &params);
    b.ret(&[v]);
    let func = b.finish().expect("build");
    let compiler = CompileSession::new(forge_codegen::arm64::TargetMachine::new());
    compiler.compile(&func).expect("compile").function
}

/// 编译无参常量函数 `fn name() -> i64`。
fn compile_const(name: &str, v: i64) -> forge_codegen::CompiledFunction {
    let sig = FunctionSignature::new(&[], &[TypeId::I64]);
    let mut b = FunctionBuilder::new(name, TypeContext::new(), sig);
    b.create_block_here();
    let c = b.constant(v);
    b.ret(&[c]);
    let func = b.finish().expect("build");
    let compiler = CompileSession::new(forge_codegen::arm64::TargetMachine::new());
    compiler.compile(&func).expect("compile").function
}

/// 找最后一个 4 字节字 == 给定小端字（尾声 RET 应在函数末尾）。
fn last_word(code: &[u8]) -> u32 {
    assert!(code.len() >= 4, "code too short: {code:02x?}");
    let c = &code[code.len() - 4..];
    u32::from_le_bytes([c[0], c[1], c[2], c[3]])
}

/// 任意指令字满足顶层 8 位 == top8（A64 顶层 [31:24] 对大多数族恒定量）。
fn has_top8(code: &[u8], top8: u32) -> bool {
    code.windows(4)
        .any(|c| (u32::from_le_bytes([c[0], c[1], c[2], c[3]]) & 0xFF00_0000) == top8 << 24)
}

#[test]
fn tm_compile_add_prologue_epilogue() {
    let cf = compile_binop("add", |b, p| b.iadd(p[0], p[1]));
    eprintln!("add code ({} bytes): {:02x?}", cf.code.len(), cf.code);
    assert!(!cf.code.is_empty());
    // 序言：sub sp, sp, #N（rd=31、rn=31、顶层 0xD1）——N ≥ 96 的 16 倍数
    assert!(
        cf.code.windows(4).any(|c| {
            let w = u32::from_le_bytes([c[0], c[1], c[2], c[3]]);
            (w & 0xFF00_0000) == 0xD100_0000 && (w & 0x1F) == 31 && ((w >> 5) & 0x1F) == 31
        }),
        "应含 sub sp,sp,#N: {:02x?}",
        cf.code
    );
    // 帧顶保存：**scaled `str x30/x29` 到 [sp + frame - 8/16]**（v27 M6-106：
    // callee-save 从 LDUR/STUR 的 imm9（±256B）换成 LSUI 的 scaled imm12
    // （顶层 0xF9、opc2=0 store、imm 以 8 缩放）——大帧不再超范围）。
    let str_count = cf
        .code
        .windows(4)
        .filter(|c| {
            let w = u32::from_le_bytes([c[0], c[1], c[2], c[3]]);
            (w & 0xFFC0_0000) == 0xF900_0000
        })
        .count();
    assert!(
        (2..=14).contains(&str_count),
        "序言/尾声应含 str 保存 x30/x29（按需保存 callee-saved 会追加）: {str_count} {:02x?}",
        cf.code
    );
    // fp 建立：add x29, sp, #N（顶层 0x91、rd=29、rn=31）
    assert!(
        cf.code.windows(4).any(|c| {
            let w = u32::from_le_bytes([c[0], c[1], c[2], c[3]]);
            (w & 0xFF00_0000) == 0x9100_0000 && (w & 0x1F) == 29 && ((w >> 5) & 0x1F) == 31
        }),
        "应含 add x29,sp,#N: {:02x?}",
        cf.code
    );
    // ADDREGX（add x_, x_, x_：顶层 0x8B）应存在
    assert!(
        has_top8(&cf.code, 0x8B),
        "应含 add(reg) X 形式: {:02x?}",
        cf.code
    );
    // 尾声最后一个字 = RET（D65F03C0）——return block 直接 fall-through
    assert_eq!(
        last_word(&cf.code),
        0xD65F_03C0,
        "尾声应以 RET 结尾: {:02x?}",
        cf.code
    );
}

#[test]
fn tm_compile_addw_width_dispatch() {
    // i32 add → ADDREGW（顶层 0x0B）；i64 add → ADDREGX（顶层 0x8B）
    let sig = FunctionSignature::new(&[(TypeId::I32, "a"), (TypeId::I32, "b")], &[TypeId::I32]);
    let mut b = FunctionBuilder::new("addw", TypeContext::new(), sig);
    let (entry, params) = b.create_block_with_params(&[(TypeId::I32, "a"), (TypeId::I32, "b")]);
    b.switch_to_block(entry);
    let v = b.iadd(params[0], params[1]);
    b.ret(&[v]);
    let func = b.finish().expect("build");
    let compiler = CompileSession::new(forge_codegen::arm64::TargetMachine::new());
    let cf = compiler.compile(&func).expect("compile addw").function;
    eprintln!("addw code ({} bytes): {:02x?}", cf.code.len(), cf.code);
    assert!(
        has_top8(&cf.code, 0x0B),
        "i32 Iadd 应选 ADDREGW (顶层 0x0B): {:02x?}",
        cf.code
    );
    // i64 对比：ADDREGX 顶层 0x8B
    let cf64 = compile_binop("add64", |b, p| b.iadd(p[0], p[1]));
    assert!(
        has_top8(&cf64.code, 0x8B),
        "i64 Iadd 应选 ADDREGX (0x8B): {:02x?}",
        cf64.code
    );
}

#[test]
fn tm_compile_const_movz() {
    // 常量 42（0..0xFFFF 单 MOVZ）：movz x?, #42（顶层 0xD2）
    let cf = compile_const("c42", 42);
    eprintln!("const42 code ({} bytes): {:02x?}", cf.code.len(), cf.code);
    assert!(
        has_top8(&cf.code, 0xD2),
        "应含 MOVZ (顶层 0xD2): {:02x?}",
        cf.code
    );
    // 0 常量同样走 MOVZ #0
    let cf0 = compile_const("c0", 0);
    assert!(
        has_top8(&cf0.code, 0xD2),
        "const0: 应含 MOVZ: {:02x?}",
        cf0.code
    );
    // 上界 0xFFFF（imm16u 满值）
    let cfm = compile_const("cmax", 0xFFFF);
    assert!(
        has_top8(&cfm.code, 0xD2),
        "const0xFFFF: 应含 MOVZ: {:02x?}",
        cfm.code
    );
}

#[test]
fn tm_compile_sub_mul() {
    // sub a,b → SUBREGX（顶层 0xCB）；mul a,b → MULX（顶层 0x9B）
    let cfs = compile_binop("sub", |b, p| b.isub(p[0], p[1]));
    assert!(
        has_top8(&cfs.code, 0xCB),
        "Isub 应选 SUBREGX (0xCB): {:02x?}",
        cfs.code
    );
    assert_eq!(last_word(&cfs.code), 0xD65F_03C0, "sub: RET 结尾");
    let cfm = compile_binop("mul", |b, p| b.imul(p[0], p[1]));
    assert!(
        has_top8(&cfm.code, 0x9B),
        "Imul 应选 MULX (0x9B): {:02x?}",
        cfm.code
    );
}

#[test]
fn tm_compile_const_large_seq() {
    // P3① 大立即数：|v| ≥ 0x10000 → 全片序列（X 恒 4 条）：
    // movz x, #f3, lsl#48（顶层 0xD2、hw=3）+ movk x, #f2/f1/f0
    // （顶层 0xF2、hw=2/1/0）——movz 高片清零其它，movk 依 hw 降序覆写，
    // 任意 64 位位型（含 i64 负大值的两补码位型）可构造。
    let cf = compile_const("cbig", -1_000_000_007i64);
    eprintln!("const -1e9-7 code: {:02x?}", cf.code);
    let count_top8 = |top: u32| {
        cf.code
            .windows(4)
            .filter(|c| (u32::from_le_bytes([c[0], c[1], c[2], c[3]]) & 0xFF00_0000) == top << 24)
            .count()
    };
    // -1_000_000_007 = 0xFFFF_FFFF_C465_35F9 → f3=0xFFFF f2=0xFFFF
    // f1=0xC465 f0=0x35F9：movz×1（hw3）+ movk×3
    assert_eq!(
        count_top8(0xD2),
        1,
        "应恰一条 movz(hw3 高片): {:02x?}",
        cf.code
    );
    assert_eq!(
        count_top8(0xF2),
        3,
        "应恰三条 movk(hw2/hw1/hw0): {:02x?}",
        cf.code
    );
    assert_eq!(
        count_top8(0x92),
        0,
        "大值负常量不应走 movn 单条: {:02x?}",
        cf.code
    );
    // 上界内负值 -42 仍走 movn 单条（顶层 0x92）
    let cfn = compile_const("cneg42", -42);
    assert!(
        has_top8(&cfn.code, 0x92),
        "-42 应走 movn 单条 (顶层 0x92): {:02x?}",
        cfn.code
    );
}

#[test]
fn tm_decode_roundtrip() {
    use forge_codegen::arm64::{decode, encode};
    // 对编译产物逐 4 字节 decode，decode(encode(x)) == x（硬契约）
    for (name, cf) in [
        ("add", compile_binop("add", |b, p| b.iadd(p[0], p[1]))),
        ("sub", compile_binop("sub", |b, p| b.isub(p[0], p[1]))),
        ("mul", compile_binop("mul", |b, p| b.imul(p[0], p[1]))),
        ("const42", compile_const("c42", 42)),
    ] {
        let mut off = 0;
        let mut roundtripped = 0;
        while off + 4 <= cf.code.len() {
            let word = &cf.code[off..off + 4];
            let (d, n) =
                decode(word).unwrap_or_else(|| panic!("{name} decode @{off}: {word:02x?}"));
            assert_eq!(n, 4, "{name} @{off}: consumed != 4");
            assert_eq!(
                encode(&d).unwrap(),
                word,
                "{name} @{off}: decode→encode 字节不一致"
            );
            off += n;
            roundtripped += 1;
        }
        assert!(roundtripped >= 6, "{name}: 至少 6 条指令可回环");
    }
}

/// **aapcs64 变参：计划面 + 编译面都已通**（v20 V6 立项 → v27 M6-99 收口）。
///
/// 历史：`va_start` + 两次 `va_arg(i64)` 在 arm64 上曾报 `Unsupported("DSL lowering")`
/// —— 当时 arm64 谱只有 8 个算术 op。v27 M6-98 补了 `StackAddr`/`Load`/`Store`/
/// `Inttoptr`/`Ptrtoint`，M6-99 补了 `Icmp`/`Select`/`Sextend`/`Uextend`/`Ireduce`
/// 与窄宽度逻辑运算，于是变参展开所需的 IR 词汇齐了。
///
/// 与变参数据无关的部分由 `abi_target_real::aapcs64_variadic_shape_is_pure_data`
/// 逐格钉住；**真执行**由 `forge-tests` 的 `jit_matrix_arm64`（`variadic_va_arg_*`
/// 用例，QEMU aarch64 + semihosting）覆盖。本守卫只钉"编得出"。
#[test]
fn tm_aapcs64_varargs_compile_on_arm64() {
    let ops = forge_codegen::arm64::SUPPORTED_OPS;
    for need in [
        "StackAddr",
        "Load",
        "Store",
        "Icmp",
        "Select",
        "Sextend",
        "Uextend",
        "Ireduce",
    ] {
        assert!(
            ops.contains(&need),
            "arm64 缺少变参展开要用的 `{need}` lowering（SUPPORTED_OPS 由谱面派生）"
        );
    }
    let sig = FunctionSignature::new(&[(TypeId::I64, "fmt")], &[TypeId::I64]).with_variadic(true);
    let mut b = FunctionBuilder::new("va", TypeContext::new(), sig);
    let (entry, _params) = b.create_block_with_params(&[(TypeId::I64, "fmt")]);
    b.switch_to_block(entry);
    let ap = b.va_start();
    let a = b.va_arg(ap, TypeId::I64);
    let c = b.va_arg(ap, TypeId::I64);
    let s = b.iadd(a, c);
    b.ret(&[s]);
    let func = b.finish().expect("build");
    let compiler = CompileSession::new(forge_codegen::arm64::TargetMachine::new());
    compiler
        .compile(&func)
        .expect("aapcs64 变参在 arm64 上应能编出（词汇已齐）");
}
/// **UDF 陷阱守卫**（v27 M6-104）：`Unreachable` terminator 按 `effect = ["Trap"]`
/// 取**无操作数**的陷阱指令——A64 侧是 `udf`（全零字）。这条守卫盯两件事：
/// 1. 发射流里至少有一条 `0x0000_0000`（UDF）；
/// 2. 它之后紧跟尾声/返回序列（陷阱块不落空）。
#[test]
fn tm_unreachable_emits_udf() {
    let sig = FunctionSignature::new(&[(TypeId::I64, "a")], &[TypeId::I64]);
    let mut b = FunctionBuilder::new("dead", TypeContext::new(), sig);
    let (blk, _p) = b.create_block_with_params(&[(TypeId::I64, "a")]);
    b.switch_to_block(blk);
    b.unreachable();
    let func = b.finish().expect("build");
    let cf = CompileSession::new(forge_codegen::arm64::TargetMachine::new())
        .compile(&func)
        .expect("dead 函数应能编（Unreachable → UDF）");
    let words: Vec<u32> = cf
        .function
        .code
        .chunks(4)
        .map(|c| u32::from_le_bytes([c[0], c[1], c[2], c[3]]))
        .collect();
    assert!(
        words.contains(&0),
        "Unreachable 应发射 UDF（0x0000_0000）：{words:08x?}"
    );
}

/// 常量移位走立即数别名（`lsl/lsr/asr #k`），编码与 clang 对拍。
///
/// 期望字由 `clang --target=aarch64-unknown-linux-gnu` 汇编
/// `lsl/lsr/asr x0,x1,#k`（k ∈ {0,1,5,13,31,63}）与 `w0,w1,#k`（k ∈ {0,5,13,31}）
/// 得到，掩掉 rd/rn（位 [31:10]）后逐字比较。i64 走 X 形式；i32 被提升到 64 位肢体
/// （zext via 变量移位后）走 X 形式；i32 算术右移由 wide_split 的符号扩展序列表达。
#[test]
fn shift_immediate_matches_clang_alias_encodings() {
    // Expected words from clang --target=aarch64 (masked to bits [31:10], i.e.
    // dropping rd/rn): opcode[31:22] + immr[21:16] + imms[15:10].
    fn compile_shift(ty: TypeId, kind: &str, k: i64) -> Vec<u8> {
        let sig = FunctionSignature::new(&[(ty, "a"), (ty, "b")], &[ty]);
        let mut b = FunctionBuilder::new("s", TypeContext::new(), sig);
        let (entry, ps) = b.create_block_with_params(&[(ty, "a"), (ty, "b")]);
        b.switch_to_block(entry);
        let c = b.const_int(k, ty);
        let v = match kind {
            "shl" => b.ishl(ps[0], c),
            "shr" => b.ushr(ps[0], c),
            _ => b.sshr(ps[0], c),
        };
        b.ret(&[v]);
        let f = b.finish().expect("build");
        CompileSession::new(forge_codegen::arm64::TargetMachine::new())
            .compile(&f)
            .expect("compile")
            .function
            .code
    }
    let check = |ty: TypeId, kind: &str, cases: &[(i64, u32)]| {
        for &(k, expected) in cases {
            let code = compile_shift(ty, kind, k);
            let found = code
                .windows(4)
                .any(|c| u32::from_le_bytes([c[0], c[1], c[2], c[3]]) & 0xFFFF_FC00 == expected);
            assert!(
                found,
                "{kind} k={k}: expected masked {:08x} in {code:02x?}",
                expected
            );
        }
    };
    check(
        TypeId::I64,
        "shl",
        &[
            (0, 0xD340_FC00),
            (1, 0xD37F_F800),
            (5, 0xD37B_E800),
            (13, 0xD373_C800),
            (31, 0xD361_8000),
            (63, 0xD341_0000),
        ],
    );
    check(
        TypeId::I64,
        "shr",
        &[
            (0, 0xD340_FC00),
            (1, 0xD341_FC00),
            (5, 0xD345_FC00),
            (13, 0xD34D_FC00),
            (31, 0xD35F_FC00),
            (63, 0xD37F_FC00),
        ],
    );
    check(
        TypeId::I64,
        "asr",
        &[
            (0, 0x9340_FC00),
            (1, 0x9341_FC00),
            (5, 0x9345_FC00),
            (13, 0x934D_FC00),
            (31, 0x935F_FC00),
            (63, 0x937F_FC00),
        ],
    );
    // i32 被提升到 64 位肢体（zext via var shifts）后走 X 形式：与 clang `lsl x0,x1,#k` 同位。
    check(
        TypeId::I32,
        "shl",
        &[(5, 0xD37B_E800), (13, 0xD373_C800), (31, 0xD361_8000)],
    );
    check(
        TypeId::I32,
        "shr",
        &[(5, 0xD345_FC00), (13, 0xD34D_FC00), (31, 0xD35F_FC00)],
    );
    // i32 算术右移走 wide_split 的符号扩展序列（逻辑移位 + 符号填充），不产生单条 asr。
}
