//! riscv64 — TargetMachine 接入验证（B2 第一部分：编译链路）。
//!
//! IR（FunctionBuilder）→ lowering → regalloc → frame → encode 全链路，
//! 不执行（执行经 QEMU，见 forge-tests 的 riscv64 runner）。
//! 验证：整数运算/常量/加载存储/帧序言的机器码生成 + decode 回环契约。

use forge_codegen::{CompileSession, TargetMachine};
use forge_ir::{FunctionBuilder, FunctionSignature, TypeContext, TypeId};

/// 编译 `fn name(a, b) -> ret`（i64 参数）为机器码。
fn compile_binop_artifact(
    name: &str,
    build: impl FnOnce(&mut FunctionBuilder, &[forge_ir::Value]) -> forge_ir::Value,
) -> forge_codegen::CompiledArtifact {
    let sig = FunctionSignature::new(&[(TypeId::I64, "a"), (TypeId::I64, "b")], &[TypeId::I64]);
    let mut b = FunctionBuilder::new(name, TypeContext::new(), sig);
    let (entry, params) = b.create_block_with_params(&[(TypeId::I64, "a"), (TypeId::I64, "b")]);
    b.switch_to_block(entry);
    let v = build(&mut b, &params);
    b.ret(&[v]);
    let func = b.finish().expect("build");
    let compiler = CompileSession::new(forge_codegen::riscv64::TargetMachine::new());
    compiler.compile(&func).expect("compile")
}

fn compile_binop(
    name: &str,
    build: impl FnOnce(&mut FunctionBuilder, &[forge_ir::Value]) -> forge_ir::Value,
) -> forge_codegen::CompiledFunction {
    compile_binop_artifact(name, build).function
}

/// 编译无参常量函数 `fn name() -> i64`。
fn compile_const(name: &str, v: i64) -> forge_codegen::CompiledFunction {
    let sig = FunctionSignature::new(&[], &[TypeId::I64]);
    let mut b = FunctionBuilder::new(name, TypeContext::new(), sig);
    b.create_block_here();
    let c = b.constant(v);
    b.ret(&[c]);
    let func = b.finish().expect("build");
    let compiler = CompileSession::new(forge_codegen::riscv64::TargetMachine::new());
    compiler.compile(&func).expect("compile").function
}

/// 32 位指令字查找：全字节中某 4 字节 == 给定小端字。
fn find_word(code: &[u8], w: u32) -> bool {
    code.windows(4)
        .any(|c| u32::from_le_bytes([c[0], c[1], c[2], c[3]]) == w)
}

/// 查找含指定 opcode（低 7 位）的指令字。
fn find_opcode(code: &[u8], opcode: u32) -> bool {
    code.windows(4)
        .any(|c| u32::from_le_bytes([c[0], c[1], c[2], c[3]]) & 0x7F == opcode)
}

#[test]
fn tm_compile_add() {
    // add a, b → ADD（opcode 0x33, funct3=0, funct7=0；指令字低 7 位 = 0x33）
    let artifact = compile_binop_artifact("add", |b, p| b.iadd(p[0], p[1]));
    let plan = &artifact.signature.original_entry_plan;
    let machine = forge_codegen::riscv64::TargetMachine::new();
    // 这个函数没有局部槽、溢出或调用区；帧须容纳实际 ABI 保存义务和固定保存区。
    let saved_bytes: u32 = plan
        .callee_saved
        .regs
        .iter()
        .map(|reg| u32::from(reg.class.bytes()))
        .sum();
    let fixed_bytes: u32 = machine
        .frame_lowering()
        .fixed_saved_registers()
        .iter()
        .map(|reg| u32::from(reg.class.bytes()))
        .sum();
    let frame_bytes = (saved_bytes + fixed_bytes).next_multiple_of(plan.stack.align);
    let cf = artifact.function;
    eprintln!("add code ({} bytes): {:02x?}", cf.code.len(), cf.code);
    assert!(!cf.code.is_empty());
    // 不固定旧的 112 字节：新增浮点保存义务也须参与帧大小与对齐。
    let first = u32::from_le_bytes(cf.code[..4].try_into().unwrap());
    assert_eq!(first & 0x000f_ffff, 0x0001_0113, "prologue must adjust SP");
    assert_eq!(
        i64::from((first as i32) >> 20),
        -i64::from(frame_bytes),
        "prologue must cover the complete save plan"
    );
    // **整表保存**（v21 W9 选项 A）：序言按 plan 的**整张表**推/存 callee-saved
    //（不再"只存实际分配到的"）——帧基准（plan）与运行时保存数因此同源，
    //`emission` 的 `cs_skipped` 补偿随之消失。lp64d 的主表 = ra/fp 之外的 11 个 s 系，
    // 加上 ra/fp 共 **13** 个 SD/LD（与全量时代一致）。
    let sd_count = cf
        .code
        .windows(4)
        .filter(|c| u32::from_le_bytes([c[0], c[1], c[2], c[3]]) & 0x7F == 0x23)
        .count();
    assert!(
        sd_count >= 13,
        "整表保存：SD 至少 13 条（2 个 8 字节的 ra/fp 保存 + 11 个 s 系；实际 {sd_count}）: {:02x?}",
        cf.code
    );
    // ADD 指令（opcode 0x33）应存在
    assert!(
        find_opcode(&cf.code, 0x33),
        "应含 ADD opcode 0x33: {:02x?}",
        cf.code
    );
    // epilogue: ret = jalr x0, 0(x1) = 0x0000_8067（小端 67 80 00 00）
    assert!(
        find_word(&cf.code, 0x0000_8067),
        "应含 RET (0x8067): {:02x?}",
        cf.code
    );
}

