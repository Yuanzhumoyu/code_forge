use super::*;
use crate::{CompileContext, CompileOptions, CompileSession};
use forge_ir::{CallConvId, FunctionBuilder, FunctionSignature, TypeContext, TypeId};
use std::sync::Arc;

// 与生产绑定接口保持同一错误类型，测试需要直接匹配布局／计划错误的变体。
#[allow(clippy::result_large_err)]
fn validate(source: &JitSigShape, artifact: &JitSig) -> Result<bool, JitBindError> {
    use crate::TargetMachine;
    let reference = crate::arch::x86::TargetMachine::new().host_abi();
    super::validate(source, artifact, reference.as_deref())
}

#[cfg(target_arch = "x86_64")]
fn host_conv() -> &'static str {
    if cfg!(target_os = "windows") {
        "win64"
    } else {
        "sysv64"
    }
}

fn signature(
    registry: forge_abi::AbiRegistry,
    conv: &str,
    pointer_bytes: u32,
) -> (JitSig, Arc<CompileContext<crate::arch::x86::TargetMachine>>) {
    let context = Arc::new(
        CompileContext::new(
            Arc::new(crate::arch::x86::TargetMachine::new()),
            CompileOptions::off(),
        )
        .with_abi_registry(Arc::new(registry)),
    );
    let types = TypeContext::new();
    types
        .borrow_mut()
        .data_layout
        .pointer_layout
        .insert(0, (pointer_bytes, pointer_bytes));
    let mut b = FunctionBuilder::new(
        "identity",
        types,
        FunctionSignature::new(&[(TypeId::I32, "value")], &[TypeId::I32])
            .with_calling_convention(CallConvId::named(conv)),
    );
    let (_, p) = b.create_entry_block();
    b.ret(&[p[0]]);
    let sig = CompileSession::from_context(context.clone())
        .compile(&b.finish().unwrap())
        .unwrap()
        .signature;
    (sig, context)
}

#[cfg(target_arch = "x86_64")]
#[test]
fn independent_reference_rejects_changed_binding_and_explicit_foreign_convention() {
    let registry = forge_abi::builtin::registry().unwrap();
    let conv = host_conv();
    let (sig, _) = signature(registry.clone(), conv, 8);
    assert!(validate(&sig.source, &sig).unwrap());

    let mut changed = registry.clone();
    let mut binding = changed.binding("x86_64", conv).unwrap().clone();
    binding.pools.get_mut("int").unwrap().swap(0, 1);
    changed.insert_binding(binding).unwrap();
    let (sig, context) = signature(changed, conv, 8);
    // 旧检查确实自洽通过；独立参照应识别同名约定的物理寄存器差异。
    super::super::abi::validate(&sig.source, &sig, context.call_planner().as_ref()).unwrap();
    assert!(matches!(
        validate(&sig.source, &sig),
        Err(JitBindError::HostAbiMismatch { .. })
    ));

    let foreign = if conv == "win64" { "sysv64" } else { "win64" };
    let mut changed = registry;
    for name in [conv, foreign] {
        let mut rules = changed.rules(name).unwrap().clone();
        rules.aliases = if name == foreign {
            vec!["c".into()]
        } else {
            vec![]
        };
        changed.insert_rules(rules).unwrap();
    }
    // 默认 C 从机器提供的目标环境解析；注册表的同名别名不能改写该环境。
    let (sig, context) = signature(changed.clone(), "c", 8);
    assert_eq!(sig.original_entry_plan.conv, conv);
    super::super::abi::validate(&sig.source, &sig, context.call_planner().as_ref()).unwrap();
    assert!(validate(&sig.source, &sig).unwrap());

    // 显式指定其他约定仍可生成目标内自洽的产物，但不能授予宿主调用能力。
    let (sig, context) = signature(changed, foreign, 8);
    assert_eq!(sig.original_entry_plan.conv, foreign);
    super::super::abi::validate(&sig.source, &sig, context.call_planner().as_ref()).unwrap();
    assert!(matches!(
        validate(&sig.source, &sig),
        Err(JitBindError::HostAbiMismatch { .. })
    ));
}

#[test]
fn narrow_pointer_artifacts_remain_inspectable_without_native_execution_claim() {
    for bytes in [1, 2, 4, 8, 16] {
        let (sig, context) = signature(forge_abi::builtin::registry().unwrap(), "win64", bytes);
        super::super::abi::validate(&sig.source, &sig, context.call_planner().as_ref()).unwrap();
        if bytes * 8 != usize::BITS || std::env::consts::ARCH != "x86_64" {
            assert!(!validate(&sig.source, &sig).unwrap());
        }
    }
}

#[cfg(target_arch = "x86_64")]
#[test]
fn independent_reference_rejects_artifact_alignment_changes() {
    let (mut sig, _) = signature(forge_abi::builtin::registry().unwrap(), host_conv(), 8);
    let mut layout = sig.target.data_layout().clone();
    layout.integer_alignments.insert(32, 1);
    sig.target = Arc::new(
        crate::TargetSpec::new(
            sig.target.isa().into(),
            sig.target.triple().cloned(),
            layout,
            sig.target.int_widths().to_vec(),
            sig.target.features().clone(),
        )
        .unwrap(),
    );
    let request =
        super::super::abi::request(&sig.source, sig.target.data_layout(), host_conv()).unwrap();
    sig.original_entry_plan = crate::pipeline::abi_target::plan_for_shapes(
        &crate::arch::x86::TargetMachine::new(),
        &forge_abi::builtin::registry().unwrap(),
        &request,
    )
    .unwrap();
    assert!(matches!(
        validate(&sig.source, &sig),
        Err(JitBindError::HostLayoutMismatch {
            kind: "参数",
            index: 0
        })
    ));
}

#[cfg(target_arch = "x86_64")]
#[test]
fn binding_checks_features_against_the_independent_reference() {
    let (mut sig, _) = signature(forge_abi::builtin::registry().unwrap(), host_conv(), 8);
    assert!(validate(&sig.source, &sig).unwrap());
    let replace_features = |target: &crate::TargetSpec, names: &[&str]| {
        Arc::new(
            crate::TargetSpec::new(
                target.isa().into(),
                target.triple().cloned(),
                target.data_layout().clone(),
                target.int_widths().to_vec(),
                crate::TargetFeatures::from_names(names.iter().copied()).unwrap(),
            )
            .unwrap(),
        )
    };
    sig.target = replace_features(&sig.target, &["unknown.ext16"]);
    assert!(!validate(&sig.source, &sig).unwrap());
    sig.target = replace_features(&sig.target, &["sse2"]);
    assert!(validate(&sig.source, &sig).unwrap());
}
