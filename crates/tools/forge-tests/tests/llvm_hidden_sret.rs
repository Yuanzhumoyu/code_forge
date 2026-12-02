//! LLVM independently lowers sret + inreg at the first parameter position.
//! Custom fixed slots at other positions are covered separately; these probes make no such system ABI claim.
use code_forge::backend::{
    CompileContext, CompileOptions, CompileSession, CompiledFunction, TargetMachine,
};
use code_forge::prelude::OptimizationLevel;
use forge_abi::{AbiRegistry, PoolSlot};
use forge_test_model::{CaseResult, MatrixReport, Outcome};
use std::sync::Arc;

#[path = "common/llvm_c_abi.rs"]
mod llvm_c_abi;

const CONVENTION: &str = "llvm_hidden_result";

fn registry(isa: &str, base: &str, input_pool: &str) -> AbiRegistry {
    let mut registry = forge_abi::builtin::registry().unwrap();
    let mut rules = registry.rules(base).unwrap().clone();
    rules.name = CONVENTION.into();
    rules.aliases.clear();
    let mut marked = rules.hidden.sret[0].clone();
    marked.inreg = true;
    marked.input = forge_abi::SretInput::Fixed(PoolSlot {
        pool: input_pool.into(),
        slot: 0,
    });
    rules.hidden.sret.push(marked);
    registry.insert_rules(rules).unwrap();
    let mut binding = registry.binding(isa, base).unwrap().clone();
    binding.conv = CONVENTION.into();
    binding.frontend.clear();
    registry.insert_binding(binding).unwrap();
    registry
}

fn writer(linkage: &str, conv: &str, name: &str) -> String {
    format!(
        r#"
define {linkage} {conv} void @{name}(ptr sret([2 x i64]) inreg %out, i64 %a, i64 %b) {{
entry:
    %sum = add i64 %a, %b
    %bits = xor i64 %a, %b
    store i64 %sum, ptr %out
    %tail = getelementptr i64, ptr %out, i64 1
    store i64 %bits, ptr %tail
    ret void
}}
"#
    )
}

fn caller(conv: &str, call: &str, parameters: &str, name: &str, section: &str) -> String {
    format!(
        r#"
define {conv} i64 @{name}({parameters}) {section} {{
entry:
    %buffer = alloca [4 x i64], align 8
    %out = getelementptr i64, ptr %buffer, i64 1
    %tail = getelementptr i64, ptr %buffer, i64 2
    %guard = getelementptr i64, ptr %buffer, i64 3
    store i64 12345, ptr %buffer
    store i64 12345, ptr %guard
    store i64 54321, ptr %out
    store i64 54321, ptr %tail
    {call}
    %x = load i64, ptr %out
    %y = load i64, ptr %tail
    %before = load i64, ptr %buffer
    %after = load i64, ptr %guard
    %sum = add i64 81985529216486895, -9223372036854775735
    %bits = xor i64 81985529216486895, -9223372036854775735
    %a = icmp eq i64 %x, %sum
    %b = icmp eq i64 %y, %bits
    %c = icmp eq i64 %before, 12345
    %d = icmp eq i64 %after, 12345
    %ab = and i1 %a, %b
    %cd = and i1 %c, %d
    %ok = and i1 %ab, %cd
    %result = zext i1 %ok to i64
    ret i64 %result
}}
"#
    )
}

type Execute = fn(&CompiledFunction, llvm_c_abi::Image) -> u64;

