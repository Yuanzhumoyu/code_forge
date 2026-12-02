//! 独立字节内存模型：未映射对象尾填充；跨界访问立即失败。
//! 这里只解释展开后的标量 IR，不复用生产代码的步长、对齐或地址计算。
use super::*;
use crate::pipeline::agg_expand::Place;
use forge_abi::plan::{VaArgAlign, VaArgPassing};
use forge_isa_runtime::machine::call_layout::{VaAggregateArgRule, VaField};
use std::collections::HashMap;

mod classified;
mod homogeneous;
mod indirect;
mod scalar_alignment;

fn write(memory: &mut HashMap<u64, u8>, addr: u64, value: u64, bytes: u32, endian: Endianness) {
    for i in 0..bytes {
        let shift = if endian == Endianness::Little {
            i
        } else {
            bytes - i - 1
        };
        memory.insert(addr + u64::from(i), (value >> (shift * 8)) as u8);
    }
}

fn read(memory: &HashMap<u64, u8>, addr: u64, bytes: u32, endian: Endianness) -> u64 {
    (0..bytes).fold(0, |v, i| {
        let shift = if endian == Endianness::Little {
            i
        } else {
            bytes - i - 1
        };
        v | (u64::from(
            *memory
                .get(&(addr + u64::from(i)))
                .expect("out-of-bounds read"),
        ) << (shift * 8))
    })
}

fn execute(f: &Function, memory: &mut HashMap<u64, u8>) -> HashMap<Value, u64> {
    let ts = f.types.borrow();
    let endian = ts.data_layout.endianness;
    let width = |v| ts.scalar_bits(f.dfg.value_type(v).unwrap()).unwrap();
    let signed = |v: u64, bits: u32| ((v << (64 - bits)) as i64) >> (64 - bits);
    let mut values = HashMap::from([(f.dfg.block_param_values(f.entry())[0], 1u64)]);
    let mut slot = 64;
    for &id in &f.dfg.block(f.entry()).inst_order {
        let i = f.dfg.inst_data(id);
        if i.is_tombstone() {
            continue;
        }
        let a: Vec<_> = i.operands.iter().map(|v| values[v]).collect();
        let value = match i.opcode {
            Opcode::StackAddr => {
                let Immediate::Int(offset) = i.immediates[0] else {
                    panic!("frame offset")
                };
                (48i64 + offset) as u64
            }
            Opcode::Alloca => {
                let Immediate::Uint(n) = i.immediates[1] else {
                    panic!("alloca")
                };
                let at = slot;
                slot += n + 1;
                for p in at..at + n {
                    assert!(memory.insert(p, 0xcc).is_none());
                }
                at
            }
            Opcode::Iconst => f
                .constants
                .as_i64(i.immediates[0].as_const().unwrap())
                .unwrap() as u64,
            Opcode::Iadd => a[0].wrapping_add(a[1]),
            Opcode::Band => a[0] & a[1],
            Opcode::Copy
            | Opcode::Uextend
            | Opcode::Ireduce
            | Opcode::Ptrtoint
            | Opcode::Inttoptr => a[0],
            Opcode::Sextend => signed(a[0], width(i.operands[0])) as u64,
            Opcode::Select => {
                if a[0] != 0 {
                    a[1]
                } else {
                    a[2]
                }
            }
            Opcode::Icmp => {
                let Immediate::IntCC(cc) = i.immediates[0] else {
                    panic!("cc")
                };
                let bits = width(i.operands[0]);
                u64::from(match cc {
                    IntCC::Ult => a[0] < a[1],
                    IntCC::Ule => a[0] <= a[1],
                    IntCC::Slt => signed(a[0], bits) < signed(a[1], bits),
                    IntCC::Sle => signed(a[0], bits) <= signed(a[1], bits),
                    _ => panic!("cc {cc:?}"),
                })
            }
            Opcode::Load | Opcode::Fload => read(memory, a[0], width(i.results[0]) / 8, endian),
            Opcode::Store => {
                let bytes = width(i.operands[0]) / 8;
                for p in a[1]..a[1] + u64::from(bytes) {
                    assert!(memory.contains_key(&p), "out-of-bounds write {p}");
                }
                write(memory, a[1], a[0], bytes, endian);
                continue;
            }
            op => panic!("unexpected opcode {op:?}"),
        };
        let result = i.results[0];
        values.insert(result, value & (u64::MAX >> (64 - width(result))));
    }
    values
}

