//! 开放同质聚合策略：仅映射有效载荷，保存槽填充和未选中的分支都不映射。
use super::*;

fn policy(bits: u32, cursor_bytes: u32, fp_step: u32) -> VaInfo {
    let mut va = va(false);
    va.shape = Some("external-homogeneous".into());
    va.fields = [
        (0, cursor_bytes),
        (8, cursor_bytes),
        (16, bits / 8),
        (24, bits / 8),
        (32, bits / 8),
    ]
    .into_iter()
    .enumerate()
    .map(|(i, (offset, size))| VaField {
        name: format!("field-{i}"),
        offset,
        size,
    })
    .collect();
    va.arg_rules.int = VaArgRule {
        cursor: 0,
        base: Some(3),
        overflow: Some(2),
        limit: 0,
        signed_limit: true,
        cursor_counts_down: true,
        step: 8,
        overflow_step: 8,
        align: VaArgAlign::Capped { max: 16 },
        ..va.arg_rules.int
    };
    va.arg_rules.float = VaArgRule {
        cursor: 1,
        base: Some(4),
        step: fp_step,
        align: VaArgAlign::Slot,
        ..va.arg_rules.int
    };
    va.arg_rules.aggregate = Some(VaAggregateArgRule::Homogeneous {
        vector_bytes: vec![],
        placement: forge_abi::plan::SlotPlacement::Start,
        max_members: 3,
        indirect_above: 16,
    });
    va
}

#[test]
fn homogeneous_members_and_tail_across_width_endian_slots_and_exhaustion() {
    for negative in [false, true] {
        for bits in [8, 16, 32, 64] {
            for cursor_bytes in [1, 2, 4, 8] {
                for endian in [Endianness::Little, Endianness::Big] {
                    for member_bytes in [4u32, 8] {
                        for step in [8u32, 16] {
                            for remaining in 0..=4 {
                                let tc = TypeContext::new();
                                let member = if member_bytes == 4 {
                                    TypeId::F32
                                } else {
                                    TypeId::F64
                                };
                                let ty = tc.array_ty(member, 3);
                                let (mut f, sites) = build(bits, endian, &[ty, TypeId::F64], tc);
                                let mut va = policy(bits, cursor_bytes, step);
                                if !negative {
                                    for rule in [&mut va.arg_rules.int, &mut va.arg_rules.float] {
                                        rule.signed_limit = false;
                                        rule.cursor_counts_down = false;
                                        rule.limit = u64::from(4 * step);
                                    }
                                }
                                let places = expand(&mut f, &sites, &va);
                                let cursor = if negative {
                                    -i64::from(remaining * step)
                                } else {
                                    i64::from((4 - remaining) * step)
                                };
                                let saved = remaining >= 3;
                                let size = u64::from(3 * member_bytes);
                                let expected: Vec<_> =
                                    (0..size).map(|i| (i * 7 + 3) as u8).collect();
                                let mut memory = HashMap::new();
                                write(&mut memory, 1, 0, cursor_bytes, endian);
                                write(&mut memory, 9, cursor as u64, cursor_bytes, endian);
                                write(&mut memory, 17, 208, bits / 8, endian);
                                write(&mut memory, 25, 160, bits / 8, endian);
                                write(
                                    &mut memory,
                                    33,
                                    if negative {
                                        192
                                    } else {
                                        192 - u64::from(4 * step)
                                    },
                                    bits / 8,
                                    endian,
                                );
                                for (i, &byte) in expected.iter().enumerate() {
                                    let address = if saved {
                                        192 - u64::from(remaining * step)
                                            + (i as u64 / u64::from(member_bytes)) * u64::from(step)
                                            + i as u64 % u64::from(member_bytes)
                                    } else {
                                        208 + i as u64
                                    };
                                    assert!(memory.insert(address, byte).is_none());
                                }
                                let tail_saved =
                                    remaining == 4 || (!negative && (1..3).contains(&remaining));
                                let tail = if tail_saved {
                                    if remaining == 4 {
                                        192 - u64::from(step)
                                    } else {
                                        192 - u64::from(remaining * step)
                                    }
                                } else if saved {
                                    208
                                } else {
                                    208 + size.div_ceil(8) * 8
                                };
                                write(&mut memory, tail, 0x8172635445362718, 8, endian);
                                let values = execute(&f, &mut memory);
                                let Some(Place::Mem(p)) = places.get(sites[0].1) else {
                                    panic!("object")
                                };
                                assert_eq!(
                                    (0..size)
                                        .map(|i| memory[&(values[p] + i)])
                                        .collect::<Vec<_>>(),
                                    expected
                                );
                                assert_eq!(values[&sites[1].1], 0x8172635445362718);
                                // 负游标的不完整对象耗尽尾槽；正索引保留未用槽给后续标量。
                                let next = if negative {
                                    if remaining == 0 || remaining == 4 {
                                        0
                                    } else {
                                        cursor + i64::from(3 * step)
                                    }
                                } else {
                                    cursor
                                        + i64::from(
                                            (u32::from(saved) * 3 + u32::from(tail_saved)) * step,
                                        )
                                };
                                assert_eq!(
                                    read(&memory, 9, cursor_bytes, endian),
                                    next as u64 & (u64::MAX >> (64 - cursor_bytes * 8))
                                );
                                assert_eq!(read(&memory, 1, cursor_bytes, endian), 0);
                                assert_eq!(
                                    read(&memory, 17, bits / 8, endian),
                                    if tail_saved {
                                        if saved {
                                            208
                                        } else {
                                            208 + size.div_ceil(8) * 8
                                        }
                                    } else {
                                        tail + 8
                                    }
                                );
                            }
                        }
                    }
                }
            }
        }
    }
}

