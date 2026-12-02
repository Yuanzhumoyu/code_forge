//! 对齐填充不映射，任何漏对齐或过度读取都由字节内存模型直接拒绝。
use super::*;

#[test]
fn scalar_alignment_is_independent_of_pointer_width_endian_and_slot() {
    for bits in [8, 16, 32, 64] {
        for endian in [Endianness::Little, Endianness::Big] {
            for bytes in [2u32, 4, 8] {
                for cap in [1u32, 2, 4, 8, 16] {
                    for slot in [1u32, 2, 4, 8] {
                        let tc = TypeContext::new();
                        let ty = tc.int_ty(bytes * 8);
                        let (mut f, sites) = build(bits, endian, &[ty, TypeId::I8], tc);
                        let mut va = va(false);
                        va.fields = vec![VaField {
                            name: "cursor".into(),
                            offset: 0,
                            size: bits / 8,
                        }];
                        va.arg_rules.int.step = slot;
                        va.arg_rules.int.align = VaArgAlign::Capped { max: cap };
                        expand(&mut f, &sites, &va);
                        let origin = (1u64 << (bits - 1)) + 1;
                        let alignment = u64::from(bytes.min(cap));
                        let start = origin.div_ceil(alignment) * alignment;
                        let tail = start + u64::from(bytes.div_ceil(slot) * slot);
                        let expected = 0x8172_6354_4536_2718 & (u64::MAX >> (64 - bytes * 8));
                        let mut memory = HashMap::new();
                        write(&mut memory, 1, origin, bits / 8, endian);
                        write(&mut memory, start, expected, bytes, endian);
                        write(&mut memory, tail, 0x5b, 1, endian);
                        let values = execute(&f, &mut memory);
                        assert_eq!(values[&sites[0].1], expected);
                        assert_eq!(values[&sites[1].1], 0x5b);
                        assert_eq!(read(&memory, 1, bits / 8, endian), tail + u64::from(slot));
                    }
                }
            }
        }
    }
}

#[test]
fn saved_and_overflow_scalar_placements_are_independent() {
    use forge_abi::plan::SlotPlacement::{LeastSignificant, Start};
    // 只映射两个载体的有效字节，不填充槽头、槽尾。先从最后一个保存槽取参，
    // 再从独立步长的溢出区取参；读取起点和两条游标的最终位置分别断言。
    for bits in [8, 16, 32, 64] {
        for endian in [Endianness::Little, Endianness::Big] {
            for saved in [Start, LeastSignificant] {
                for overflow in [Start, LeastSignificant] {
                    for (ty, indirect, bytes) in [
                        (TypeId::I32, false, 4),
                        (TypeId::F64, false, 8),
                        (TypeId::I64, true, bits / 8),
                    ] {
                        let (mut f, sites) = build(bits, endian, &[ty, ty], TypeContext::new());
                        let mut va = va(true);
                        va.fields = [(0, 1), (8, bits / 8), (16, bits / 8)]
                            .into_iter()
                            .map(|(offset, size)| VaField {
                                name: format!("f{offset}"),
                                offset,
                                size,
                            })
                            .collect();
                        let rule = VaArgRule {
                            cursor: 0,
                            base: Some(1),
                            overflow: Some(2),
                            limit: 16,
                            step: 16,
                            overflow_step: 8,
                            slot_placement: saved,
                            overflow_placement: overflow,
                            passing: if indirect {
                                VaArgPassing::Indirect
                            } else {
                                VaArgPassing::Inline
                            },
                            ..va.arg_rules.int
                        };
                        va.arg_rules.int = rule;
                        va.arg_rules.float = rule;
                        expand(&mut f, &sites, &va);
                        let mut memory = HashMap::new();
                        write(&mut memory, 1, 0, 1, endian);
                        write(&mut memory, 9, 96, bits / 8, endian);
                        write(&mut memory, 17, 128, bits / 8, endian);
                        let expected = [0x8123_4567, 0xcd23_6841];
                        for (i, (base, step, placement)) in [(96, 16, saved), (128, 8, overflow)]
                            .into_iter()
                            .enumerate()
                        {
                            let addr = base
                                + if endian == Endianness::Big && placement == LeastSignificant {
                                    u64::from(step - bytes)
                                } else {
                                    0
                                };
                            if indirect {
                                let pointee = 160 + i as u64 * 8;
                                write(&mut memory, addr, pointee, bytes, endian);
                                write(&mut memory, pointee, expected[i], 8, endian);
                            } else {
                                write(&mut memory, addr, expected[i], bytes, endian);
                            }
                        }
                        let values = execute(&f, &mut memory);
                        assert_eq!([values[&sites[0].1], values[&sites[1].1]], expected);
                        assert_eq!(read(&memory, 1, 1, endian), 16);
                        assert_eq!(read(&memory, 17, bits / 8, endian), 136);
                    }
                }
            }
        }
    }
}
