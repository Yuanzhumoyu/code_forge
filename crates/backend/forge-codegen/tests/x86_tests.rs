//! x86-64 验证（迭代 3+：变长语义键）。v11 后端已删除，golden 全部为
//! 硬编码 x86 规范 oracle 字节（谱内寄存器索引，无 v11 的 `16+i` 偏差）。
//!
//! **规范字节已迁进谱内 `[[vectors]]`**（v19 V3b）：`isa/x86.toml` 末尾 102 条，
//! 由生成物 `__spec_tests::spec_vector_*` 执行（`cargo test -p forge-codegen --lib`），
//! 也可单跑 `cargo run -p forge-isa -- test isa/x86.toml`。本文件只留集成/往返/
//! ABI 类断言。
//!
//! - **字节级往返**：`decode(encode(X))` 再 encode 字节一致（含编码撞车的别名
//!   指令，声明序首匹配）——**全指令那份在生成物里**（v19 V3d：谱内派生枚举器 +
//!   `crate::isa_roundtrip_guard`），本文件只留"规范指令 decode 回自身"的小清单。
//! - **assemble/disassemble** 往返（opsize 操作数非文本，默认 64）。

use forge_codegen::x86::{Inst, Reg, assemble, decode, disassemble, encode};
use forge_ir::{PhysReg, RegClass};

#[test]
fn read_modify_write_instructions_keep_the_destination_input() {
    use forge_codegen::{MachineInst, machine::inst::OperandRole};
    let dst = Reg::from_index(0, RegClass::GPR(64));
    let conditions = [
        Inst::SetccRm8 {
            dst,
            cc: forge_ir::IntCC::Eq,
        },
        Inst::SetccF {
            dst,
            cc: forge_ir::FloatCC::Oeq,
        },
        Inst::SetccFlag {
            dst,
            cc: forge_codegen::x86::FlagCC::O,
        },
    ];
    let arithmetic = [
        "imul RAX, RCX",
        "imul RAX, [RBX]",
        "add RAX, [RBX]",
        "or RAX, [RBX]",
        "adc RAX, [RBX]",
        "sbb RAX, [RBX]",
        "and RAX, [RBX]",
        "sub RAX, [RBX]",
        "xor RAX, [RBX]",
        "add AL, [RBX]",
        "or AL, [RBX]",
        "adc AL, [RBX]",
        "sbb AL, [RBX]",
        "and AL, [RBX]",
        "sub AL, [RBX]",
        "xor AL, [RBX]",
        "addss XMM0, XMM1",
        "subss XMM0, XMM1",
        "mulss XMM0, XMM1",
        "divss XMM0, XMM1",
        "minss XMM0, XMM1",
        "maxss XMM0, XMM1",
        "addsd XMM0, XMM1",
        "subsd XMM0, XMM1",
        "mulsd XMM0, XMM1",
        "divsd XMM0, XMM1",
        "minsd XMM0, XMM1",
        "maxsd XMM0, XMM1",
        "addps XMM0, XMM1",
        "subps XMM0, XMM1",
        "mulps XMM0, XMM1",
        "divps XMM0, XMM1",
        "xorps XMM0, XMM1",
        "andps XMM0, XMM1",
        "orps XMM0, XMM1",
        "addpd XMM0, XMM1",
        "subpd XMM0, XMM1",
        "mulpd XMM0, XMM1",
        "divpd XMM0, XMM1",
        "paddd XMM0, XMM1",
        "psubd XMM0, XMM1",
        "paddq XMM0, XMM1",
        "psubq XMM0, XMM1",
    ]
    .into_iter()
    .map(|text| assemble(text).unwrap_or_else(|e| panic!("{text}: {e}")));
    for inst in conditions.into_iter().chain(arithmetic) {
        let ops = inst.operands();
        let dst = ops.iter().find(|o| o.role == OperandRole::Def).unwrap();
        assert!(
            ops.iter()
                .any(|o| o.field == dst.field && o.role == OperandRole::Use),
            "{inst:?}: {ops:?}"
        );
    }
}

// ─────────────────── 规范字节：GPR @modrm/@modrm_imm32/内存 ───────────────────

#[test]
fn opsize_prefix_and_rex_w() {
    // opsize 由寄存器宽度视图推导——AX→0x66 前缀、EAX→无、RAX→REX.W。
    // from_index_grp 按组名构造视图（gpr128/gpr256/gpr512 共享物理编号 0-15）。
    let cases: &[(RegClass, u32, u32, &[u8])] = &[
        (RegClass::GPR(16), 0, 1, &[0x66, 0x8B, 0xC1]), // movrr ax, cx
        (RegClass::GPR(32), 0, 1, &[0x8B, 0xC1]),       // movrr eax, ecx
        (RegClass::GPR(64), 0, 1, &[0x48, 0x8B, 0xC1]), // movrr RAX, rcx
        (RegClass::GPR(64), 8, 9, &[0x4D, 0x8B, 0xC1]), // movrr R8, r9（REX.W+R+B）
        (RegClass::GPR(64), 1, 8, &[0x49, 0x8B, 0xC8]), // movrr rcx, r8（REX.W+B）
    ];
    for (gpr, dest, src, expected) in cases {
        let enc = encode(&Inst::MovRRm {
            dst: Reg::from_index(*dest, *gpr),
            src: Reg::from_index(*src, *gpr),
        })
        .unwrap();
        assert_eq!(
            enc.as_slice(),
            *expected,
            "grp: {gpr} dest: {dest} src: {src}"
        );
    }
}

