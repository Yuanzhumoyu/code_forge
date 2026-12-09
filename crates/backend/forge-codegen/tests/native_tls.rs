//! ELF LP64 四模型的真实取址代码；固定 ABI 槽不能被直接构造为其他寄存器。
use forge_codegen::object::{Architecture, BinaryFormat, Endianness, TargetConfig};
use forge_codegen::{CompileOptions, CompileSession, RelocKind, SymbolRef, x86};
use forge_ir::{FuncRef, TlsRelocationKind as T};
use std::sync::Arc;

fn options() -> CompileOptions {
    CompileOptions::off().with_object_target(Some(Arc::new(
        TargetConfig::new(BinaryFormat::Elf, Architecture::X86_64, Endianness::Little).unwrap(),
    )))
}

#[test]
fn four_models_keep_distinct_relocations_runtime_identity_and_canonical_sequences() {
    for (model, expected) in [
        ("general_dynamic", vec![T::GotDynamicIndex]),
        ("local_dynamic", vec![T::GotModuleIndex, T::ModuleOffset]),
        ("initial_exec", vec![T::GotThreadOffset]),
        ("local_exec", vec![T::ThreadOffset]),
    ] {
        let module = forge_ir_llvm_parser::parse_module(&format!(
            "@state = thread_local global i64 17\n\
             define sysv64 ptr @address() {{ entry: %p = tls_addr ptr @state, {model}\n ret ptr %p\n }}"
        )).unwrap();
        let compiled = CompileSession::new(x86::TargetMachine::new())
            .with_options(options())
            .compile_module(&module)
            .unwrap();
        let body = &compiled.iter_units().next().unwrap().artifact.function;
        let actual: Vec<_> = body
            .relocations
            .iter()
            .filter_map(|r| {
                if let RelocKind::Tls { kind, .. } = r.kind {
                    Some(kind)
                } else {
                    None
                }
            })
            .collect();
        assert_eq!(actual, expected, "{model}");
        for relocation in &body.relocations {
            match relocation.kind {
                RelocKind::Tls { .. } => assert!(matches!(relocation.symbol, SymbolRef::Global(_))),
                _ => assert_eq!(
                    relocation.symbol,
                    SymbolRef::Runtime("__tls_get_addr".into())
                ),
            }
        }
        if model.ends_with("dynamic") {
            let first = &body.relocations[0];
            let call = &body.relocations[1];
            let prefix: &[u8] = if model == "general_dynamic" {
                &[0x66, 0x48, 0x8d, 0x3d]
            } else {
                &[0x48, 0x8d, 0x3d]
            };
            assert_eq!(
                &body.code[first.offset - prefix.len()..first.offset],
                prefix
            );
            let call_prefix: &[u8] = if model == "general_dynamic" {
                &[0x66, 0x66, 0x48, 0xe8]
            } else {
                &[0xe8]
            };
            assert_eq!(&body.code[first.offset + 4..call.offset], call_prefix);
            assert_eq!(call.kind, RelocKind::relative(4, -4));
        }
    }
}

#[test]
fn helper_call_uses_sysv64_even_inside_a_win64_function() {
    // 宿主函数的保存义务和被调方的破坏集不同；跨约定必须保护 RDI/RSI 及向量保存槽。
    let module = forge_ir_llvm_parser::parse_module(
        "@state = thread_local global i64 17\n\
         define win64 ptr @address() { entry: ret ptr @state\n }",
    )
    .unwrap();
    let compiled = CompileSession::new(x86::TargetMachine::new())
        .with_options(options())
        .compile_module(&module)
        .unwrap();
    let body = &compiled.iter_units().next().unwrap().artifact.function;
    assert!(
        body.relocations
            .iter()
            .any(|r| r.symbol == SymbolRef::Runtime("__tls_get_addr".into()))
    );
    assert_eq!(
        module
            .get_function(FuncRef::new(0))
            .calling_convention
            .name(),
        Some("win64")
    );
}

#[test]
fn fixed_accumulator_operands_reject_other_physical_registers() {
    for reg in [x86::Reg::RCX, x86::Reg::RDI] {
        assert!(
            x86::encode(&x86::Inst::TlsThreadPointer {
                dst: reg,
                address: 0
            })
            .is_err()
        );
        assert!(
            x86::encode(&x86::Inst::TlsThreadOffset {
                base: reg,
                offset: 0
            })
            .is_err()
        );
    }
    let bytes = x86::encode(&x86::Inst::TlsThreadPointer {
        dst: x86::Reg::RAX,
        address: 0,
    })
    .unwrap();
    assert_eq!(bytes, [0x64, 0x48, 0xa1, 0, 0, 0, 0, 0, 0, 0, 0]);
}

#[test]
fn canonical_tls_prefixes_survive_decoder_roundtrip() {
    // 链接松弛依赖前缀的数量和顺序，解码为普通 call/lea 后不能丢掉它们。
    for inst in [
        x86::Inst::TlsThreadOffset {
            base: x86::Reg::RAX,
            offset: 0,
        },
        x86::Inst::TlsModuleOffset {
            base: x86::Reg::RAX,
            offset: 0,
        },
        x86::Inst::TlsThreadPointer {
            dst: x86::Reg::RAX,
            address: 0,
        },
        x86::Inst::TlsGdIndex {
            dst: x86::Reg::RDI,
            offset: 17,
        },
        x86::Inst::TlsGdCall {
            arg: x86::Reg::RDI,
            result: x86::Reg::RAX,
            resolver: 19,
        },
        x86::Inst::TlsLdCall {
            arg: x86::Reg::RDI,
            result: x86::Reg::RAX,
            resolver: 19,
        },
    ] {
        let bytes = x86::encode(&inst).unwrap();
        let (decoded, length) = x86::decode(&bytes).unwrap();
        assert_eq!(length, bytes.len());
        assert_eq!(x86::encode(&decoded).unwrap(), bytes, "{inst:?}");
    }
}
