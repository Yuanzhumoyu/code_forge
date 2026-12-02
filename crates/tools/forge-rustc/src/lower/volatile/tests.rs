use super::*;

/// 稀疏内存只映射对象自身，额外读写立即失败；高地址检验目标指针宽度。
#[test]
fn volatile_object_transfer_obeys_extent_on_all_data_models() {
    for bits in [8u16, 16, 32, 64] {
        for endian in [Endianness::Little, Endianness::Big] {
            for size in [0u64, 1, 3, 17, 63] {
                for store in [false, true] {
                    let types = TypeContext::new();
                    let size_ty = types.int_ty(u32::from(bits));
                    let mut b = FunctionBuilder::new(
                        "volatile_bytes",
                        types,
                        FunctionSignature::new(
                            &[(TypeId::PTR, "src"), (TypeId::PTR, "dst")],
                            &[size_ty],
                        ),
                    );
                    b.set_data_layout(crate::types::data_layout_for(bits, endian, Mangling::Elf));
                    let (entry, args) = b.create_entry_block();
                    b.switch_to_block(entry);
                    transfer_bytes(&mut b, size_ty, args[1], args[0], size, store);
                    let zero = b.const_int(0, size_ty);
                    b.ret(&[zero]);
                    let f = b.finish().unwrap();
                    Verifier::with_ctx(f.types.clone()).verify(&f).unwrap();
                    for (_, inst) in f.dfg.insts() {
                        match inst.opcode {
                            Opcode::Load => assert_eq!(inst.mem_flags.is_volatile(), !store),
                            Opcode::Store => assert_eq!(inst.mem_flags.is_volatile(), store),
                            Opcode::GetElementPtr => {
                                assert_eq!(f.dfg.value_type(inst.operands[1]), Some(size_ty))
                            }
                            _ => {}
                        }
                    }
                    let src = 3;
                    let dst = (1u64 << (bits - 1)) + 3;
                    let mut memory = HashMap::new();
                    for i in 0..size {
                        memory.insert(src + i, (i * 37 + 11) as u8);
                        memory.insert(dst + i, 0);
                    }
                    let (_, reads, writes) =
                        crate::memory_runtime::tests::execute(&f, &[src, dst], &mut memory);
                    assert_eq!(reads, (src..src + size).collect::<Vec<_>>());
                    assert_eq!(writes, (dst..dst + size).collect::<Vec<_>>());
                    for i in 0..size {
                        assert_eq!(memory[&(dst + i)], (i * 37 + 11) as u8);
                    }
                }
            }
        }
    }
}

#[test]
fn scalar_volatile_uses_storage_width_including_bool_and_pointer() {
    for bits in [8u16, 16, 32, 64] {
        for endian in [Endianness::Little, Endianness::Big] {
            for ty in [
                TypeId::BOOL,
                TypeId::I8,
                TypeId::I16,
                TypeId::I32,
                TypeId::I64,
                TypeId::I128,
                TypeId::PTR,
                TypeId::F32,
                TypeId::F64,
            ] {
                let mut b = FunctionBuilder::new(
                    "volatile_scalar",
                    TypeContext::new(),
                    FunctionSignature::new(&[(TypeId::PTR, "address")], &[ty]),
                );
                b.set_data_layout(crate::types::data_layout_for(bits, endian, Mangling::Elf));
                let (entry, args) = b.create_entry_block();
                b.switch_to_block(entry);
                let value = load_scalar(&mut b, args[0], ty);
                // 未使用结果的读取、随后被覆盖的写入均必须留下，不能只验证最终值。
                let _unused = load_scalar(&mut b, args[0], ty);
                store_scalar(&mut b, value, args[0], ty);
                store_scalar(&mut b, value, args[0], ty);
                b.ret(&[value]);
                let mut f = b.finish().unwrap();
                code_forge::optimize::PassManager::for_level(
                    code_forge::prelude::OptimizationLevel::O2,
                )
                .run_on_function(&mut f)
                .unwrap();
                Verifier::with_ctx(f.types.clone()).verify(&f).unwrap();
                let accesses: Vec<_> = f
                    .dfg
                    .insts()
                    .filter(|(_, i)| {
                        matches!(
                            i.opcode,
                            Opcode::Load | Opcode::Store | Opcode::Fload | Opcode::Fstore
                        )
                    })
                    .collect();
                assert_eq!(accesses.len(), 4);
                for (_, i) in accesses {
                    assert_eq!(i.mem_flags, MemFlags::VOLATILE);
                    let value = i.results.first().copied().unwrap_or(i.operands[0]);
                    assert_eq!(
                        f.dfg.value_type(value),
                        Some(if ty == TypeId::BOOL { TypeId::I8 } else { ty })
                    );
                }
            }
        }
    }
}
