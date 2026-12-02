use forge_codegen::{CompileContext, CompileOptions, CompileSession, TargetMachine};
use forge_ir as ir;
use std::sync::Arc;

#[path = "fixtures/hidden_sret.rs"]
mod fixtures;

#[cfg(all(feature = "jit", target_arch = "x86_64"))]
#[path = "fixtures/hidden_sret_inputs.rs"]
mod inputs;

fn check<M: TargetMachine + 'static>(machine: fn() -> M, base: &str, input: &str, echo: &str) {
    for options in [
        CompileOptions::off(),
        CompileOptions::speed(forge_opt::OptimizationLevel::O2),
    ] {
        let machine = machine();
        let registry = fixtures::registry(machine.isa_info().name(), base, input, echo);
        let context = Arc::new(CompileContext::new_with_abi(
            Arc::new(machine),
            options,
            Arc::new(registry),
        ));
        for position in 0..3 {
            for marked in [false, true] {
                let compiled = CompileSession::from_context(context.clone())
                    .compile_module(&fixtures::module(base, position, marked))
                    .unwrap();
                let signature = compiled.signature("write_result").unwrap();
                for plan in [&signature.original_entry_plan, &signature.entry_plan] {
                    assert_eq!(plan.ret, forge_abi::RetLoc::Void);
                    assert_eq!(
                        plan.args[position].place.as_reg(),
                        plan.hidden
                            .sret
                            .as_ref()
                            .and_then(forge_abi::PointerLoc::as_reg)
                    );
                    if marked {
                        assert_eq!(
                            plan.hidden
                                .sret
                                .as_ref()
                                .and_then(forge_abi::PointerLoc::as_reg)
                                .unwrap()
                                .name,
                            input
                        );
                        assert_eq!(plan.hidden.sret_echo.as_ref().unwrap().name, echo);
                    }
                }
                for name in ["write_result", "direct", "indirect"] {
                    assert!(!compiled.function(name).unwrap().code.is_empty());
                }
            }
        }
    }
}

#[test]
fn declarations_compile_on_independent_backends_at_every_parameter_position() {
    check(forge_codegen::x86::TargetMachine::new, "win64", "R8", "R9");
    check(
        forge_codegen::arm64::TargetMachine::new,
        "aapcs64",
        "X3",
        "X2",
    );
    check(
        forge_codegen::riscv64::TargetMachine::new,
        "lp64d",
        "X13",
        "X12",
    );
}

#[test]
fn plugin_frames_preserve_selected_sret_strategy_and_complete_compiled_signature() {
    for position in 0..3 {
        let module = fixtures::module("win64", position, true);
        let registry = fixtures::registry("x86_64", "win64", "R8", "R9");
        let options = CompileOptions::off();
        let request = forge_codegen::plugin_abi::encode_request(
            &module,
            ir::FuncRef::new(0),
            &options,
            &registry,
        )
        .unwrap();
        let decoded = forge_codegen::plugin_abi::decode_request(&request).unwrap();
        assert_eq!(
            decoded.abi.rules(fixtures::CONVENTION),
            registry.rules(fixtures::CONVENTION)
        );
        let remote = forge_codegen::plugin_abi::decode_compiled(
            forge_codegen::plugin_abi::compile(
                forge_codegen::x86::TargetMachine::new(),
                &request,
                forge_codegen::CancellationToken::new(),
            )
            .unwrap()
            .bytes(),
        )
        .unwrap();
        let context = Arc::new(CompileContext::new_with_abi(
            Arc::new(forge_codegen::x86::TargetMachine::new()),
            options,
            Arc::new(registry),
        ));
        let local = CompileSession::from_context(context)
            .compile_module(&module)
            .unwrap();
        assert_eq!(&remote.signature, local.signature("write_result").unwrap());
        assert_eq!(
            remote.function.code,
            local.function("write_result").unwrap().code
        );
    }
}

#[cfg(all(feature = "jit", target_arch = "x86_64"))]
#[test]
fn declared_sret_executes_with_canaries_direct_and_indirect_at_every_position() {
    let base = if cfg!(target_os = "windows") {
        "win64"
    } else {
        "sysv64"
    };
    for options in [
        CompileOptions::off(),
        CompileOptions::speed(forge_opt::OptimizationLevel::O2),
    ] {
        let context = Arc::new(CompileContext::new_with_abi(
            Arc::new(forge_codegen::x86::TargetMachine::new()),
            options,
            Arc::new(fixtures::registry("x86_64", base, "R8", "R9")),
        ));
        for position in 0..3 {
            for marked in [false, true] {
                let mut jit = forge_codegen::jit::JitLoader::from_context(context.clone());
                jit.compile_module(&fixtures::module(base, position, marked))
                    .unwrap();
                for name in ["direct", "indirect"] {
                    let function = jit.bind::<extern "C" fn(u64, u64) -> u64>(name).unwrap();
                    for &(a, b) in inputs::CASES {
                        assert_eq!(
                            // SAFETY：已绑定的外层函数使用本机标量 C ABI，缓冲区由客体函数持有。
                            unsafe { function.call(a, b) },
                            1,
                            "{position}/{marked}/{name}/{a:016x}/{b:016x}"
                        );
                    }
                }
            }
        }
    }
}
