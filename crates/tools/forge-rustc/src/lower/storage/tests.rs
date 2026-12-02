use super::*;

#[test]
fn low_alignment_integer_storage_preserves_endian_and_extent() {
    for bits in [8u16, 16, 32, 64] {
        for endian in [Endianness::Little, Endianness::Big] {
            for size in [2u64, 4, 8] {
                let types = TypeContext::new();
                let size_ty = types.int_ty(u32::from(bits));
                let ty = types.int_ty((size * 8) as u32);
                let mut b = FunctionBuilder::new(
                    "unaligned_integer",
                    types,
                    FunctionSignature::new(&[(TypeId::PTR, "src"), (TypeId::PTR, "dst")], &[ty]),
                );
                b.set_data_layout(crate::types::data_layout_for(bits, endian, Mangling::Elf));
                let (entry, p) = b.create_entry_block();
                b.switch_to_block(entry);
                let value = load_integer(&mut b, size_ty, p[0], ty, size, endian);
                store_integer(&mut b, size_ty, p[1], value, size, endian);
                b.ret(&[value]);
                let f = b.finish().unwrap();
                Verifier::with_ctx(f.types.clone()).verify(&f).unwrap();
                let input: Vec<u8> = (0..size).map(|i| 0xa1 + i as u8).collect();
                let expected = input.iter().enumerate().fold(0u64, |v, (i, byte)| {
                    let index = if endian == Endianness::Little {
                        i
                    } else {
                        size as usize - i - 1
                    };
                    v | (u64::from(*byte) << (index * 8))
                });
                let src = 3;
                let dst = (1u64 << (bits - 1)) + 3;
                let mut memory = HashMap::new();
                for (i, byte) in input.iter().enumerate() {
                    memory.insert(src + i as u64, *byte);
                    memory.insert(dst + i as u64, 0);
                }
                let (value, reads, writes) =
                    crate::memory_runtime::tests::execute(&f, &[src, dst], &mut memory);
                assert_eq!(value, expected);
                assert_eq!(reads, (src..src + size).collect::<Vec<_>>());
                assert_eq!(writes, (dst..dst + size).collect::<Vec<_>>());
                for (i, byte) in input.iter().enumerate() {
                    assert_eq!(memory[&(src + i as u64)], *byte);
                    assert_eq!(memory[&(dst + i as u64)], *byte);
                }
            }
        }
    }
}

/// 独立字节内存观察器覆盖高位地址、奇数长度与 ZST；缺失地址一旦访问就失败。
#[test]
fn swap_respects_object_bounds_on_all_data_models() {
    for bits in [8u16, 16, 32, 64] {
        for endian in [Endianness::Little, Endianness::Big] {
            for size in [0u64, 1, 3, 4, 9, 17] {
                let types = TypeContext::new();
                let size_ty = types.int_ty(u32::from(bits));
                let mut b = FunctionBuilder::new(
                    "swap_bytes",
                    types,
                    FunctionSignature::new(&[(TypeId::PTR, "a"), (TypeId::PTR, "b")], &[size_ty]),
                );
                b.set_data_layout(crate::types::data_layout_for(bits, endian, Mangling::Elf));
                let (entry, p) = b.create_entry_block();
                b.switch_to_block(entry);
                swap_bytes(&mut b, size_ty, p[0], p[1], size);
                let result = b.const_int(0, size_ty);
                b.ret(&[result]);
                let f = b.finish().unwrap();
                Verifier::with_ctx(f.types.clone()).verify(&f).unwrap();
                let a = 3;
                let c = (1u64 << (bits - 1)) + 3;
                let mut memory = HashMap::new();
                for i in 0..size {
                    memory.insert(a + i, 11 + i as u8);
                    memory.insert(c + i, 211 - i as u8);
                }
                let mut expected = memory.clone();
                for i in 0..size {
                    expected.insert(a + i, 211 - i as u8);
                    expected.insert(c + i, 11 + i as u8);
                }
                let (_, mut reads, mut writes) =
                    crate::memory_runtime::tests::execute(&f, &[a, c], &mut memory);
                let mut addresses: Vec<_> = expected.keys().copied().collect();
                addresses.sort_unstable();
                reads.sort_unstable();
                writes.sort_unstable();
                assert_eq!(memory, expected);
                assert_eq!(reads, addresses);
                assert_eq!(writes, addresses);
            }
        }
    }
}