fn build(
    bits: u32,
    endian: Endianness,
    types: &[TypeId],
    tc: TypeContext,
) -> (Function, Vec<(Inst, Value)>) {
    let mut b = FunctionBuilder::new(
        "va_bytes",
        tc,
        FunctionSignature::new(&[(TypeId::PTR, "ap")], &[]),
    );
    let mut dl = DataLayout {
        endianness: endian,
        ..Default::default()
    };
    dl.pointer_layout.insert(0, (bits / 8, bits / 8));
    b.set_data_layout(dl);
    let (_, p) = b.create_entry_block();
    let results: Vec<_> = types
        .iter()
        .map(|&ty| {
            b.emit1(
                Opcode::VaArg,
                vec![p[0]],
                vec![],
                ty,
                InstFlags::SIDE_EFFECT,
            )
        })
        .collect();
    b.ret(&[]);
    let f = b.finish().unwrap();
    let sites = results
        .into_iter()
        .map(|v| {
            let ValueDef::Inst(i, _) = *f.dfg.value_def(v).unwrap() else {
                unreachable!()
            };
            (i, v)
        })
        .collect();
    (f, sites)
}

fn expand(f: &mut Function, sites: &[(Inst, Value)], va: &VaInfo) -> Places {
    let mut places = Places::default();
    for &(i, _) in sites.iter().rev() {
        expand_arg(f, f.entry(), i, va, &mut places).unwrap();
    }
    Verifier::with_ctx(f.types.clone()).verify(f).unwrap();
    places
}

#[test]
fn exact_objects_and_following_scalar_across_pointer_width_endian_and_slot() {
    for bits in [8, 16, 32, 64] {
        for endian in [Endianness::Little, Endianness::Big] {
            for size in [1, 3, 7, 9, 17, 31] {
                for slot in [1u32, 2, 4, 8] {
                    for indirect in [false, true] {
                        let tc = TypeContext::new();
                        let ty = tc.array_ty(TypeId::I8, size);
                        let second = tc.array_ty(TypeId::I8, 3);
                        let (mut f, sites) = build(bits, endian, &[ty, second, TypeId::I8], tc);
                        let mut va = va(false);
                        va.fields = vec![VaField {
                            name: "cursor".into(),
                            offset: 0,
                            size: bits / 8,
                        }];
                        va.arg_rules.int.step = slot;
                        va.arg_rules.aggregate = Some(VaAggregateArgRule::Linear {
                            rule: VaArgRule {
                                passing: if indirect {
                                    VaArgPassing::Indirect
                                } else {
                                    VaArgPassing::Inline
                                },
                                align: VaArgAlign::Natural,
                                ..va.arg_rules.int
                            },
                        });
                        let places = expand(&mut f, &sites, &va);
                        // 目标高半区地址，能揭露错误符号扩展；填充字节故意不映射。
                        let mut memory = HashMap::new();
                        let origin = 1u64 << (bits - 1);
                        write(&mut memory, 1, origin, bits / 8, endian);
                        let first_stride = if indirect {
                            u64::from(bits / 8).div_ceil(slot as u64) * slot as u64
                        } else {
                            size.div_ceil(slot as u64) * slot as u64
                        };
                        let second_stride = if indirect {
                            u64::from(bits / 8).div_ceil(slot as u64) * slot as u64
                        } else {
                            3u64.div_ceil(slot as u64) * slot as u64
                        };
                        let (a, b) = if indirect {
                            write(&mut memory, origin, origin + 32, bits / 8, endian);
                            write(
                                &mut memory,
                                origin + first_stride,
                                origin + 72,
                                bits / 8,
                                endian,
                            );
                            (origin + 32, origin + 72)
                        } else {
                            (origin, origin + first_stride)
                        };
                        for (base, n) in [(a, size), (b, 3)] {
                            for i in 0..n {
                                assert!(memory.insert(base + i, (i * 13 + base) as u8).is_none());
                            }
                        }
                        let tail = origin + first_stride + second_stride;
                        memory.insert(tail, 0x5b);
                        let values = execute(&f, &mut memory);
                        for (index, (base, n)) in [(a, size), (b, 3)].into_iter().enumerate() {
                            let Some(Place::Mem(p)) = places.get(sites[index].1) else {
                                panic!("snapshot")
                            };
                            for i in 0..n {
                                assert_eq!(memory[&(values[p] + i)], (i * 13 + base) as u8);
                            }
                        }
                        assert_eq!(values[&sites[2].1], 0x5b);
                        assert_eq!(read(&memory, 1, bits / 8, endian), tail + u64::from(slot));
                        for (_, i) in f.dfg.insts() {
                            for &v in &i.results {
                                if let Some(width) =
                                    f.types.borrow().scalar_bits(f.dfg.value_type(v).unwrap())
                                {
                                    assert!(width <= bits);
                                }
                            }
                        }
                    }
                }
            }
        }
    }
}