#[test]
fn tm_compile_addw_width_dispatch() {
    // i32 add → ADDW（opcode 0x3B）；i64 add → ADD（opcode 0x33）
    let sig = FunctionSignature::new(&[(TypeId::I32, "a"), (TypeId::I32, "b")], &[TypeId::I32]);
    let mut b = FunctionBuilder::new("addw", TypeContext::new(), sig);
    let (entry, params) = b.create_block_with_params(&[(TypeId::I32, "a"), (TypeId::I32, "b")]);
    b.switch_to_block(entry);
    let v = b.iadd(params[0], params[1]);
    b.ret(&[v]);
    let func = b.finish().expect("build");
    let compiler = CompileSession::new(forge_codegen::riscv64::TargetMachine::new());
    let cf = compiler.compile(&func).expect("compile addw").function;
    assert!(
        find_opcode(&cf.code, 0x3B),
        "i32 Iadd 应选 ADDW (opcode 0x3B): {:02x?}",
        cf.code
    );
    // i64 对比：ADD opcode 0x33
    let cf64 = compile_binop("add64", |b, p| b.iadd(p[0], p[1]));
    assert!(
        find_opcode(&cf64.code, 0x33),
        "i64 Iadd 应选 ADD (0x33): {:02x?}",
        cf64.code
    );
}

#[test]
fn tm_compile_const_lui_addi() {
    // 常量 42 → lui hi20(0) + addi lo12(42)；42 在 addi 范围内
    let cf = compile_const("c42", 42);
    eprintln!("const42 code ({} bytes): {:02x?}", cf.code.len(), cf.code);
    assert!(
        find_opcode(&cf.code, 0x37),
        "应含 LUI (opcode 0x37): {:02x?}",
        cf.code
    );
    assert!(
        find_opcode(&cf.code, 0x13),
        "应含 ADDI (opcode 0x13): {:02x?}",
        cf.code
    );
    // 大常量：0x12345678 → lui 0x12345 + addi 0x678（低 12 位 < 0x800 无需修正）
    let cfb = compile_const("big", 0x1234_5678);
    assert!(
        find_opcode(&cfb.code, 0x37),
        "big: 应含 LUI: {:02x?}",
        cfb.code
    );
    // 负常量 -1：lui 0xFFFFF + addi -1（低 12 位 0xFFF >= 0x800 → 修正为 -1）
    let cfn = compile_const("neg", -1);
    assert!(
        find_opcode(&cfn.code, 0x37),
        "neg: 应含 LUI: {:02x?}",
        cfn.code
    );
}

#[test]
fn tm_decode_roundtrip() {
    use forge_codegen::riscv64::{decode, encode};
    // 对编译产物逐 4 字节 decode，decode(encode(x)) == x（硬契约）
    for (name, cf) in [
        ("add", compile_binop("add", |b, p| b.iadd(p[0], p[1]))),
        ("const42", compile_const("c42", 42)),
        ("constbig", compile_const("big", 0x1234_5678)),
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
        assert!(roundtripped >= 3, "{name}: 至少 3 条指令可回环");
    }
}

/// **lp64d 变参的"被调方一侧"编译路径**（v20 V6）：`va_start`（物化 `va_list` 对象）+ 两次
/// `va_arg(i64)` 由**管线按约定数据**展开成显式 IR，再走 RISC-V 的降级与编码。
///
/// 形状（`area` 单指针 + 保存区）/逐字段初值/取值 IR 全在约定数据里，
/// 这里验证被调方走完 lowering → regalloc → frame → encode；调用侧栈参数
/// 已统一为普通 Store，跨架构执行另由 QEMU 矩阵覆盖。
#[test]
fn tm_compiles_riscv_varargs_callee_side() {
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
    let compiler = CompileSession::new(forge_codegen::riscv64::TargetMachine::new());
    let cf = compiler
        .compile(&func)
        .expect("lp64d 的被调方变参必须编得出（形状/初值/取值 IR 全在数据里）");
    let cf = cf.function;
    assert!(!cf.code.is_empty(), "应产出机器码");
    // 序言 `addi sp, sp, -N`（opcode 0x13、rd = rn = sp = X2）：帧里要装下 `va_list` 对象与
    // 保存区（8×8 GP + 8×8 FP = 128）——编得出来但帧太小说明数据没走到发射侧。
    let frame = cf
        .code
        .windows(4)
        .find_map(|c| {
            let w = u32::from_le_bytes([c[0], c[1], c[2], c[3]]);
            let rd = (w >> 7) & 0x1F;
            let rn = (w >> 15) & 0x1F;
            let is_addi_sp = (w & 0x7F) == 0x13 && rd == 2 && rn == 2;
            is_addi_sp.then_some(((w as i32) >> 20) as i64)
        })
        .unwrap_or_else(|| panic!("应有序言 addi sp, sp, -N：{:02x?}", cf.code));
    assert!(
        frame <= -128,
        "帧要装下保存区（128 字节）与 va_list 对象（实测 sp += {frame}）"
    );
}