fn verify<M: TargetMachine + 'static>(
    name: &str,
    machine: fn() -> M,
    base: &str,
    llvm_conv: &str,
    triple: &str,
    execute: Execute,
) {
    let mut cases = Vec::new();
    for (level, options) in [
        ("off", CompileOptions::off()),
        ("O2", CompileOptions::speed(OptimizationLevel::O2)),
    ] {
        for receiver in [false, true] {
            let case = format!(
                "{level}/{}",
                if receiver {
                    "llvm_to_forge"
                } else {
                    "forge_to_llvm"
                }
            );
            cases.push(CaseResult::observe(case.clone(), || {
                let machine = machine();
                let registry = registry(machine.isa_info().name(), base, "int");
                let (forge, native) = if receiver {
                    (writer("", CONVENTION, "forge"), format!(
                        "declare {llvm_conv} void @forge(ptr sret([2 x i64]) inreg, i64, i64)\n{}",
                        caller("", &format!("call {llvm_conv} void @forge(ptr sret([2 x i64]) inreg %out, i64 81985529216486895, i64 -9223372036854775735)"), "", "entry", "section \".text.entry\"")))
                } else {
                    (caller(base, &format!("call {CONVENTION} void %callee(ptr sret([2 x i64]) inreg %out, i64 81985529216486895, i64 -9223372036854775735)"), "ptr %callee", "forge", ""), format!(
                        "{}\ndeclare {llvm_conv} i64 @forge(ptr)\ndefine i64 @entry() section \".text.entry\" {{ %r = call {llvm_conv} i64 @forge(ptr @native) ret i64 %r }}",
                        writer("internal", llvm_conv, "native")))
                };
                let module = code_forge::ir::text::parse_module(&forge).unwrap();
                let (function, image) = llvm_c_abi::build(&format!("{name}-{}", case.replace('/', "-")), triple, ("native.ll", &native), &[], |target, layout| {
                    let mut module = module;
                    module.set_data_layout(layout);
                    let options = options.clone().with_object_target(Some(Arc::new(target)));
                    let context = Arc::new(CompileContext::new_with_abi(Arc::new(machine), options, Arc::new(registry)));
                    CompileSession::from_context(context).compile_module(&module).unwrap()
                });
                assert!(function.relocations.is_empty());
                assert_eq!(execute(&function, image), 1);
                Outcome::Executed
            }));
        }
    }
    let report = MatrixReport::new(name, cases).unwrap();
    eprintln!("{}", report.event_line().unwrap());
    assert_eq!(report.counts().executed, report.cases.len(), "{report:?}");
}

#[cfg(target_arch = "x86_64")]
#[test]
fn llvm_sret_host_sysv64_and_win64() {
    for (name, base, llvm_conv) in [
        ("llvm_hidden_sysv64", "sysv64", ""),
        ("llvm_hidden_win64", "win64", "win64cc"),
    ] {
        verify(
            name,
            code_forge::backend::x86::TargetMachine::new,
            base,
            llvm_conv,
            "x86_64-unknown-linux-gnu",
            |_, image| {
                let memory = code_forge::mem::ExecutableMemory::new(&image.bytes).unwrap();
                // SAFETY: LLVM entry is a no-argument SysV i64 function in the fully linked image.
                let entry: unsafe extern "sysv64" fn() -> u64 =
                    unsafe { memory.get_fn(image.entry).unwrap() };
                unsafe { entry() }
            },
        );
    }
}

#[test]
fn llvm_sret_guest_aarch64() {
    forge_tests::exec::qemu_aarch64::qemu_aarch64_path().expect("LLVM sret 验收需要 QEMU aarch64");
    verify(
        "llvm_hidden_aarch64",
        code_forge::backend::arm64::TargetMachine::new,
        "aapcs64",
        "",
        "aarch64-unknown-linux-gnu",
        |function, linked| {
            forge_tests::exec::qemu_aarch64::exec_aarch64_code(
                &[(0, linked.into_function(function))],
                0,
                &[],
            )
            .unwrap()
        },
    );
}

#[test]
fn llvm_sret_guest_riscv64() {
    forge_tests::exec::qemu::qemu_riscv64_path().expect("LLVM sret 验收需要 QEMU riscv64");
    verify(
        "llvm_hidden_riscv64",
        code_forge::backend::riscv64::TargetMachine::new,
        "lp64d",
        "",
        "riscv64-unknown-linux-gnu",
        |function, linked| {
            forge_tests::exec::qemu::exec_riscv64_code(
                &[(0, linked.into_function(function))],
                0,
                &[],
            )
            .unwrap()
        },
    );
}