// ─────────────────── `+r` 形式（push/pop/bswap/mov_imm64，迭代 5）───────────────────

// ─────────────────── 控制流（JMP/CALL/RET，迭代 6）───────────────────

#[test]
fn control_flow_roundtrip() {
    use Inst::*;
    let insts = vec![
        Ret,
        JmpRel32 { target: 0 },
        JmpRel32 { target: 42 },
        JmpRel32 { target: -1 },
        CallRipRel { target: 0 },
        CallRipRel { target: 0x1234 },
    ];
    for inst in insts {
        let b = encode(&inst).unwrap();
        let (dec, n) = decode(&b).unwrap();
        assert_eq!(n, b.len(), "{inst:?}: 解码消费 {n} != {} 字节", b.len());
        let b2 = encode(&dec).unwrap();
        assert_eq!(b2, b, "{inst:?}: decode→encode 往返字节不一致");
    }
}

// ─────────────────── SSE 规范字节（v11 的 16+i 索引不合规）───────────────────

// ─────────────────── 内存寻址规范字节（@modrm_mem，迭代 3b）───────────────────

// ─────────────────── 家族（SSE）与 VEX 规范字节（迭代 4）───────────────────

// ─────────────────── 字节级 decode 往返 ───────────────────

// **全指令往返已迁进生成物**（v19 V3d）：谱内派生枚举器
// `x86::__spec_tests::all_insts()`（每条指令 × 宽度视图 + 立即数边界 + 内存风味）
// 由 `crate::isa_roundtrip_guard::derived_insts_roundtrip_byte_stable` 跑
// `encode → decode → encode` 字节闭环——**不要再在这里手抄 `all_insts()`**：
// 手抄清单在谱加指令时不会自动跟上（这一版曾有 650 行）。本文件只留
// "规范指令 decode 回自身"那部分（别名撞车时本就不成立，需要显式小清单）。

#[test]
fn decode_identity_canonical() {
    // 规范指令（非别名）：decode(encode(X)) == X
    let canonical = [
        Inst::MovRRm {
            dst: Reg::from_index(0, forge_ir::RegClass::GPR64),
            src: Reg::from_index(1, forge_ir::RegClass::GPR64),
        },
        Inst::MovRRm {
            dst: Reg::from_index(8, forge_ir::RegClass::GPR64),
            src: Reg::from_index(9, forge_ir::RegClass::GPR64),
        },
        Inst::MovsxdRRm {
            dst: Reg::from_index(0, forge_ir::RegClass::GPR64),
            src: Reg::from_index(1, forge_ir::RegClass::GPR64),
        },
        Inst::AddRmR {
            src: Reg::from_index(0, forge_ir::RegClass::GPR64),
            dst: Reg::from_index(1, forge_ir::RegClass::GPR64),
        },
        Inst::ImulRRm {
            dst: Reg::from_index(0, forge_ir::RegClass::GPR64),
            src: Reg::from_index(1, forge_ir::RegClass::GPR64),
        },
        Inst::CmpRmR {
            src: Reg::from_index(0, forge_ir::RegClass::GPR64),
            src2: Reg::from_index(1, forge_ir::RegClass::GPR64),
        },
        Inst::AddRImm32 {
            dst: Reg::from_index(0, forge_ir::RegClass::GPR64),
            imm: 42,
        },
        Inst::CmpRImm32 {
            src: Reg::from_index(8, forge_ir::RegClass::GPR64),
            imm: -1,
        },
        Inst::Sqrtsd {
            dst: Reg::from_index(0, forge_ir::RegClass::FPR(128)),
            src: Reg::from_index(1, forge_ir::RegClass::FPR(128)),
        },
        Inst::Cvtsi2sd {
            dst: Reg::from_index(0, forge_ir::RegClass::FPR(128)),
            src: Reg::from_index(1, forge_ir::RegClass::GPR64),
        },
        Inst::Andpd {
            dst: Reg::from_index(0, forge_ir::RegClass::FPR(128)),
            src: Reg::from_index(1, forge_ir::RegClass::FPR(128)),
        },
        Inst::Comiss {
            src: Reg::from_index(0, forge_ir::RegClass::FPR(128)),
            src2: Reg::from_index(1, forge_ir::RegClass::FPR(128)),
        },
        Inst::Movss {
            dst: Reg::from_index(0, forge_ir::RegClass::FPR(128)),
            src: Reg::from_index(1, forge_ir::RegClass::FPR(128)),
        },
        Inst::Punpcklqdq {
            dst: Reg::from_index(0, forge_ir::RegClass::FPR(128)),
            src: Reg::from_index(1, forge_ir::RegClass::FPR(128)),
        },
    ];
    for inst in canonical {
        let b = encode(&inst).unwrap();
        let (dec, _) = decode(&b).unwrap();
        assert_eq!(dec, inst, "{inst:?}: 解码未还原（{b:02x?}）");
    }
}