#[test]
fn non_homogeneous_object_obeys_external_indirect_threshold() {
    for bits in [8, 16, 32, 64] {
        for endian in [Endianness::Little, Endianness::Big] {
            for threshold in [11, 12] {
                let tc = TypeContext::new();
                let ty = tc.array_ty(TypeId::I32, 3);
                let (mut f, sites) = build(bits, endian, &[ty, TypeId::I8], tc);
                let mut va = policy(bits, 1, 16);
                va.arg_rules.aggregate = Some(VaAggregateArgRule::Homogeneous {
                    vector_bytes: vec![],
                    placement: forge_abi::plan::SlotPlacement::Start,
                    max_members: 3,
                    indirect_above: threshold,
                });
                let places = expand(&mut f, &sites, &va);
                let indirect = threshold == 11;
                let mut memory = HashMap::new();
                write(&mut memory, 1, (-16i64) as u64, 1, endian);
                write(&mut memory, 9, 0, 1, endian);
                write(&mut memory, 17, 208, bits / 8, endian);
                write(&mut memory, 25, 160, bits / 8, endian);
                write(&mut memory, 33, 192, bits / 8, endian);
                let source = if indirect {
                    write(&mut memory, 144, 192, bits / 8, endian);
                    192
                } else {
                    144
                };
                for i in 0..12 {
                    memory.insert(source + i, (i + 41) as u8);
                }
                write(
                    &mut memory,
                    if indirect { 152 } else { 208 },
                    0x5b,
                    1,
                    endian,
                );
                let values = execute(&f, &mut memory);
                let Some(Place::Mem(p)) = places.get(sites[0].1) else {
                    panic!("object")
                };
                for i in 0..12 {
                    assert_eq!(memory[&(values[p] + i)], (i + 41) as u8);
                }
                assert_eq!(values[&sites[1].1], 0x5b);
                assert_eq!(read(&memory, 1, 1, endian), 0);
                assert_eq!(
                    read(&memory, 17, bits / 8, endian),
                    if indirect { 208 } else { 216 }
                );
            }
        }
    }
}

#[test]
fn linear_hfa_and_equal_sized_indirect_object_use_distinct_carriers() {
    // 不用读取侧计算地址作为期望。两个等长对象后紧跟标量，只映射有效字节；
    // 超出成员上限时，连同第一个对象也应从独立副本读取。
    for bits in [16, 32, 64] {
        for endian in [Endianness::Little, Endianness::Big] {
            for slot in [4u32, 8, 16] {
                for max_members in [3, 4] {
                    let tc = TypeContext::new();
                    let hfa = tc.array_ty(TypeId::F64, 4);
                    let ordinary = tc.array_ty(TypeId::I64, 4);
                    let (mut f, sites) = build(bits, endian, &[hfa, ordinary, TypeId::I8], tc);
                    let mut va = va(false);
                    va.shape = None;
                    va.fields = vec![VaField {
                        name: "next".into(),
                        offset: 0,
                        size: bits / 8,
                    }];
                    va.arg_rules.int.step = slot;
                    va.arg_rules.aggregate =
                        Some(VaAggregateArgRule::LinearWithInlineHomogeneous {
                            vector_bytes: vec![],
                            max_members,
                            rule: VaArgRule {
                                passing: VaArgPassing::IndirectAbove { bytes: 16 },
                                align: VaArgAlign::Natural,
                                ..va.arg_rules.int
                            },
                        });
                    let places = expand(&mut f, &sites, &va);
                    let indirect_stride = u64::from(slot.max(bits / 8));
                    let mut memory = HashMap::new();
                    write(&mut memory, 1, 256, bits / 8, endian);
                    let (first, next) = if max_members == 4 {
                        (256, 288)
                    } else {
                        write(&mut memory, 256, 512, bits / 8, endian);
                        (512, 256 + indirect_stride)
                    };
                    write(&mut memory, next, 608, bits / 8, endian);
                    let tail = next + indirect_stride;
                    memory.insert(tail, 0xa7);
                    for (base, salt) in [(first, 11u8), (608, 83u8)] {
                        for i in 0..32 {
                            assert!(memory.insert(base + i, salt + i as u8).is_none());
                        }
                    }
                    let values = execute(&f, &mut memory);
                    for (i, salt) in [11u8, 83].into_iter().enumerate() {
                        let Some(Place::Mem(ptr)) = places.get(sites[i].1) else {
                            panic!("缺少对象副本")
                        };
                        for j in 0..32 {
                            assert_eq!(memory[&(values[ptr] + j)], salt + j as u8);
                        }
                    }
                    assert_eq!(values[&sites[2].1], 0xa7);
                    assert_eq!(read(&memory, 1, bits / 8, endian), tail + u64::from(slot));
                }
            }
        }
    }
}

