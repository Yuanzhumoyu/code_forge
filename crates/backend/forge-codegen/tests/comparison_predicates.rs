//! 有效 IR 与当前目标 lowering 能力分别验证；关闭可选 Verifier 也不能误用标量比较。
use forge_codegen::{CompileOptions, CompileSession, TargetMachine, VerifyLevel};
use forge_ir::text::parser::parse_module;
use forge_opt::OptimizationLevel;

fn reject_vectors<M: TargetMachine>(machine: impl Fn() -> M) {
    for compare in ["icmp eq", "fcmp olt"] {
        let operand = if compare.starts_with("icmp") {
            "i32"
        } else {
            "float"
        };
        let module = parse_module(&format!(
            r#"define <4 x i1> @compare(<4 x {operand}> %x) {{
entry:
    %c = {compare} <4 x {operand}> %x, %x
    ret <4 x i1> %c
}}"#
        ))
        .unwrap();
        let function = module.iter_functions().next().unwrap();
        for options in [
            CompileOptions::off(),
            CompileOptions::speed(OptimizationLevel::O2),
        ] {
            let error = CompileSession::new(machine())
                .with_options(options.with_verify(VerifyLevel::Off))
                .compile(function)
                .unwrap_err();
            assert!(
                error.to_string().contains("[cap:VECTOR_COMPARISON]"),
                "{error}"
            );
        }
    }
}

#[test]
fn vector_comparison_never_falls_into_scalar_lowering() {
    reject_vectors(forge_codegen::x86::TargetMachine::new);
    reject_vectors(forge_codegen::arm64::TargetMachine::new);
    reject_vectors(forge_codegen::riscv64::TargetMachine::new);
}
