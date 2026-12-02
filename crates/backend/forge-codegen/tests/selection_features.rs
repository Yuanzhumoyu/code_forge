//! 扩展名称由外部窄目标自定；直接 lowering 与整条编译管线共用候选能力。
use forge_codegen::{CompileContext, CompileOptions, CompileSession, TargetFeatures};
use forge_ir::{
    CallConvId, FunctionBuilder, FunctionSignature, Opcode, RegClass, TypeContext, TypeId,
};
use forge_isa_runtime::LowerCtx;
use forge_isa_runtime::machine::lowering::TargetLowering;
use std::sync::Arc;

include!("isa/declarations/selection_features.rs");

fn features(names: &[&str]) -> TargetFeatures {
    TargetFeatures::from_names(names.iter().copied()).unwrap()
}

#[test]
fn unavailable_rule_does_not_allocate_its_temps_or_clobber_registers() {
    let run = |names: &[&str]| {
        let mut ctx = LowerCtx::new();
        ctx.target_features = features(names);
        let regs: Vec<_> = (0..4).map(|_| ctx.alloc_xreg(RegClass::GPR(16))).collect();
        let before = ctx.xregs.next_index();
        // 提供结果和所有通用占位符，隔离规则自己的临时分配。
        let pack = tiny::Lowering
            .lower_inst(&Opcode::Iadd, &regs[..2], &regs[2..], &mut ctx)
            .unwrap();
        (
            pack.insts,
            ctx.xregs.next_index() - before,
            ctx.current_clobbers,
        )
    };
    let (baseline, baseline_temps, clobbers) = run(&[]);
    assert!(matches!(baseline.as_slice(), [tiny::Inst::Add16 { .. }]));
    assert!(clobbers.is_empty());
    let (enabled, enabled_temps, clobbers) = run(&["tiny.add"]);
    assert!(matches!(
        enabled.as_slice(),
        [tiny::Inst::Mov16 { .. }, tiny::Inst::FastAdd { .. }]
    ));
    assert_eq!(enabled_temps, baseline_temps + 1);
    assert!(!clobbers.is_empty());
}

#[test]
fn polymorphic_reference_selects_first_available_instruction() {
    for names in [&[][..], &["tiny.neg"][..], &["tiny.neg", "tiny.state"][..]] {
        let mut ctx = LowerCtx::new();
        ctx.target_features = features(names);
        let input = ctx.alloc_xreg(RegClass::GPR(16));
        let output = ctx.alloc_xreg(RegClass::GPR(16));
        let pack = tiny::Lowering
            .lower_inst(&Opcode::Bnot, &[input], &[output], &mut ctx)
            .unwrap();
        assert_eq!(pack.insts.len(), 1);
        assert_eq!(
            matches!(pack.insts[0], tiny::Inst::FastNeg { .. }),
            names.len() == 2
        );
        assert_eq!(
            matches!(pack.insts[0], tiny::Inst::BaseNeg { .. }),
            names.len() != 2
        );
    }
}

#[test]
fn direct_pattern_checks_features_before_any_context_mutation() {
    let mut ctx = LowerCtx::new();
    let before = ctx.xregs.next_index();
    let pattern = tiny::Lowering
        .patterns()
        .iter()
        .find(|p| p.op == Opcode::Iadd)
        .unwrap();
    let error = tiny::Lowering
        .lower_pattern(pattern.name, &[], &[], &mut ctx)
        .unwrap_err();
    assert!(error.to_string().contains("tiny.fuse"));
    assert_eq!(ctx.xregs.next_index(), before);
    assert!(ctx.current_clobbers.is_empty());
}

fn session(names: &[&str]) -> CompileSession<tiny::TargetMachine> {
    let mut registry = forge_abi::AbiRegistry::new();
    registry
        .insert_rules_toml(
            r#"
name = "tiny"
position = "by_class"
int_pool = "int"
stack_align = 2
stack = { slot_bytes = 2, first_offset_slots = 0 }
classify = []
ret_classify = []
fallback = { stack = {} }
"#,
        )
        .unwrap();
    registry
        .insert_binding_toml("isa = 'demo16'\nconv = 'tiny'\n[pools]\nint = ['A0']\n")
        .unwrap();
    let context = CompileContext::new(
        Arc::new(tiny::TargetMachine::new()),
        CompileOptions::off().with_target_features(features(names)),
    )
    .with_abi_registry(Arc::new(registry));
    CompileSession::from_context(Arc::new(context))
}

