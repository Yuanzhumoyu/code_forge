use super::*;

fn mask(bits: u32) -> u128 {
    u128::MAX >> (128 - bits)
}

// 只解释整数转换和计数规范化；值始终按其 IR 类型截断，不用宿主指针宽度。
fn execute(f: &Function, input: &[u128]) -> u128 {
    let mut values: HashMap<_, _> = f
        .dfg
        .block_param_values(f.entry())
        .iter()
        .copied()
        .zip(input.iter().copied())
        .collect();
    let block = f.dfg.block(f.entry());
    for id in block.inst_order.iter().copied().chain([block.terminator()]) {
        let inst = f.dfg.inst_data(id);
        let args: Vec<_> = inst.operands.iter().map(|v| values[v]).collect();
        let result = match inst.opcode {
            Opcode::Iconst => f
                .constants
                .as_i64(inst.immediates[0].as_const().unwrap())
                .unwrap() as u128,
            Opcode::Band => args[0] & args[1],
            Opcode::Ireduce | Opcode::Uextend => args[0],
            Opcode::Sextend => {
                let bits = f
                    .types
                    .scalar_bits(f.dfg.value_type(inst.operands[0]).unwrap())
                    .unwrap();
                if args[0] & (1 << (bits - 1)) != 0 {
                    args[0] | !mask(bits)
                } else {
                    args[0]
                }
            }
            Opcode::Ret => return args[0],
            op => panic!("unexpected integer observer operation: {op:?}"),
        };
        let value = inst.results[0];
        let bits = f
            .types
            .scalar_bits(f.dfg.value_type(value).unwrap())
            .unwrap();
        values.insert(value, result & mask(bits));
    }
    panic!("missing return");
}

#[test]
fn integer_casts_preserve_exact_bits_in_every_target_layout() {
    for pointer_bits in [8u16, 16, 32, 64, 128] {
        for endian in [Endianness::Little, Endianness::Big] {
            for src_bits in [1, 8, 16, 24, 32, 48, 64, 128] {
                for dst_bits in [1, 8, 16, 24, 32, 48, 64, 128] {
                    for signed in [false, true] {
                        let types = TypeContext::new();
                        let src = types.int_ty(src_bits);
                        let dst = types.int_ty(dst_bits);
                        let mut b = FunctionBuilder::new(
                            "cast",
                            types,
                            FunctionSignature::new(&[(src, "value")], &[dst]),
                        );
                        b.set_data_layout(crate::types::data_layout_for(
                            pointer_bits,
                            endian,
                            Mangling::Elf,
                        ));
                        let (entry, p) = b.create_entry_block();
                        b.switch_to_block(entry);
                        let result = cast(&mut b, p[0], dst, signed).unwrap();
                        b.ret(&[result]);
                        let f = b.finish().unwrap();
                        Verifier::with_ctx(f.types.clone()).verify(&f).unwrap();
                        for input in [
                            0,
                            1,
                            mask(src_bits),
                            mask(src_bits) >> 1,
                            1 << (src_bits - 1),
                        ] {
                            // 独立按二进制补码解释数值，再截成目标位图。
                            let signed_value =
                                ((input << (128 - src_bits)) as i128) >> (128 - src_bits);
                            let expected =
                                if signed { signed_value as u128 } else { input } & mask(dst_bits);
                            assert_eq!(
                                execute(&f, &[input]),
                                expected,
                                "pointer={pointer_bits} src={src_bits} dst={dst_bits} signed={signed}"
                            );
                        }
                    }
                }
            }
        }
    }
}

#[test]
fn shift_count_retains_its_own_width_and_unsigned_bits() {
    for value_bits in [8, 16, 32, 64, 128] {
        for count_bits in [8, 16, 32, 64, 128] {
            for unchecked in [false, true] {
                let types = TypeContext::new();
                let value_ty = types.int_ty(value_bits);
                let count_ty = types.int_ty(count_bits);
                let mut b = FunctionBuilder::new(
                    "count",
                    types,
                    FunctionSignature::new(
                        &[(value_ty, "value"), (count_ty, "count")],
                        &[count_ty],
                    ),
                );
                let (entry, p) = b.create_entry_block();
                b.switch_to_block(entry);
                let result = shift_count(&mut b, p[0], p[1], unchecked);
                b.ret(&[result]);
                let f = b.finish().unwrap();
                Verifier::with_ctx(f.types.clone()).verify(&f).unwrap();
                for count in [0, 1, 7, 127, mask(count_bits), (1 << (count_bits - 1)) + 3] {
                    let expected = if unchecked {
                        count
                    } else {
                        count % u128::from(value_bits)
                    };
                    assert_eq!(execute(&f, &[0, count]), expected);
                }
            }
        }
    }
}