#[test]
fn declared_saved_member_position_does_not_shift_overflow_objects() {
    use forge_abi::plan::SlotPlacement::{LeastSignificant, Start};
    // 4/8 字节 HFA、8/16 字节 HVA，包含满宽不偏移以及整组无法容纳的情形。
    for bits in [16, 32, 64] {
        for endian in [Endianness::Little, Endianness::Big] {
            for placement in [Start, LeastSignificant] {
                for (bytes, vector) in [(4u32, false), (8, false), (8, true), (16, true)] {
                    for step in [16u32, 32] {
                        for remaining in [0u32, 1, 3, 4] {
                            let tc = TypeContext::new();
                            let member = if vector {
                                tc.vector_ty(TypeId::I32, bytes / 4)
                            } else if bytes == 4 {
                                TypeId::F32
                            } else {
                                TypeId::F64
                            };
                            let ty = tc.array_ty(member, 3);
                            let (mut f, sites) = build(bits, endian, &[ty], tc);
                            let mut va = policy(bits, 4, step);
                            va.arg_rules.aggregate = Some(VaAggregateArgRule::Homogeneous {
                                max_members: 4,
                                vector_bytes: vec![8, 16],
                                placement,
                                indirect_above: 16,
                            });
                            let places = expand(&mut f, &sites, &va);
                            let cursor = -i64::from(remaining * step);
                            let mut mem = HashMap::new();
                            write(&mut mem, 1, (-32i64) as u64, 4, endian);
                            write(&mut mem, 9, cursor as u64, 4, endian);
                            write(&mut mem, 17, 384, bits / 8, endian);
                            write(&mut mem, 25, 192, bits / 8, endian);
                            write(&mut mem, 33, 352, bits / 8, endian);
                            let size = 3 * bytes;
                            let payload: Vec<_> = (0..size).map(|i| (i * 7 + 13) as u8).collect();
                            let saved = remaining >= 3;
                            for (i, &byte) in payload.iter().enumerate() {
                                let i = i as u32;
                                let at = if saved {
                                    let end =
                                        placement == LeastSignificant && endian == Endianness::Big;
                                    352 - remaining * step
                                        + (i / bytes) * step
                                        + (if end { step - bytes } else { 0 })
                                        + i % bytes
                                } else {
                                    384 + i
                                };
                                assert!(mem.insert(u64::from(at), byte).is_none());
                            }
                            let values = execute(&f, &mut mem);
                            let Some(Place::Mem(slot)) = places.get(sites[0].1) else {
                                panic!("object")
                            };
                            assert_eq!(
                                (0..size)
                                    .map(|i| mem[&(values[slot] + u64::from(i))])
                                    .collect::<Vec<_>>(),
                                payload
                            );
                            let next = if remaining == 0 {
                                0
                            } else {
                                cursor + i64::from(3 * step)
                            };
                            assert_eq!(read(&mem, 9, 4, endian), u64::from(next as u32));
                            assert_eq!(read(&mem, 1, 4, endian), u64::from((-32i32) as u32));
                            assert_eq!(
                                read(&mem, 17, bits / 8, endian),
                                u64::from(if saved {
                                    384
                                } else {
                                    384 + size.div_ceil(8) * 8
                                })
                            );
                        }
                    }
                }
            }
        }
    }
}
