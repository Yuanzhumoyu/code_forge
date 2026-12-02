//! 自定义 InReg 规则的 QEMU 真执行；输入和结果使用完整浮点位模式。
use code_forge::backend::{
    CompileContext, CompileOptions, CompileSession, CompiledModule, TargetMachine,
};
use code_forge::prelude::OptimizationLevel;
use forge_abi::AbiRegistry;
use std::sync::Arc;

const CONVENTION: &str = "explicit_inreg";

fn registry(isa: &str, base: &str, input: &str, output: &str) -> AbiRegistry {
    let mut registry = forge_abi::builtin::registry().unwrap();
    registry
        .insert_rules_toml(&format!(
            r#"
name = '{CONVENTION}'
parent = '{base}'
aliases = []
classify = [{{ inreg=true, when={{kind='float'}}, do={{direct={{pool='marked_input'}}}} }}]
ret_classify = [{{ inreg=true, when={{kind='float'}}, do={{direct={{pool='marked_output'}}}} }}]
"#
        ))
        .unwrap();
    let mut binding = registry.binding(isa, base).unwrap().clone();
    binding.conv = CONVENTION.into();
    binding.frontend.clear();
    let supplied = forge_abi::AbiBinding::from_toml(&format!(
        "isa='{isa}'\nconv='{CONVENTION}'\n[pools]\nmarked_input=['{input}']\nmarked_output=['{output}']"
    )).unwrap();
    binding.pools.extend(supplied.pools);
    registry.insert_binding(binding).unwrap();
    registry
}

fn source(base: &str) -> code_forge::ir::Module {
    code_forge::ir::text::parse_module(&format!(
        r#"
@pointer = private constant ptr @marked_double
define {CONVENTION} inreg double @marked_double(double inreg %value) {{
entry:
    %result = fadd double %value, %value
    ret double %result
}}
define {base} i64 @direct(i64 %bits) {{
entry:
    %value = bitcast i64 %bits to double
    %result = call {CONVENTION} inreg double @marked_double(double inreg %value)
    %bits_out = bitcast double %result to i64
    ret i64 %bits_out
}}
define {base} i64 @indirect(i64 %bits) {{
entry:
    %value = bitcast i64 %bits to double
    %callee = load ptr, ptr @pointer
    %result = call {CONVENTION} inreg double %callee(double inreg %value)
    %bits_out = bitcast double %result to i64
    ret i64 %bits_out
}}
"#
    ))
    .unwrap()
}

type Execute = fn(&[&CompiledModule], usize, &str, &[u64]) -> Result<u64, String>;

fn check<M: TargetMachine + 'static>(
    machine: fn() -> M,
    base: &str,
    input: &str,
    output: &str,
    execute: Execute,
) {
    for options in [
        CompileOptions::off(),
        CompileOptions::speed(OptimizationLevel::O2),
    ] {
        let machine = machine();
        let abi = registry(machine.isa_info().name(), base, input, output);
        // 同一规则也验证数据快照后再编译，避免执行器重建默认分类。
        let abi = AbiRegistry::decode_snapshot(&abi.encode_snapshot().unwrap()).unwrap();
        let context = Arc::new(CompileContext::new_with_abi(
            Arc::new(machine),
            options,
            Arc::new(abi),
        ));
        let compiled = CompileSession::from_context(context)
            .compile_module(&source(base))
            .unwrap();
        let plan = &compiled
            .signature("marked_double")
            .unwrap()
            .original_entry_plan;
        assert_eq!(plan.args[0].place.as_reg().unwrap().name, input);
        assert!(matches!(plan.ret, forge_abi::RetLoc::Reg { ref reg } if reg.name == output));
        for name in ["direct", "indirect"] {
            for value in [0.0f64, -0.0, 1.25, -7.5, f64::MIN_POSITIVE, f64::INFINITY] {
                assert_eq!(
                    execute(&[&compiled], 0, name, &[value.to_bits()]).unwrap(),
                    (value + value).to_bits(),
                    "{base}/{name}/{value}"
                );
            }
        }
    }
}

#[test]
fn inreg_riscv64_direct_and_indirect_calls_execute_with_declared_floating_pools() {
    forge_tests::exec::qemu::qemu_riscv64_path().expect("InReg 实际边界验收需要 QEMU riscv64");
    check(
        code_forge::backend::riscv64::TargetMachine::new,
        "lp64d",
        "F13",
        "F12",
        forge_tests::exec::qemu::exec_riscv64_modules,
    );
}

#[test]
fn inreg_aarch64_direct_and_indirect_calls_execute_with_declared_floating_pools() {
    forge_tests::exec::qemu_aarch64::qemu_aarch64_path()
        .expect("InReg 实际边界验收需要 QEMU aarch64");
    check(
        code_forge::backend::arm64::TargetMachine::new,
        "aapcs64",
        "Q3",
        "Q2",
        forge_tests::exec::qemu_aarch64::exec_aarch64_modules,
    );
}