#[test]
fn saved_cursor_requires_whole_object_and_sign_extends_only_to_target_width() {
    for bits in [8, 16, 32, 64] {
        for cursor_bytes in [1, 2, 4, 8] {
            for endian in [Endianness::Little, Endianness::Big] {
                for signed in [false, true] {
                    for remaining in [8, 16] {
                        let tc = TypeContext::new();
                        let ty = tc.array_ty(TypeId::I8, 9);
                        let (mut f, sites) = build(bits, endian, &[ty], tc);
                        let mut va = va(true);
                        va.fields = vec![
                            VaField {
                                name: "cur".into(),
                                offset: 0,
                                size: cursor_bytes,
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
                            base: Some(1),
                            overflow: Some(2),
                            limit: if signed { 0 } else { 32 },
                            signed_limit: signed,
                            cursor_counts_down: signed,
                            ..va.arg_rules.int
                        };
                        va.arg_rules.aggregate = Some(VaAggregateArgRule::Linear {
                            rule: VaArgRule {
                                align: VaArgAlign::Natural,
                                ..rule
                            },
                        });
                        let places = expand(&mut f, &sites, &va);
                        let mut memory = HashMap::new();
                        let cursor = if signed {
                            -(remaining as i64) as u64
                        } else {
                            32 - remaining
                        };
                        write(&mut memory, 1, cursor, cursor_bytes, endian);
                        write(
                            &mut memory,
                            9,
                            if signed { 160 } else { 128 },
                            bits / 8,
                            endian,
                        );
                        write(&mut memory, 17, 192, bits / 8, endian);
                        let in_reg = remaining == 16;
                        let src = if in_reg { 160 - remaining } else { 192 };
                        for i in 0..9 {
                            memory.insert(src + i, (i + 41) as u8);
                        }
                        let values = execute(&f, &mut memory);
                        let Some(Place::Mem(p)) = places.get(sites[0].1) else {
                            panic!("snapshot")
                        };
                        for i in 0..9 {
                            assert_eq!(memory[&(values[p] + i)], (i + 41) as u8);
                        }
                        assert_eq!(
                            read(&memory, 17, bits / 8, endian),
                            if in_reg { 192 } else { 208 }
                        );
                        // 负游标即使剩余槽放不下完整对象也耗尽，后续标量不能回读尾槽。
                        let expected = if in_reg || signed {
                            cursor.wrapping_add(16)
                        } else {
                            cursor
                        };
                        assert_eq!(
                            read(&memory, 1, cursor_bytes, endian),
                            expected & (u64::MAX >> (64 - cursor_bytes * 8))
                        );
                    }
                }
            }
        }
    }
}

#[test]
fn aligned_inline_objects_and_scalars_wider_than_slots() {
    for bits in [8, 16, 32, 64] {
        for endian in [Endianness::Little, Endianness::Big] {
            for overflow in [false, true] {
                let tc = TypeContext::new();
                let ty = tc.array_ty(TypeId::I32, 3);
                let (mut f, sites) = build(bits, endian, &[ty, TypeId::I32], tc);
                let mut va = va(false);
                va.fields = vec![
                    VaField {
                        name: "cur".into(),
                        offset: 0,
                        size: bits / 8,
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
                    step: 1,
                    overflow_step: 1,
                    base: overflow.then_some(1),
                    overflow: overflow.then_some(2),
                    ..va.arg_rules.int
                };
                va.arg_rules.int = rule;
                va.arg_rules.aggregate = Some(VaAggregateArgRule::Linear {
                    rule: VaArgRule {
                        align: VaArgAlign::Natural,
                        ..rule
                    },
                });
                let places = expand(&mut f, &sites, &va);
                let mut memory = HashMap::new();
                write(
                    &mut memory,
                    1,
                    if overflow { 0 } else { 129 },
                    bits / 8,
                    endian,
                );
                write(&mut memory, 9, 0, bits / 8, endian);
                write(&mut memory, 17, 129, bits / 8, endian);
                // 起点 129 向上对齐到 132；对象占 12 字节，后续 I32 即使槽宽 1 也占 4。
                for i in 0..12 {
                    memory.insert(132 + i, (i + 17) as u8);
                }
                write(&mut memory, 144, 0x12345678, 4, endian);
                let values = execute(&f, &mut memory);
                let Some(Place::Mem(p)) = places.get(sites[0].1) else {
                    panic!("snapshot")
                };
                for i in 0..12 {
                    assert_eq!(memory[&(values[p] + i)], (i + 17) as u8);
                }
                assert_eq!(values[&sites[1].1], 0x12345678);
                assert_eq!(
                    read(&memory, if overflow { 17 } else { 1 }, bits / 8, endian),
                    148
                );
            }
        }
    }
}

#[test]
fn malformed_width_and_unrepresentable_stride_are_rejected() {
    for bits in [8, 16, 32, 64] {
        let tc = TypeContext::new();
        let (f, sites) = build(bits, Endianness::Little, &[TypeId::I8], tc);
        for bytes in [0, 1, 2, 3, 4, 8] {
            if bytes == bits / 8 {
                continue;
            }
            let mut f = f.clone();
            let mut va = va(false);
            va.fields = vec![VaField {
                name: "cur".into(),
                offset: 0,
                size: bytes,
            }];
            assert!(
                expand_arg(
                    &mut f,
                    Block::new(0),
                    sites[0].0,
                    &va,
                    &mut Places::default()
                )
                .is_err()
            );
        }
    }
    // 无需真的分配大内存：在发射复制指令之前拒绝不能表示的步长。
    let tc = TypeContext::new();
    let ty = tc.array_ty(TypeId::I8, 255);
    let (mut f, sites) = build(8, Endianness::Little, &[ty], tc);
    let mut va = va(false);
    va.fields = vec![VaField {
        name: "cur".into(),
        offset: 0,
        size: 1,
    }];
    va.arg_rules.aggregate = Some(VaAggregateArgRule::Linear {
        rule: VaArgRule {
            align: VaArgAlign::Natural,
            ..va.arg_rules.int
        },
    });
    assert!(
        expand_arg(
            &mut f,
            Block::new(0),
            sites[0].0,
            &va,
            &mut Places::default()
        )
        .is_err()
    );
}

#[test]
fn va_start_initializes_exact_field_width_without_i64_temporary() {
    use forge_isa_runtime::machine::call_layout::{VaInit, VaInitVal};
    for bits in [8, 16, 32, 64] {
        for bytes in [1, 2, 4, 8] {
            for endian in [Endianness::Little, Endianness::Big] {
                let (mut f, _) = build(bits, endian, &[], TypeContext::new());
                let entry = f.entry();
                f.make_inst(
                    Opcode::VaStart,
                    entry,
                    smallvec::smallvec![],
                    smallvec::smallvec![],
                    &[TypeId::PTR],
                    InstFlags::SIDE_EFFECT,
                );
                let mut va = va(false);
                va.fields = vec![
                    VaField {
                        name: "offset".into(),
                        offset: 0,
                        size: bytes,
                    },
                    VaField {
                        name: "address".into(),
                        offset: 8,
                        size: bits / 8,
                    },
                ];
                va.init = Some(VaInit {
                    fields: vec![VaInitVal::Imm(u64::MAX), VaInitVal::FrameOff(96)],
                });
                let slots = crate::pipeline::va_expand::AbiSlots {
                    obj_depth: 32,
                    save_depth: 0,
                    save_off: 0,
                    save_base_v: 0,

                    shift: 0,
                    max_depth: 32,
                };
                expand_va(&mut f, &va, &slots, &mut Places::default()).unwrap();
                Verifier::with_ctx(f.types.clone()).verify(&f).unwrap();
                let mut memory = HashMap::new();
                for i in 0..bytes {
                    memory.insert(16 + u64::from(i), 0);
                }
                for i in 0..bits / 8 {
                    memory.insert(24 + u64::from(i), 0);
                }
                execute(&f, &mut memory);
                assert_eq!(
                    read(&memory, 16, bytes, endian),
                    u64::MAX >> (64 - bytes * 8)
                );
                assert_eq!(read(&memory, 24, bits / 8, endian), 144);
                for (_, i) in f.dfg.insts() {
                    for &v in &i.results {
                        if let Some(width) =
                            f.types.borrow().scalar_bits(f.dfg.value_type(v).unwrap())
                        {
                            assert!(width <= bits.max(bytes * 8));
                        }
                    }
                }
            }
        }
    }
}
