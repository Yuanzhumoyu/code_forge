use super::*;

/// 执行生产物化函数的 IR；期望值直接来自整数的标准端序编码，前后 canary
/// 一并比较。窄地址目标也写 128 位值，避免把指针宽度误用为值宽度。
#[test]
fn scalar_storage_respects_target_endian_width_and_exact_extent() {
    let bits = 0xfedc_ba98_7654_3210_efcd_ab89_6745_2301u128;
    for pointer_bits in [8u16, 16, 32, 64] {
        for endian in [Endianness::Little, Endianness::Big] {
            for size in 1..=16usize {
                let types = TypeContext::new();
                let size_ty = types.int_ty(u32::from(pointer_bits));
                let mut b = FunctionBuilder::new(
                    "constant_storage",
                    types,
                    FunctionSignature::new(&[(TypeId::PTR, "dst")], &[]),
                );
                b.set_data_layout(crate::types::data_layout_for(
                    pointer_bits,
                    endian,
                    Mangling::Elf,
                ));
                let (entry, p) = b.create_entry_block();
                b.switch_to_block(entry);
                store_integer_bytes(
                    &mut b,
                    size_ty,
                    p[0],
                    bits,
                    size as u64,
                    if endian == Endianness::Little {
                        rustc_abi::Endian::Little
                    } else {
                        rustc_abi::Endian::Big
                    },
                );
                b.ret(&[]);
                let f = b.finish().unwrap();
                Verifier::with_ctx(f.types.clone()).verify(&f).unwrap();
                let mut memory = [0xA7u8; 64];
                let mut expected = memory;
                let bytes = if endian == Endianness::Little {
                    bits.to_le_bytes()
                } else {
                    bits.to_be_bytes()
                };
                expected[31..31 + size].copy_from_slice(if endian == Endianness::Little {
                    &bytes[..size]
                } else {
                    &bytes[16 - size..]
                });
                let mut values = HashMap::from([(p[0], 31u64)]);
                let mut writes = Vec::new();
                for id in &f.dfg.block(f.entry()).inst_order {
                    let inst = f.dfg.inst_data(*id);
                    let result = match inst.opcode {
                        Opcode::Iconst => f
                            .constants
                            .as_i64(inst.immediates[0].as_const().unwrap())
                            .unwrap() as u64,
                        Opcode::GetElementPtr => {
                            assert_eq!(f.dfg.value_type(inst.operands[1]), Some(size_ty));
                            values[&inst.operands[0]] + values[&inst.operands[1]]
                        }
                        Opcode::Store => {
                            assert_eq!(f.dfg.value_type(inst.operands[0]), Some(TypeId::I8));
                            let at = values[&inst.operands[1]] as usize;
                            writes.push(at);
                            memory[at] = values[&inst.operands[0]] as u8;
                            continue;
                        }
                        op => panic!("unexpected constant opcode: {op:?}"),
                    };
                    values.insert(inst.results[0], result);
                }
                assert_eq!(
                    memory, expected,
                    "pointer={pointer_bits} endian={endian:?} size={size}"
                );
                assert_eq!(writes, (31..31 + size).collect::<Vec<_>>());
            }
        }
    }
}
