//! Synthetic narrow-address execution: instruction endian and data endian are both observable.
use forge_codegen::{CompileContext, CompileOptions, CompileSession, TargetMachine};
use forge_ir::{
    CallConvId, Endianness, FunctionBuilder, FunctionSignature, ParamAttributes, TypeContext,
    TypeId,
};
use std::sync::Arc;

include!("isa/declarations/hidden_sret_narrow.rs");

fn check<M: TargetMachine + 'static>(machine: M, endian: Endianness) {
    let mut registry = forge_abi::AbiRegistry::new();
    registry.insert_rules_toml("name='narrow_result'\nstack_align=2\nstack={slot_bytes=2}\nclassify=[{when={kind='int'},do={direct={pool='value'}}}]\n[hidden]\nsret=[{inreg=true,when={size_le=2},input={kind='fixed',pool='address'},echo={pool='reply'}}]").unwrap();
    registry.insert_binding_toml("isa='demo16'\nconv='narrow_result'\n[pools]\nvalue=['A0']\naddress=['A2']\nreply=['A3']").unwrap();
    let machine = Arc::new(machine);
    let registry = Arc::new(registry);
    for options in [
        CompileOptions::off(),
        CompileOptions::speed(forge_opt::OptimizationLevel::O2),
    ] {
        for position in 0..2 {
            let types = TypeContext::new();
            types
                .borrow_mut()
                .data_layout
                .pointer_layout
                .insert(0, (2, 2));
            types.borrow_mut().data_layout.endianness = endian;
            let mut params = vec![(TypeId::I16, "value")];
            params.insert(position, (TypeId::PTR, "output"));
            let mut builder = FunctionBuilder::new(
                "write",
                types,
                FunctionSignature::new(&params, &[])
                    .with_calling_convention(CallConvId::named("narrow_result")),
            );
            let (_, args) = builder.create_entry_block();
            builder.store(args[1 - position], args[position]);
            builder.ret(&[]);
            let mut function = builder.finish().unwrap();
            function.param_attrs = vec![ParamAttributes::default(); 2];
            function.param_attrs[position] = ParamAttributes {
                sret: Some(TypeId::I16),
                inreg: true,
                ..Default::default()
            };
            let context = Arc::new(CompileContext::new_with_abi(
                machine.clone(),
                options.clone(),
                registry.clone(),
            ));
            let compiled = CompileSession::from_context(context)
                .compile(&function)
                .unwrap();
            assert!(compiled.function.relocations.is_empty());
            for value in [0, 1, 0x80fe, u16::MAX] {
                let pointer = 0x8124u16;
                let mut regs = [0u16; 8];
                regs[0] = value;
                regs[2] = pointer;
                regs[6] = 0xf000;
                regs[7] = 0xf000;
                let mut memory = vec![0xa5; 65536];
                let (instructions, remainder) = compiled.function.code.as_chunks::<4>();
                assert!(remainder.is_empty());
                for &bytes in instructions {
                    let word = if endian == Endianness::Little {
                        u32::from_le_bytes(bytes)
                    } else {
                        u32::from_be_bytes(bytes)
                    };
                    let dst = ((word >> 8) & 7) as usize;
                    let src = ((word >> 11) & 7) as usize;
                    let immediate = ((word >> 16) as u8 as i8) as i16 as u16;
                    match word & 255 {
                        0 => (),
                        1 => break,
                        0x20 => regs[dst] = regs[src],
                        0x21 => regs[dst] = immediate,
                        0x40 => regs[dst] = regs[src].wrapping_sub(immediate),
                        0x41 => regs[dst] = regs[src].wrapping_add(immediate),
                        0x30 | 0x31 => {
                            let address = usize::from(regs[src].wrapping_add(immediate));
                            if word & 255 == 0x30 {
                                let bytes = memory[address..address + 2].try_into().unwrap();
                                regs[dst] = if endian == Endianness::Little {
                                    u16::from_le_bytes(bytes)
                                } else {
                                    u16::from_be_bytes(bytes)
                                };
                            } else {
                                let bytes = if endian == Endianness::Little {
                                    regs[dst].to_le_bytes()
                                } else {
                                    regs[dst].to_be_bytes()
                                };
                                memory[address..address + 2].copy_from_slice(&bytes);
                            }
                        }
                        opcode => panic!("unexpected narrow instruction {opcode:x}"),
                    }
                }
                let address = usize::from(pointer);
                let expected = if endian == Endianness::Little {
                    value.to_le_bytes()
                } else {
                    value.to_be_bytes()
                };
                assert_eq!(&memory[address..address + 2], &expected);
                assert_eq!(&memory[address - 2..address], &[0xa5; 2]);
                assert_eq!(&memory[address + 2..address + 4], &[0xa5; 2]);
                assert_eq!(regs[3], pointer, "echo must preserve all 16 address bits");
            }
        }
    }
}

#[test]
fn narrow_sret_executes_full_addresses_and_data_in_both_endians() {
    check(narrow::TargetMachine::new(), Endianness::Little);
    check(narrow_be::TargetMachine::new(), Endianness::Big);
}