#[test]
fn slots_keep_object_requirements_across_target_widths() {
    for bits in [8u16, 16, 32, 64] {
        let mut b = FunctionBuilder::new(
            "objects",
            TypeContext::new(),
            FunctionSignature::new(&[], &[]),
        );
        b.set_data_layout(crate::types::data_layout_for(
            bits,
            Endianness::Little,
            Mangling::WindowsCoff,
        ));
        b.create_entry_block();
        let mut objects = Vec::new();
        for (size, align) in [(0, 64), (3, 1), (17, 256)] {
            let p = allocate_object(&mut b, size, align).unwrap();
            objects.push((p, size, align));
        }
        assert!(allocate_object(&mut b, 1, 3).is_err());
        assert!(allocate_object(&mut b, 1, 1u64 << 32).is_err());
        b.ret(&[]);
        let f = b.finish().unwrap();
        for (p, size, align) in objects {
            let ValueDef::Inst(id, _) = f.dfg.value_data(p).def else {
                unreachable!()
            };
            let info = AllocaInfo::decode(&f.dfg.inst_data(id).immediates).unwrap();
            assert_eq!((info.count, u64::from(info.align)), (size, align));
        }
        Verifier::with_ctx(f.types.clone()).verify(&f).unwrap();
    }
}

/// 不只做自身往返：执行生产 IR，验证每个 load/store 只访问指定的一字节。
#[test]
fn bool_memory_is_one_byte_across_target_layouts() {
    for bits in [8u16, 16, 32, 64] {
        for endian in [Endianness::Little, Endianness::Big] {
            for value in [0u64, 1] {
                let mut b = FunctionBuilder::new(
                    "bool_memory",
                    TypeContext::new(),
                    FunctionSignature::new(
                        &[(TypeId::PTR, "src"), (TypeId::PTR, "dst")],
                        &[TypeId::BOOL],
                    ),
                );
                b.set_data_layout(crate::types::data_layout_for(bits, endian, Mangling::Elf));
                let (entry, params) = b.create_entry_block();
                b.switch_to_block(entry);
                let v = load_bool(&mut b, params[0]);
                store_bool(&mut b, v, params[1]);
                b.ret(&[v]);
                let f = b.finish().unwrap();
                Verifier::with_ctx(f.types.clone()).verify(&f).unwrap();
                let mut memory = [0xA7; 64];
                memory[15] = value as u8;
                let mut expected = memory;
                expected[47] = value as u8;
                let mut values: HashMap<Value, u64> = params.into_iter().zip([15, 47]).collect();
                let mut reads = Vec::new();
                let mut writes = Vec::new();
                for id in &f.dfg.block(f.entry()).inst_order {
                    let i = f.dfg.inst_data(*id);
                    let v = match i.opcode {
                        Opcode::Load => {
                            assert_eq!(f.dfg.value_type(i.results[0]), Some(TypeId::I8));
                            let at = values[&i.operands[0]] as usize;
                            reads.push(at);
                            memory[at] as u64
                        }
                        Opcode::Ireduce => values[&i.operands[0]] & 1,
                        Opcode::Uextend => values[&i.operands[0]],
                        Opcode::Store => {
                            assert_eq!(f.dfg.value_type(i.operands[0]), Some(TypeId::I8));
                            let at = values[&i.operands[1]] as usize;
                            writes.push(at);
                            memory[at] = values[&i.operands[0]] as u8;
                            continue;
                        }
                        op => panic!("unexpected opcode: {op:?}"),
                    };
                    values.insert(i.results[0], v);
                }
                assert_eq!(memory, expected);
                assert_eq!(reads, [15]);
                assert_eq!(writes, [47]);
            }
        }
    }
}
