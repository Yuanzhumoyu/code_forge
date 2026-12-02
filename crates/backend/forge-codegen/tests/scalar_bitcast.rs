//! 标量位重解释使用目标搬运能力，布局顺序不影响值身份。
use forge_codegen::{CompileOptions, CompileSession};
use forge_ir as ir;
use forge_ir::TypeId;

include!("isa/declarations/scalar_bitcast.rs");

#[path = "fixtures/scalar_bitcast.rs"]
mod fixtures;

fn narrow_check<M: forge_codegen::TargetMachine>(machine: M, endian: forge_ir::Endianness) {
    use forge_codegen::{CompileContext, TargetFeatures};
    use forge_ir::{CallConvId, FunctionBuilder, FunctionSignature, TypeContext};
    use std::sync::Arc;
    let types = TypeContext::new();
    types
        .borrow_mut()
        .data_layout
        .pointer_layout
        .insert(0, (2, 2));
    types.borrow_mut().data_layout.endianness = endian;
    let mut builder = FunctionBuilder::new(
        "raw_half",
        types,
        FunctionSignature::new(&[(TypeId::I16, "bits")], &[TypeId::I16])
            .with_calling_convention(CallConvId::named("raw_half")),
    );
    let (_, params) = builder.create_entry_block();
    let value = builder.bitcast(params[0], TypeId::F16);
    let value = builder.copy(value);
    let result = builder.bitcast(value, TypeId::I16);
    builder.ret(&[result]);
    let function = builder.finish().unwrap();
    let mut registry = forge_abi::AbiRegistry::new();
    registry.insert_rules_toml("name='raw_half'\nstack_align=2\nclassify=[{when={kind='int'},do={direct={pool='input'}}}]\nret_classify=[{when={kind='int'},do={direct={pool='output'}}}]\n").unwrap();
    registry
        .insert_binding_toml(
            "isa='demo16'\nconv='raw_half'\n[pools]\ninput=['A0']\noutput=['A0']\n",
        )
        .unwrap();
    let registry = Arc::new(registry);
    let machine = Arc::new(machine);
    let session = |names: &[&str]| {
        CompileSession::from_context(Arc::new(
            CompileContext::new(
                machine.clone(),
                CompileOptions::off().with_target_features(
                    TargetFeatures::from_names(names.iter().copied()).unwrap(),
                ),
            )
            .with_abi_registry(registry.clone()),
        ))
    };
    let error = session(&[]).compile(&function).unwrap_err();
    assert_eq!(error.stage(), forge_codegen::pipeline::stage::Stage::ISel);
    assert!(error.to_string().contains("no encodable register move"));
    let compiled = session(&["bitcast.reverse16"]).compile(&function).unwrap();
    for bits in [0u64, 1, 0x8000, 0x7c00, 0x7e35, 0xffff] {
        // 独立解释夹具的指令位域；不是共用生成器的 decode/execute。
        let mut integer = [0u64; 8];
        let mut floating = [0u64; 8];
        integer[0] = bits;
        let mut saw_forward = false;
        let mut saw_reverse = false;
        let (instructions, remainder) = compiled.function.code.as_chunks::<4>();
        assert!(remainder.is_empty());
        for &bytes in instructions {
            let word = if endian == forge_ir::Endianness::Little {
                u32::from_le_bytes(bytes)
            } else {
                u32::from_be_bytes(bytes)
            };
            let dst = ((word >> 8) & 7) as usize;
            let src = ((word >> 11) & 7) as usize;
            match word & 255 {
                0 => (),
                1 => break,
                0x20 => integer[dst] = integer[src] & 0xffff,
                0x62 => floating[dst] = floating[src],
                0x63 => {
                    assert_eq!(((word >> 14) & 7) as usize, src);
                    floating[dst] = integer[src] & 0xffff;
                    saw_forward = true;
                }
                0x64 => {
                    integer[dst] = floating[src] & 0xffff;
                    saw_reverse = true;
                }
                opcode => panic!("unexpected synthetic opcode {opcode:x}"),
            }
        }
        assert!(saw_forward && saw_reverse);
        assert_eq!(integer[0], bits);
    }
}

#[test]
fn narrow_bitcasts_use_value_width_and_require_declared_capabilities() {
    narrow_check(narrow::TargetMachine::new(), forge_ir::Endianness::Little);
    narrow_check(narrow_be::TargetMachine::new(), forge_ir::Endianness::Big);
}

#[test]
fn scalar_bitcasts_compile_with_copy_block_parameters_and_forward_uses() {
    for options in [
        CompileOptions::off(),
        CompileOptions::speed(forge_opt::OptimizationLevel::O2),
    ] {
        for floating in [TypeId::F32, TypeId::F64] {
            for mode in fixtures::MODES {
                for forward in [false, true] {
                    CompileSession::new(forge_codegen::x86::TargetMachine::new())
                        .with_options(options.clone())
                        .compile(&fixtures::build("win64", floating, mode, forward))
                        .unwrap();
                    CompileSession::new(forge_codegen::arm64::TargetMachine::new())
                        .with_options(options.clone())
                        .compile(&fixtures::build("aapcs64", floating, mode, forward))
                        .unwrap();
                    CompileSession::new(forge_codegen::riscv64::TargetMachine::new())
                        .with_options(options.clone())
                        .compile(&fixtures::build("lp64d", floating, mode, forward))
                        .unwrap();
                }
            }
        }
    }
}

#[cfg(target_arch = "x86_64")]
#[test]
fn scalar_bitcasts_preserve_native_bits_and_floating_use() {
    for options in [
        CompileOptions::off(),
        CompileOptions::speed(forge_opt::OptimizationLevel::O2),
    ] {
        for floating in [TypeId::F32, TypeId::F64] {
            for mode in fixtures::MODES {
                for forward in [false, true] {
                    let compiled = CompileSession::new(forge_codegen::x86::TargetMachine::new())
                        .with_options(options.clone())
                        .compile(&fixtures::build("win64", floating, mode, forward))
                        .unwrap();
                    let memory =
                        forge_isa_runtime::ExecutableMemory::new(&compiled.function.code).unwrap();
                    // SAFETY: 独立确定的 Win64 u64 到 u64 入口；映射和完整产物保持存活。
                    let callable =
                        unsafe { memory.get_fn::<unsafe extern "win64" fn(u64) -> u64>(0) }
                            .unwrap();
                    for bits in fixtures::inputs(floating, mode) {
                        assert_eq!(
                            unsafe { callable(bits) },
                            fixtures::expected(floating, mode, bits),
                            "{floating:?}/{mode:?}/forward={forward}/{bits:016x}"
                        );
                    }
                }
            }
        }
    }
}
