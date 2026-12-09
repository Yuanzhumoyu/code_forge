//! 目标事实跨产物拆分和发布保留；环境检查不靠 ISA 名或指针大小代答。
use forge_codegen::{CompileContext, CompileOptions, CompileSession, TargetFeatures, TargetSpec};
#[cfg(feature = "jit")]
use forge_ir::FuncRef;
use forge_ir::{CallConvId, DataLayout, Module};
use std::sync::Arc;
#[path = "common/host_machine.rs"]
mod host_machine;

fn compile(source: &str, target: Option<&str>, features: &[&str]) -> forge_codegen::CompiledModule {
    let mut module = forge_ir_llvm_parser::parse_module(source).unwrap();
    if let Some(target) = target {
        module.set_target_triple(target);
    }
    for function in module.iter_functions_mut() {
        function.calling_convention = CallConvId::named(host_machine::CONVENTION);
    }
    let context = CompileContext::new_with_abi(
        Arc::new(host_machine::ExternalMachine::new()),
        CompileOptions::off()
            .with_target_features(TargetFeatures::from_names(features.iter().copied()).unwrap()),
        Arc::new(host_machine::abi_registry()),
    );
    CompileSession::from_context(Arc::new(context))
        .compile_module(&module)
        .unwrap()
}

#[test]
fn target_retains_independent_widths_endian_and_environment_after_splitting() {
    for bytes in [1, 2, 3, 4, 8, 16, 32] {
        for endian in [forge_ir::Endianness::Little, forge_ir::Endianness::Big] {
            let mut module = Module::new();
            module.set_target_triple("tiny-vendor-system-abi-revision");
            let mut layout = module.data_layout();
            layout.pointer_layout.insert(0, (bytes, 1));
            layout.endianness = endian;
            module.set_data_layout(layout.clone());
            let context = CompileContext::new_with_abi(
                Arc::new(host_machine::ExternalMachine::new()),
                CompileOptions::off(),
                Arc::new(host_machine::abi_registry()),
            );
            let compiled = CompileSession::from_context(Arc::new(context))
                .compile_module(&module)
                .unwrap();
            let expected = compiled.target().clone();
            let target = compiled.into_parts().target;
            assert!(Arc::ptr_eq(&expected, &target));
            assert_eq!(target.data_layout(), &layout);
            assert_eq!(target.pointer_bits(), bytes * 8);
            assert_eq!(target.triple(), module.target_triple.as_ref());
            assert_eq!(target.endian(), endian);
        }
    }
}

#[test]
fn invalid_target_facts_fail_instead_of_inventing_defaults() {
    for widths in [vec![], vec![0], vec![16, 8], vec![8, 8]] {
        assert!(
            TargetSpec::new(
                "external".into(),
                None,
                DataLayout::default(),
                widths,
                TargetFeatures::new()
            )
            .is_err()
        );
    }
    assert!(
        TargetSpec::new(
            " ".into(),
            None,
            DataLayout::default(),
            vec![8],
            TargetFeatures::new()
        )
        .is_err()
    );
    let mut layout = DataLayout::default();
    layout.pointer_layout.clear();
    assert!(
        TargetSpec::new(
            "external".into(),
            None,
            layout.clone(),
            vec![8],
            TargetFeatures::new()
        )
        .is_err()
    );
    layout.pointer_layout.insert(0, (u32::MAX, 1));
    assert!(
        TargetSpec::new(
            "external".into(),
            None,
            layout,
            vec![8],
            TargetFeatures::new()
        )
        .is_err()
    );
}

#[test]
fn feature_differences_do_not_change_a_materialized_call_contract() {
    let plain = compile("declare i64 @f(i64)", Some("tiny-vendor-system-env"), &[]);
    let extended = compile(
        "declare i64 @f(i64)",
        Some("tiny-vendor-system-env"),
        &["ext16"],
    );
    assert_ne!(plain.target(), extended.target());
    assert!(
        plain.imports()[0]
            .contract
            .matches(&extended.imports()[0].contract)
    );
}

#[cfg(feature = "jit")]
#[test]
fn environment_mismatch_rolls_back_function_and_data_contracts_before_resolution() {
    for (definition, declaration) in [
        (
            "define i64 @item(i64 %x) { entry: ret i64 %x }",
            "declare i64 @item(i64)",
        ),
        ("@item = global i64 42", "@item = external global i64"),
    ] {
        for other in [None, Some("tiny-vendor-system-other")] {
            for published in [false, true] {
                let mut jit =
                    forge_codegen::jit::JitLoader::new(host_machine::ExternalMachine::new());
                let first = compile(definition, Some("tiny-vendor-system-env"), &[]);
                let mut staged = Some(first);
                if published {
                    jit.install(staged.take().unwrap()).unwrap();
                }
                jit.set_symbol_resolver(|_| panic!("environment mismatch reached resolver"));
                let mut link = jit.link_session();
                if let Some(first) = staged {
                    link.add(first).unwrap();
                }
                let id = link.add(compile(declaration, other, &[])).unwrap();
                let error = link.finish().unwrap_err();
                assert!(error.to_string().contains("contract mismatch"), "{error}");
                assert!(jit.module(id).is_none());
                // 失败事务不应留下不兼容的目标环境。
                let mut link = jit.link_session();
                if !published {
                    link.add(compile(definition, Some("tiny-vendor-system-env"), &[]))
                        .unwrap();
                }
                let id = link
                    .add(compile(declaration, Some("tiny-vendor-system-env"), &[]))
                    .unwrap();
                link.finish().unwrap();
                assert_eq!(
                    jit.module(id)
                        .unwrap()
                        .target()
                        .triple()
                        .unwrap()
                        .to_string(),
                    "tiny-vendor-system-env"
                );
            }
        }
    }
}

#[cfg(feature = "jit")]
#[test]
fn published_and_detached_functions_keep_the_original_target() {
    let compiled = compile(
        "define i64 @f(i64 %x) { entry: ret i64 %x } define i64 @g(i64 %y) { entry: ret i64 %y }",
        Some("tiny-vendor-system-env"),
        &[],
    );
    let expected = compiled.target().clone();
    assert!(Arc::ptr_eq(
        &compiled.signature("f").unwrap().target,
        &expected
    ));
    assert!(Arc::ptr_eq(
        &compiled.signature("g").unwrap().target,
        &expected
    ));
    assert_eq!(
        compiled.signature("f").unwrap().target.as_ref(),
        expected.as_ref()
    );
    let mut jit = forge_codegen::jit::JitLoader::new(host_machine::ExternalMachine::new());
    let id = jit.install(compiled).unwrap();
    let published = jit.module(id).unwrap();
    assert_eq!(published.target(), expected.as_ref());
    assert!(published.function(FuncRef::new(0)).is_some());
    assert_eq!(
        jit.signature("f").unwrap().target.as_ref(),
        expected.as_ref()
    );
}