#[test]
fn instruction_count_does_not_create_unused_virtual_register_ranges() {
    // 同一16位机器分别走普通规则和带临时值的模式。结果表应随实际值数量增长，
    // 不能为每条指令重复预留固定编号区；两档规模排除只在小函数上成立的常量上限。
    for count in [16, 256] {
        let types = TypeContext::new();
        types
            .borrow_mut()
            .data_layout
            .pointer_layout
            .insert(0, (2, 2));
        let signature =
            FunctionSignature::new(&[], &[]).with_calling_convention(CallConvId::named("tiny"));
        let mut builder = FunctionBuilder::new("virtual_register_growth", types, signature);
        builder.create_entry_block();
        let mut value = builder.const_int(7, TypeId::I16);
        for _ in 0..count {
            value = builder.bnot(value);
        }
        builder.ret(&[]);
        let function = builder.finish().unwrap();
        for names in [&[][..], &["tiny.neg", "tiny.state"][..]] {
            let (artifact, allocation) = session(names).compile_with_alloc(&function).unwrap();
            let mut bytes = artifact.function.code.as_slice();
            let mut operations = 0;
            while !bytes.is_empty() {
                let (instruction, size) = tiny::decode(bytes).unwrap();
                operations += usize::from(matches!(
                    instruction,
                    tiny::Inst::BaseNeg { .. } | tiny::Inst::FastNeg { .. }
                ));
                bytes = &bytes[size..];
            }
            assert_eq!(operations, count, "必须实际发射整条计算链");
            let bound = 1024 + count * 16;
            assert!(
                allocation.assignments.len() <= bound && allocation.spill_slots.len() <= bound,
                "{count}个操作的表膨胀为{}/{}项",
                allocation.assignments.len(),
                allocation.spill_slots.len()
            );
        }
    }
}

#[test]
fn unavailable_fusion_preserves_children_and_tries_later_patterns() {
    for negate in [false, true] {
        let types = TypeContext::new();
        types
            .borrow_mut()
            .data_layout
            .pointer_layout
            .insert(0, (2, 2));
        let signature =
            FunctionSignature::new(&[], &[]).with_calling_convention(CallConvId::named("tiny"));
        let mut b = FunctionBuilder::new("selection", types, signature);
        b.create_entry_block();
        let a = b.const_int(1, TypeId::I16);
        if negate {
            let inner = b.bnot(a);
            b.bnot(inner);
        } else {
            let c = b.const_int(2, TypeId::I16);
            let d = b.const_int(3, TypeId::I16);
            let inner = b.iadd(a, c);
            b.iadd(inner, d);
        }
        b.ret(&[]);
        let function = b.finish().unwrap();
        for names in [&[][..], &["tiny.fuse", "tiny.neg", "tiny.state"][..]] {
            let compiled = session(names).compile(&function).unwrap();
            let mut insts = Vec::new();
            let mut bytes = compiled.function.code.as_slice();
            while !bytes.is_empty() {
                let (inst, size) = tiny::decode(bytes).unwrap();
                insts.push(inst);
                bytes = &bytes[size..];
            }
            let count = |test: fn(&tiny::Inst) -> bool| insts.iter().filter(|i| test(i)).count();
            if negate {
                assert_eq!(
                    count(|i| matches!(i, tiny::Inst::BaseNeg { .. })),
                    if names.is_empty() { 2 } else { 0 }
                );
                assert_eq!(
                    count(|i| matches!(i, tiny::Inst::FastNeg { .. })),
                    if names.is_empty() { 0 } else { 2 }
                );
            } else {
                assert_eq!(
                    count(|i| matches!(i, tiny::Inst::Add16 { .. })),
                    if names.is_empty() { 2 } else { 0 }
                );
                assert_eq!(
                    count(|i| matches!(i, tiny::Inst::FusedAdd { .. })),
                    if names.is_empty() { 0 } else { 1 }
                );
            }
        }
    }
}

#[test]
fn missing_feature_cannot_fall_back_to_an_instruction_of_another_width() {
    let mut ctx = LowerCtx::new();
    let input = ctx.alloc_xreg(RegClass::GPR(16));
    let output = ctx.alloc_xreg(RegClass::GPR(16));
    let error = tiny::Lowering
        .lower_inst(&Opcode::Popcnt, &[input], &[output], &mut ctx)
        .unwrap_err();
    assert!(error.to_string().contains("tiny.count"));
    ctx.target_features = features(&["tiny.count"]);
    let packet = tiny::Lowering
        .lower_inst(&Opcode::Popcnt, &[input], &[output], &mut ctx)
        .unwrap();
    assert!(matches!(
        packet.insts.as_slice(),
        [tiny::Inst::Count16 { .. }]
    ));
}
