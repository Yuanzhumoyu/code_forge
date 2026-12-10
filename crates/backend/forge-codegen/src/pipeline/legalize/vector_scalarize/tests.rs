//! 路径形态与不可拆分效果的拒绝；机器执行由 forge-tests 的独立矩阵负责。
use super::*;

#[test]
fn volatile_vector_access_is_not_split_into_multiple_observations() {
    let mut b = FunctionBuilder::new(
        "volatile",
        TypeContext::new(),
        FunctionSignature::new(&[(TypeId::PTR, "address")], &[TypeId::I32]),
    );
    let (_, p) = b.create_entry_block();
    let ty = b.type_ctx().vector_ty(TypeId::I32, 4);
    let value = b.load(p[0], ty);
    let index = b.constant(0i32);
    let result = b.vextract(value, index);
    b.ret(&[result]);
    let mut f = b.finish().unwrap();
    let ValueDef::Inst(id, _) = *f.dfg.value_def(value).unwrap() else {
        panic!("load definition");
    };
    f.dfg.inst_mut(id).mem_flags = MemFlags::VOLATILE;
    let before =
        forge_ir::text::TextExt::to_text(&f, &forge_ir_llvm_text::LlvmPrint).expect("print");
    let error = expand(&mut f, &crate::arch::riscv64::TargetMachine::new()).unwrap_err();
    assert!(error.to_string().contains("volatile/atomic"), "{error}");
    assert_eq!(
        before,
        forge_ir::text::TextExt::to_text(&f, &forge_ir_llvm_text::LlvmPrint).expect("print")
    );
}

#[test]
fn fixed_vector_need_uses_target_tiers_and_dynamic_type_layout() {
    let types = TypeContext::new();
    let wide = types.vector_ty(TypeId::I16, 19);
    let narrow = types.vector_ty(TypeId::I32, 2);
    let mut b = FunctionBuilder::new("wide", types, FunctionSignature::new(&[], &[TypeId::I64]));
    b.create_block_here();
    let zero = b.constant(0i64);
    b.ret(&[zero]);
    let f = b.finish().unwrap();
    let snapshot = f.types.borrow();
    assert!(required(
        &crate::arch::riscv64::TargetMachine::new(),
        &snapshot,
        TypeId::V128
    ));
    assert!(required(
        &crate::arch::arm64::TargetMachine::new(),
        &snapshot,
        wide
    ));
    assert!(!required(
        &crate::arch::arm64::TargetMachine::new(),
        &snapshot,
        TypeId::V128
    ));
    // 标量 FLEN=64 不表示具有两个 f32/i32 lane 的 SIMD 运算能力。
    assert!(required(
        &crate::arch::riscv64::TargetMachine::new(),
        &snapshot,
        narrow
    ));
}

/// 能力预检在普通标量函数上也逐槽调用；锁计数不能随着输入规模增长。
#[cfg(debug_assertions)]
#[test]
fn vector_need_reads_one_snapshot_for_any_operand_count() {
    for count in [16, 256] {
        let mut builder = FunctionBuilder::new(
            "snapshot",
            TypeContext::new(),
            FunctionSignature::new(&[], &[TypeId::I32]),
        );
        builder.create_entry_block();
        let mut value = builder.constant(1i32);
        for _ in 0..count {
            value = builder.bnot(value);
        }
        builder.ret(&[value]);
        let function = builder.finish().unwrap();
        function.types.debug_reset_read_count();
        assert!(!needed(
            &crate::arch::riscv64::TargetMachine::new(),
            &function
        ));
        assert_eq!(function.types.debug_read_count(), 1);
    }
}

#[test]
fn scalarized_values_are_retired_and_second_run_is_unchanged() {
    let mut b = FunctionBuilder::new(
        "once",
        TypeContext::new(),
        FunctionSignature::new(&[], &[TypeId::I32]),
    );
    b.create_block_here();
    let a = b.const_vector(vec![1i32, 2, 3, 4]);
    let c = b.const_vector(vec![10i32, 20, 30, 40]);
    let sum = b.vadd(a, c);
    let index = b.constant(2i32);
    let lane = b.vextract(sum, index);
    b.ret(&[lane]);
    let mut f = b.finish().unwrap();
    let machine = crate::arch::riscv64::TargetMachine::new();
    #[cfg(debug_assertions)]
    f.types.debug_reset_cow_clone_count();
    expand(&mut f, &machine).unwrap();
    #[cfg(debug_assertions)]
    assert_eq!(
        f.types.debug_cow_clone_count(),
        0,
        "输入分类快照不能跨过类型驻留"
    );
    Verifier::with_ctx(f.types.clone()).verify(&f).unwrap();
    f.use_lists.verify(&f.dfg).unwrap();
    let before =
        forge_ir::text::TextExt::to_text(&f, &forge_ir_llvm_text::LlvmPrint).expect("print");
    assert_eq!(expand(&mut f, &machine).unwrap().total(), 0);
    assert_eq!(
        before,
        forge_ir::text::TextExt::to_text(&f, &forge_ir_llvm_text::LlvmPrint).expect("print")
    );
}
