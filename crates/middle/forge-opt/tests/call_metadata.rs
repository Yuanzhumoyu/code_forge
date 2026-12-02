//! 内联后嵌套调用的继承约定仍指向原函数，并保留零结果调用的副作用和属性。
use forge_ir::*;
use forge_opt::{OptimizationPass, ipa::inline::InlinePass};

#[test]
fn inline_preserves_nested_call_contract_and_zero_result_side_effect() {
    let types = TypeContext::new();
    let signature = FunctionSignature::new(&[(TypeId::I32, "x")], &[TypeId::I32]);
    let mut b = FunctionBuilder::new(
        "inner",
        types.clone(),
        signature
            .clone()
            .with_calling_convention(CallConvId::named("original_abi")),
    );
    let (_, args) = b.create_entry_block();
    b.call_with_site(
        FuncRef::new(7),
        &args,
        &[],
        &[ParamAttributes {
            zeroext: true,
            ..Default::default()
        }],
        CallSite {
            signature: Some(CallSignature {
                params: vec![TypeId::I32],
                variadic: true,
            }),
            ..Default::default()
        },
    );
    b.ret(&args);
    let inner = b.finish().unwrap();
    let mut b = FunctionBuilder::new("outer", types, signature);
    let (_, args) = b.create_entry_block();
    let result = b.call(FuncRef::new(0), &args, &[TypeId::I32]);
    b.ret(&result);
    let mut outer = b.finish().unwrap();
    let pass = InlinePass::new([(FuncRef::new(0), inner)].into());
    assert!(pass.run_on_function(&mut outer).unwrap().changed);
    let calls: Vec<_> = outer
        .dfg
        .insts()
        .filter(|(_, i)| i.opcode == Opcode::Call)
        .collect();
    assert_eq!(calls.len(), 1);
    let inst = calls[0].1;
    assert!(inst.results.is_empty());
    assert!(inst.param_attrs[0].zeroext);
    let site = inst.call.as_ref().unwrap();
    assert_eq!(site.convention, Some(CallConvId::named("original_abi")));
    assert!(site.signature.as_ref().unwrap().variadic);
}
