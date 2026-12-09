//! AArch64 原生 TLS 按四模型保持独立链接位置，辅助调用与线程指针来自目标契约。
use forge_codegen::object::{Architecture, BinaryFormat, Endianness, TargetConfig};
use forge_codegen::{CompileOptions, CompileSession, SymbolRef, arm64};
use forge_ir::TlsRelocationKind as T;
use std::sync::Arc;

fn compile(model: &str) -> forge_codegen::CompiledModule {
    let source = format!(
        "@state = thread_local hidden global i64 17\n\
         define aapcs64 ptr @address() {{ entry: %p = tls_addr ptr @state, {model}\n ret ptr %p\n }}"
    );
    let module = forge_ir_llvm_parser::parse_module(&source).unwrap();
    let target =
        TargetConfig::new(BinaryFormat::Elf, Architecture::Aarch64, Endianness::Little).unwrap();
    CompileSession::new(arm64::TargetMachine::new())
        .with_options(CompileOptions::off().with_object_target(Some(Arc::new(target))))
        .compile_module(&module)
        .unwrap()
}

#[test]
fn four_models_keep_descriptor_module_offset_and_thread_pointer_contracts() {
    for (model, expected) in [
        (
            "general_dynamic",
            vec![
                T::GotDescriptor,
                T::GotDescriptor,
                T::GotDescriptor,
                T::DescriptorCall,
            ],
        ),
        (
            "local_dynamic",
            vec![
                T::GotDescriptor,
                T::GotDescriptor,
                T::GotDescriptor,
                T::DescriptorCall,
                T::ModuleOffset,
                T::ModuleOffset,
            ],
        ),
        ("initial_exec", vec![T::GotThreadOffset, T::GotThreadOffset]),
        ("local_exec", vec![T::ThreadOffset, T::ThreadOffset]),
    ] {
        let compiled = compile(model);
        let body = &compiled.iter_units().next().unwrap().artifact.function;
        let positions: Vec<_> = body
            .relocations
            .iter()
            .filter_map(|r| r.kind.tls_kind())
            .collect();
        assert_eq!(positions, expected, "{model}");
        for relocation in &body.relocations {
            if relocation.kind.tls_kind().is_some() {
                if model == "local_dynamic"
                    && matches!(
                        relocation.kind.tls_kind(),
                        Some(T::GotDescriptor | T::DescriptorCall)
                    )
                {
                    assert_eq!(
                        relocation.symbol,
                        SymbolRef::Runtime("_TLS_MODULE_BASE_".into())
                    );
                } else {
                    assert!(matches!(relocation.symbol, SymbolRef::Global(_)));
                }
                assert_eq!(relocation.offset % 4, 0);
            }
            assert!(relocation.kind.tls_kind().is_some());
            assert_eq!(relocation.kind.width_bytes(), 4);
        }
        if model.ends_with("dynamic") {
            // 描述符四条序列连续；随后使用真实目标线程指针兑现辅助调用的偏移返回值。
            assert_eq!(body.relocations[1].offset, body.relocations[0].offset + 4);
            assert_eq!(body.relocations[2].offset, body.relocations[0].offset + 8);
            let call = body.relocations[0].offset + 12;
            assert_eq!(body.relocations[3].offset, call);
            assert_eq!(&body.code[call..call + 4], &0xd63f0020u32.to_le_bytes());
            assert_eq!(&body.code[call + 4..call + 8], &0xd53bd041u32.to_le_bytes());
            assert_eq!(
                &body.code[call + 8..call + 12],
                &0x8b010000u32.to_le_bytes()
            );
        }
    }
}

#[test]
fn thread_pointer_encoding_uses_tpidr_el0_and_keeps_destination() {
    for (register, word) in [
        (arm64::Reg::X0, 0xd53bd040u32),
        (arm64::Reg::X9, 0xd53bd049),
    ] {
        let bytes = arm64::encode(&arm64::Inst::TlsThreadPointer { dst: register }).unwrap();
        assert_eq!(bytes, word.to_le_bytes());
        let (decoded, length) = arm64::decode(&bytes).unwrap();
        assert_eq!(length, 4);
        assert_eq!(arm64::encode(&decoded).unwrap(), bytes);
    }
}

#[test]
fn dynamic_argument_and_result_slots_reject_other_physical_registers() {
    assert!(
        arm64::encode(&arm64::Inst::TlsDescPage {
            dst: arm64::Reg::X1,
            offset: 0
        })
        .is_err()
    );
    assert!(
        arm64::encode(&arm64::Inst::TlsDescAdd {
            dst: arm64::Reg::X0,
            src: arm64::Reg::X1,
            offset: 0
        })
        .is_err()
    );
    assert!(
        arm64::encode(&arm64::Inst::TlsDescLoad {
            dst: arm64::Reg::X0,
            base: arm64::Reg::X0,
            offset: 0
        })
        .is_err()
    );
    assert!(
        arm64::encode(&arm64::Inst::TlsDescCall {
            symbol: 0,
            resolver: arm64::Reg::X0
        })
        .is_err()
    );
}