// ─────────────────── assemble/disassemble 往返 ───────────────────

#[test]
fn disassemble_known_texts() {
    assert_eq!(
        disassemble(&assemble("mov RAX, RBX").unwrap()),
        "mov RAX, RBX"
    );
    assert_eq!(
        disassemble(&assemble("add RAX, 42").unwrap()),
        "add RAX, 42"
    );
    assert_eq!(
        disassemble(&assemble("sqrtsd XMM0, XMM1").unwrap()),
        "sqrtsd XMM0, XMM1"
    );
}

/// 类表 = **ISA 声明**（2026-09-13 去「编造 fallback 类表」）：
/// x86 的类表必须只含"已声明族/类型宽度/tier"，且**不得**出现未声明的类
/// （历史 `fallback_classes` 会凭空造出 GPR(2)/FPR(4)/VEC(16)… 并借池）。
#[test]
fn class_table_is_declared_isa_data() {
    let tm = forge_codegen::x86::TargetMachine::new();
    let classes: Vec<RegClass> = forge_codegen::TargetMachine::reg_info(&tm)
        .register_classes()
        .iter()
        .map(|c| c.reg_class)
        .collect();
    for want in [
        RegClass::GPR(8),
        RegClass::GPR(16),
        RegClass::GPR(32),
        RegClass::GPR(64),
        RegClass::FPR(64),
        RegClass::FPR(128),
        RegClass::FPR(256),
        RegClass::VEC(128),
        RegClass::VEC(256),
        RegClass::VEC(512),
    ] {
        assert!(classes.contains(&want), "类表缺少 {want:?}：{classes:?}");
    }
    // `fpr32` 未声明（x86 只有 fpr64/fpr128/fpr256）→ 不得凭空出现。
    assert!(
        !classes.contains(&RegClass::FPR(32)),
        "未声明的 FPR(4) 不得出现：{classes:?}"
    );
    // 编码视图不等于分配池；谱显式关闭的 FPR256 与掩码组仍应出现在类目录，
    // 但不可交给分配器。值向量视图由 FPR128 组声明，另按各自池分配。
    for c in forge_codegen::TargetMachine::reg_info(&tm).register_classes() {
        assert_eq!(
            c.allocatable.is_empty(),
            matches!(c.reg_class, RegClass::FPR(256) | RegClass::KReg(64)),
            "类 {}（{:?}）的分配权限与谱声明不符",
            c.name,
            c.reg_class
        );
    }
    // VEC(512) 池来自声明的浮点存储视图。
    let v512 = forge_codegen::TargetMachine::reg_info(&tm)
        .register_classes()
        .into_iter()
        .find(|c| c.reg_class == RegClass::VEC(512))
        .expect("VEC(512)");
    assert_eq!(v512.width, 64, "VEC(512) 的值宽为 64 字节");
    assert!(v512.allocatable.contains(&15), "池应含 XMM15：{v512:?}");
}

/// data_width 搬移表生成的 make_reg_move（块参数拷贝的基础设施）。
///
/// 为什么需要它：块参数过去靠"复用跳转实参的寄存器"省拷贝，**同一实参喂多个
/// 参数**时会静默错值（v27 M6 实测）。正解是发显式拷贝，而拷贝需要"造一条搬移
/// 指令"的与 ISA 无关入口——就是这条。
#[test]
fn make_reg_move_builds_a_real_move() {
    use forge_ir::RegClass;
    // `make_reg_move` 是 `MachineInst` 的关联函数 ⇒ trait 必须在作用域里。
    use forge_isa_runtime::machine::inst::MachineInst as _;
    let mv = Inst::make_reg_move(
        forge_isa_runtime::machine::inst::MoveOperand::Physical(forge_ir::PReg::new(
            0,
            RegClass::GPR(64),
        )),
        forge_isa_runtime::machine::inst::MoveOperand::Physical(forge_ir::PReg::new(
            1,
            RegClass::GPR(64),
        )),
        64,
        &Default::default(),
    )
    .expect("x86 有整数搬移");
    // 候选由 data_width 表选出，不固定为某个变体或字段顺序。
    // is_move 是额外的合并优化提示；InOut 目的候选可能保守返回 None。
    use forge_isa_runtime::machine::inst::OperandRole;
    let ops = mv.operands();
    let dest = ops.iter().find(|o| o.role == OperandRole::Def).unwrap();
    let source = ops
        .iter()
        .find(|o| o.role == OperandRole::Use && o.field != dest.field)
        .unwrap();
    assert_eq!(
        (
            mv.reg_field(dest.field as usize),
            mv.reg_field(source.field as usize)
        ),
        (0, 1)
    );
    let bytes = encode(&mv).unwrap();
    assert!(!bytes.is_empty());
}
