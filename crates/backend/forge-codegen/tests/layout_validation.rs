//! 无效布局须在优化前返回诊断，不能依靠最后的 panic 捕获或可选 Verifier。
use forge_codegen::{CompileOptions, CompileSession, VerifyLevel};
use forge_ir::{Function, FunctionBuilder, FunctionSignature, TypeContext, TypeId};
use forge_opt::OptimizationLevel;

fn invalid_function(bad_alignment: bool) -> Function {
    let mut b = FunctionBuilder::new(
        "invalid_layout",
        TypeContext::new(),
        FunctionSignature::new(&[], &[]),
    );
    b.create_entry_block();
    b.ret(&[]);
    let function = b.finish().unwrap();
    if bad_alignment {
        function
            .types
            .borrow_mut()
            .data_layout
            .pointer_layout
            .insert(0, (4, 3));
    } else {
        function.types.array_ty(TypeId::I64, u64::MAX);
    }
    function
}

#[test]
fn layout_rejection_is_unconditional_for_compiler_optimizer_and_verifier() {
    for bad_alignment in [false, true] {
        let function = invalid_function(bad_alignment);
        let expected = if bad_alignment {
            "invalid data layout"
        } else {
            "invalid type layout"
        };
        let errors = forge_ir::Verifier::with_ctx(function.types.clone())
            .verify(&function)
            .unwrap_err();
        assert!(
            errors
                .iter()
                .any(|error| error.to_string().contains(expected))
        );
        let mut optimized = function.clone();
        let original_instructions = optimized.dfg.insts().count();
        let error = forge_opt::PassManager::for_level(OptimizationLevel::O2)
            .with_options(
                forge_opt::OptimizerOptions::new().with_verify(forge_opt::PassVerify::Off),
            )
            .unwrap()
            .run_on_function(&mut optimized)
            .unwrap_err();
        assert!(error.to_string().contains(expected), "{error}");
        assert_eq!(optimized.dfg.insts().count(), original_instructions);
        for options in [
            CompileOptions::off(),
            CompileOptions::speed(OptimizationLevel::O2),
        ] {
            let error = CompileSession::new(forge_codegen::x86::TargetMachine::new())
                .with_options(options.with_verify(VerifyLevel::Off))
                .compile(&function)
                .unwrap_err();
            assert!(error.to_string().contains(expected), "{error}");
            assert!(
                matches!(error.ir_error(), forge_ir::IrError::Semantic(_)),
                "must reject before panic recovery: {error}"
            );
        }
    }
}
