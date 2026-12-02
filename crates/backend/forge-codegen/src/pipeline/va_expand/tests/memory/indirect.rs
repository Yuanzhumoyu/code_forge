//! 独立布置参数槽和副本，只映射有效字节；指针的大小与对齐分别变化。
use super::*;

#[test]
fn scalar_threshold_pointer_alignment_and_stride_are_independent() {
    for bits in [8, 16, 32, 64] {
        for endian in [Endianness::Little, Endianness::Big] {
            for pointer_align in [1, 2, 4, 8] {
                for bytes in [2u32, 4, 8] {
                    for threshold in [bytes - 1, bytes] {
                        for slot in [1u32, 2, 4, 8] {
                            let tc = TypeContext::new();
                            let ty = tc.int_ty(bytes * 8);
                            let (mut f, sites) = build(bits, endian, &[ty, TypeId::I8], tc);
                            f.types
                                .borrow_mut()
                                .data_layout
                                .pointer_layout
                                .insert(0, (bits / 8, pointer_align));
                            let mut va = va(false);
                            va.fields = vec![VaField {
                                name: "cursor".into(),
                                offset: 0,
                                size: bits / 8,
                            }];
                            va.arg_rules.int.passing =
                                VaArgPassing::IndirectAbove { bytes: threshold };
                            va.arg_rules.int.align = VaArgAlign::Natural;
                            va.arg_rules.int.step = slot;
                            expand(&mut f, &sites, &va);
                            let indirect = bytes > threshold;
                            let alignment = if indirect { pointer_align } else { bytes };
                            let start =
                                129u64.div_ceil(u64::from(alignment)) * u64::from(alignment);
                            let passed = if indirect { bits / 8 } else { bytes };
                            let tail = start + u64::from(passed.div_ceil(slot) * slot);
                            let mut memory = HashMap::new();
                            write(&mut memory, 1, 129, bits / 8, endian);
                            let source = if indirect {
                                write(&mut memory, start, 192, bits / 8, endian);
                                192
                            } else {
                                start
                            };
                            let expected = 0x8172_6354_4536_2718 & (u64::MAX >> (64 - bytes * 8));
                            write(&mut memory, source, expected, bytes, endian);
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
}

#[test]
fn saved_and_overflow_regions_reserve_a_pointer_for_indirect_objects() {
    for bits in [8, 16, 32, 64] {
        for endian in [Endianness::Little, Endianness::Big] {
            for signed in [false, true] {
                for remaining in [0, 8] {
                    for aggregate in [false, true] {
                        let tc = TypeContext::new();
                        let ty = if aggregate {
                            tc.array_ty(TypeId::I64, 3)
                        } else {
                            TypeId::I64
                        };
                        let (mut f, sites) = build(bits, endian, &[ty], tc);
                        let mut va = va(true);
                        va.fields = vec![
                            VaField {
                                name: "cursor".into(),
                                offset: 0,
                                size: 1,
                            },
                            VaField {
                                name: "base".into(),
                                offset: 8,
                                size: bits / 8,
                            },
                            VaField {
                                name: "overflow".into(),
                                offset: 16,
                                size: bits / 8,
                            },
                        ];
                        let rule = VaArgRule {
                            passing: VaArgPassing::Indirect,
                            align: VaArgAlign::Natural,
                            base: Some(1),
                            overflow: Some(2),
                            limit: if signed { 0 } else { 16 },
                            signed_limit: signed,
                            cursor_counts_down: signed,
                            ..va.arg_rules.int
                        };
                        va.arg_rules.int = rule;
                        va.arg_rules.aggregate = Some(VaAggregateArgRule::Linear { rule });
                        let places = expand(&mut f, &sites, &va);
                        let mut memory = HashMap::new();
                        let cursor = if signed {
                            (-(remaining as i64)) as u64 & 255
                        } else {
                            16 - remaining
                        };
                        write(&mut memory, 1, cursor, 1, endian);
                        write(
                            &mut memory,
                            9,
                            if signed { 144 } else { 128 },
                            bits / 8,
                            endian,
                        );
                        write(&mut memory, 17, 161, bits / 8, endian);
                        let overflow = 161u64.div_ceil(u64::from(bits / 8)) * u64::from(bits / 8);
                        let slot = if remaining == 8 { 136 } else { overflow };
                        write(&mut memory, slot, 192, bits / 8, endian);
                        let size = if aggregate { 24 } else { 8 };
                        for i in 0..size {
                            memory.insert(192 + i, (i + 41) as u8);
                        }
                        let values = execute(&f, &mut memory);
                        if aggregate {
                            let Some(Place::Mem(p)) = places.get(sites[0].1) else {
                                panic!("snapshot")
                            };
                            for i in 0..size {
                                assert_eq!(memory[&(values[p] + i)], (i + 41) as u8);
                            }
                        } else {
                            assert_eq!(values[&sites[0].1], read(&memory, 192, 8, endian));
                        }
                        assert_eq!(
                            read(&memory, 1, 1, endian),
                            if remaining == 8 {
                                (cursor + 8) & 255
                            } else {
                                cursor
                            }
                        );
                        assert_eq!(
                            read(&memory, 17, bits / 8, endian),
                            if remaining == 8 { 161 } else { overflow + 8 }
                        );
                    }
                }
            }
        }
    }
}
