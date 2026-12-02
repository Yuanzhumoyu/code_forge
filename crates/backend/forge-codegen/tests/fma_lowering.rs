//! 降低规则的类型／扩展裁决与独立 LLVM 汇编字节共同验证原生 FMA。
use forge_codegen::{TargetFeatures, TargetMachine};
use forge_ir::{Opcode, TypeContext, TypeId, XReg};
use forge_isa_runtime::ctx::LowerCtx;

fn context<M: TargetMachine>(machine: &M, ty: TypeId, features: &[&str]) -> (LowerCtx, Vec<XReg>) {
    let mut ctx = LowerCtx::new();
    ctx.target_features = TargetFeatures::from_names(features.iter().copied()).unwrap();
    ctx.type_store = Some(TypeContext::new().borrow().clone());
    ctx.type_map = machine.reg_info().type_map().to_vec();
    ctx.value_fpr_class = machine.reg_info().value_fpr_class();
    let class = ctx.reg_class_for(&ty);
    let values = (0..4)
        .map(|_| {
            let value = ctx.alloc_xreg(class);
            ctx.set_value_desc(value, ty);
            value
        })
        .collect();
    (ctx, values)
}

fn check<M: TargetMachine>(machine: &M, ty: TypeId, features: &[&str], supported: bool) {
    let (mut ctx, values) = context(machine, ty, features);
    assert_eq!(
        machine
            .lowering()
            .has_declared_rule(&Opcode::Fma, &values[..3], &values[3..], &ctx),
        supported
    );
    // 实际发射使用同一个裁决；仅列出 op 名不能证明目标档位或扩展可用。
    assert_eq!(
        machine
            .lowering()
            .lower_inst(&Opcode::Fma, &values[..3], &values[3..], &mut ctx)
            .is_ok(),
        supported
    );
}

#[test]
fn rule_query_and_emission_agree_on_types_and_target_features() {
    let x86 = forge_codegen::x86::TargetMachine::new();
    for ty in [TypeId::F32, TypeId::F64] {
        for features in [&[][..], &["avx"][..], &["fma"][..]] {
            check(&x86, ty, features, false);
        }
        check(&x86, ty, &["avx", "fma"], true);
        check(&forge_codegen::arm64::TargetMachine::new(), ty, &[], true);
        check(&forge_codegen::riscv64::TargetMachine::new(), ty, &[], true);
    }
    check(&x86, TypeId::I32, &["avx", "fma"], false);
}

#[test]
fn r4_and_vex_fma_match_independent_llvm_assembler() {
    // 字节来自独立 Clang/LLVM 对同一文本的汇编；不是用被测编码器生成期望。
    for (source, wanted) in [
        ("fmadd.s f1, f2, f3, f4, rne", 0x2031_00c3u32),
        ("fmadd.d f5, f6, f7, f8, rne", 0x4273_02c3),
        ("fmadd.s f1, f2, f3, f4", 0x2031_70c3),
    ] {
        let inst = forge_codegen::riscv64::assemble(source).unwrap();
        assert_eq!(
            forge_codegen::riscv64::encode(&inst).unwrap(),
            wanted.to_le_bytes()
        );
    }
    for (source, wanted) in [
        (
            "vfmadd213ss xmm1, xmm2, xmm3",
            [0xc4, 0xe2, 0x69, 0xa9, 0xcb],
        ),
        (
            "vfmadd213sd xmm4, xmm5, xmm6",
            [0xc4, 0xe2, 0xd1, 0xa9, 0xe6],
        ),
    ] {
        let inst = forge_codegen::x86::assemble(source).unwrap();
        assert_eq!(forge_codegen::x86::encode(&inst).unwrap(), wanted);
    }
}
