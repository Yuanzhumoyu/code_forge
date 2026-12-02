use super::*;

/// 执行真实发射的字段访存，外部字节模型按目标端序读写并记录访问位置。
/// 整个缓冲区前后及字段间隙都参与比对，不能用“读回刚写入的值”掩盖同样的偏移错误。
#[test]
fn pointer_fields_preserve_target_width_endian_and_padding() {
    for bits in [8u16, 16, 32, 64, 128] {
        for endian in [Endianness::Little, Endianness::Big] {
            let width = usize::from(bits / 8);
            for offset in [width, 16] {
                let types = TypeContext::new();
                let size_ty = types.int_ty(u32::from(bits));
                for metadata_ty in [size_ty, TypeId::PTR] {
                    let mut b = FunctionBuilder::new(
                        "pointer_fields",
                        types.clone(),
                        FunctionSignature::new(
                            &[(TypeId::PTR, "src"), (TypeId::PTR, "dst")],
                            &[metadata_ty],
                        ),
                    );
                    b.set_data_layout(crate::types::data_layout_for(bits, endian, Mangling::Elf));
                    let (entry, p) = b.create_entry_block();
                    b.switch_to_block(entry);
                    let layout = PointerLayout {
                        metadata_offset: offset as u64,
                        metadata_ty,
                    };
                    let data = b.load(p[0], TypeId::PTR);
                    let metadata = layout.load(&mut b, size_ty, p[0]);
                    layout.store(&mut b, size_ty, p[1], data, metadata);
                    b.ret(&[metadata]);
                    let f = b.finish().unwrap();
                    Verifier::with_ctx(f.types.clone()).verify(&f).unwrap();
                    let mask = u128::MAX >> (128 - bits);
                    let pointer = mask - 7;
                    let meta = mask - 19;
                    let mut memory = [0xA7u8; 128];
                    for (at, value) in [(8, pointer), (8 + offset, meta)] {
                        let encoded = if endian == Endianness::Little {
                            value.to_le_bytes()
                        } else {
                            value.to_be_bytes()
                        };
                        memory[at..at + width].copy_from_slice(if endian == Endianness::Little {
                            &encoded[..width]
                        } else {
                            &encoded[16 - width..]
                        });
                    }
                    let mut expected = memory;
                    expected[72..72 + width].copy_from_slice(&memory[8..8 + width]);
                    expected[72 + offset..72 + offset + width]
                        .copy_from_slice(&memory[8 + offset..8 + offset + width]);
                    let mut values: HashMap<Value, u128> = p.into_iter().zip([8, 72]).collect();
                    let block = f.dfg.block(f.entry());
                    let mut reads = Vec::new();
                    let mut writes = Vec::new();
                    for id in &block.inst_order {
                        let inst = f.dfg.inst_data(*id);
                        let args: Vec<_> = inst.operands.iter().map(|v| values[v]).collect();
                        let result = match inst.opcode {
                            Opcode::Iconst => f
                                .constants
                                .as_i64(inst.immediates[0].as_const().unwrap())
                                .unwrap() as u128,
                            Opcode::GetElementPtr => args[0].wrapping_add(args[1]) & mask,
                            Opcode::Load => {
                                let ty = f.dfg.value_type(inst.results[0]).unwrap();
                                assert_eq!(
                                    f.types.borrow().scalar_bits(ty).unwrap(),
                                    u32::from(bits)
                                );
                                let at = args[0] as usize;
                                reads.extend(at..at + width);
                                let bytes = &memory[at..at + width];
                                if endian == Endianness::Little {
                                    bytes.iter().rev().fold(0, |v, x| (v << 8) | u128::from(*x))
                                } else {
                                    bytes.iter().fold(0, |v, x| (v << 8) | u128::from(*x))
                                }
                            }
                            Opcode::Store => {
                                let ty = f.dfg.value_type(inst.operands[0]).unwrap();
                                assert_eq!(
                                    f.types.borrow().scalar_bits(ty).unwrap(),
                                    u32::from(bits)
                                );
                                let at = args[1] as usize;
                                writes.extend(at..at + width);
                                let bytes = if endian == Endianness::Little {
                                    args[0].to_le_bytes()
                                } else {
                                    args[0].to_be_bytes()
                                };
                                memory[at..at + width].copy_from_slice(
                                    if endian == Endianness::Little {
                                        &bytes[..width]
                                    } else {
                                        &bytes[16 - width..]
                                    },
                                );
                                continue;
                            }
                            op => panic!("unexpected pointer opcode: {op:?}"),
                        };
                        values.insert(inst.results[0], result);
                    }
                    assert_eq!(
                        values[&f.dfg.inst_data(block.terminator()).operands[0]],
                        meta
                    );
                    assert_eq!(memory, expected);
                    assert_eq!(
                        reads,
                        (8..8 + width)
                            .chain(8 + offset..8 + offset + width)
                            .collect::<Vec<_>>()
                    );
                    assert_eq!(
                        writes,
                        (72..72 + width)
                            .chain(72 + offset..72 + offset + width)
                            .collect::<Vec<_>>()
                    );
                }
            }
        }
    }
}
