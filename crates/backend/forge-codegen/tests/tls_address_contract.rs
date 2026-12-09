//! 不适用的目标或对象格式必须明确拒绝 TLS，错误模型不能被优化或关闭可选验证掩盖。
use forge_codegen::object::{Architecture, BinaryFormat, Endianness, TargetConfig};
use forge_codegen::{CompileOptions, CompileSession, TargetMachine, VerifyLevel};
use forge_ir::{Immediate, Opcode};
use forge_opt::OptimizationLevel;
use std::sync::Arc;

fn reject_invalid_model<M: TargetMachine>(machine: impl Fn() -> M) {
    let mut module = forge_ir_llvm_parser::parse_module(
        "@state = thread_local global i32 0\n\
         define void @unused() { entry: %p = tls_addr ptr @state, local_exec\n ret void\n }",
    )
    .unwrap();
    let function = module.get_function_mut(forge_ir::FuncRef::new(0));
    let inst = function
        .dfg
        .insts()
        .find(|(_, i)| i.opcode == Opcode::TlsAddr)
        .unwrap()
        .0;
    function.dfg.inst_mut(inst).immediates[1] = Immediate::Uint(256);
    for options in [
        CompileOptions::off().with_verify(VerifyLevel::Off),
        CompileOptions::speed(OptimizationLevel::O2).with_verify(VerifyLevel::Off),
    ] {
        // 直接编译函数以覆盖优化前检查；模块验证不能代替这个公开入口的契约。
        let error = CompileSession::new(machine())
            .with_options(options)
            .compile(function)
            .unwrap_err()
            .to_string();
        assert!(error.contains("unknown TLS address model"), "{error}");
    }
}

#[test]
fn malformed_unused_tls_is_rejected_before_optimization_on_declared_targets() {
    reject_invalid_model(forge_codegen::x86::TargetMachine::new);
    reject_invalid_model(forge_codegen::arm64::TargetMachine::new);
}

#[test]
fn ordinary_address_of_tls_fails_before_any_object_is_published() {
    let mut module = forge_ir_llvm_parser::parse_module(
        "@state = thread_local global i32 0\n\
         define ptr @address() { entry: ret ptr @state\n }",
    )
    .unwrap();
    let function = module.get_function_mut(forge_ir::FuncRef::new(0));
    let inst = function
        .dfg
        .insts()
        .find(|(_, i)| i.opcode == Opcode::TlsAddr)
        .unwrap()
        .0;
    let data = function.dfg.inst_mut(inst);
    data.opcode = Opcode::GlobalAddr;
    data.immediates.truncate(1);
    let error = CompileSession::new(forge_codegen::x86::TargetMachine::new())
        .compile_module(&module)
        .err()
        .unwrap()
        .to_string();
    assert!(
        error.contains("TLS symbol addresses require tls_addr"),
        "{error}"
    );
}

fn reject_unavailable_tls<M: TargetMachine>(
    machine: impl Fn() -> M,
    architecture: Architecture,
    formats: &[Option<BinaryFormat>],
) {
    for model in [
        "general_dynamic",
        "local_dynamic",
        "initial_exec",
        "local_exec",
    ] {
        let module = forge_ir_llvm_parser::parse_module(&format!(
            "@state = thread_local global i32 0\n\
             define ptr @address() {{ entry: %p = tls_addr ptr @state, {model}\n ret ptr %p\n }}"
        ))
        .unwrap();
        for &format in formats {
            let target = format.map(|format| {
                Arc::new(TargetConfig::new(format, architecture, Endianness::Little).unwrap())
            });
            let error = CompileSession::new(machine())
                .with_options(CompileOptions::off().with_object_target(target))
                .compile_module(&module)
                .err()
                .unwrap()
                .to_string();
            // 未声明规则和已声明但不适用两条路径均须保留模型及格式，不能套普通全局取址。
            assert!(
                error.contains("SPEC_LOWERING_RULE_MISSING") && error.contains("TlsAddr"),
                "{error}"
            );
            assert!(error.contains(&format!("tls_model={model}")), "{error}");
            assert!(error.contains(&format!("format={format:?}")), "{error}");
        }
    }
}

#[test]
fn unavailable_targets_and_formats_report_each_model_without_emitting_ordinary_addresses() {
    reject_unavailable_tls(
        forge_codegen::x86::TargetMachine::new,
        Architecture::X86_64,
        &[None, Some(BinaryFormat::Coff), Some(BinaryFormat::MachO)],
    );
    reject_unavailable_tls(
        forge_codegen::arm64::TargetMachine::new,
        Architecture::Aarch64,
        &[None, Some(BinaryFormat::Coff), Some(BinaryFormat::MachO)],
    );
}

#[test]
fn plugin_requests_preserve_tls_symbol_and_each_explicit_access_model() {
    use forge_codegen::plugin_abi::{decode_request, encode_request};
    for model in [
        "general_dynamic",
        "local_dynamic",
        "initial_exec",
        "local_exec",
    ] {
        let module = forge_ir_llvm_parser::parse_module(&format!(
            "@state = thread_local global i32 0\n\
             define ptr @address() {{ entry: %p = tls_addr ptr @state, {model}\n ret ptr %p\n }}"
        ))
        .unwrap();
        let abi = forge_abi::AbiRegistry::new();
        let bytes = encode_request(
            &module,
            forge_ir::FuncRef::new(0),
            &CompileOptions::off(),
            &abi,
        )
        .unwrap();
        let request = decode_request(&bytes).unwrap();
        assert!(request.module_signatures);
        assert_eq!(request.module.to_binary(), module.to_binary());
        let function = request.module.get_function(request.function);
        let instruction = function
            .dfg
            .insts()
            .find(|(_, i)| i.opcode == Opcode::TlsAddr)
            .unwrap()
            .1;
        assert_eq!(
            forge_ir::TlsAddress::decode_inst(instruction, &function.dfg)
                .unwrap()
                .model
                .name(),
            model
        );
        // C 帧协议未变；独立 IR 版本变更仍必须在进入插件编译器前拒绝。
        let mut old = bytes;
        old[12..16].copy_from_slice(&19u32.to_le_bytes());
        assert!(
            decode_request(&old)
                .err()
                .unwrap()
                .contains("IR 格式版本不匹配")
        );
    }
}

#[test]
fn standalone_plugin_tls_requires_the_owned_module_symbol_table() {
    let module = forge_ir_llvm_parser::parse_module(
        "@state = thread_local global i32 0\n\
         define ptr @address() { entry: ret ptr @state\n }",
    )
    .unwrap();
    let error = forge_codegen::plugin_abi::encode_function_request(
        module.get_function(forge_ir::FuncRef::new(0)),
        None,
        &CompileOptions::off(),
        &forge_abi::AbiRegistry::new(),
    )
    .unwrap_err();
    assert!(
        error.contains("TLS") && error.contains("完整模块请求"),
        "{error}"
    );
}
