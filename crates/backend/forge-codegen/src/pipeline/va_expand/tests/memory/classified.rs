//! 未选中的保存区/栈区不映射；读取错误分支或 SSE 槽内填充立即失败。
use super::*;

#[test]
fn classified_object_selects_one_complete_source_across_widths_and_endian() {
    for signed_cursor in [false, true] {
        for bits in [8, 16, 32, 64] {
            for cursor_bytes in [1, 2, 4, 8] {
                for endian in [Endianness::Little, Endianness::Big] {
                    for gp_full in [false, true] {
                        for fp_full in [false, true] {
                            for kind in 0..3 {
                                let tc = TypeContext::new();
                                let fields = match kind {
                                    0 => vec![TypeId::F64, TypeId::I64],
                                    1 => vec![TypeId::F32; 3],
                                    _ => vec![tc.vector_ty(TypeId::I32, 4)],
                                };
                                let ty = tc.borrow_mut().struct_anon(fields, false);
                                let (mut f, sites) = build(bits, endian, &[ty], tc);
                                let mut va = va(false);
                                let pb = bits / 8;
                                va.fields = vec![
                                    VaField {
                                        name: "gp".into(),
                                        offset: 0,
                                        size: cursor_bytes,
                                    },
                                    VaField {
                                        name: "fp".into(),
                                        offset: cursor_bytes,
                                        size: cursor_bytes,
                                    },
                                    VaField {
                                        name: "overflow".into(),
                                        offset: 2 * cursor_bytes,
                                        size: pb,
                                    },
                                    VaField {
                                        name: "saved".into(),
                                        offset: 2 * cursor_bytes + pb,
                                        size: pb,
                                    },
                                ];
                                va.arg_rules.int = VaArgRule {
                                    slot_placement: Default::default(),
                                    overflow_placement: Default::default(),
                                    passing: Default::default(),
                                    align: Default::default(),
                                    cursor: 0,
                                    base: Some(3),
                                    overflow: Some(2),
                                    limit: 16,
                                    signed_limit: false,
                                    step: 8,
                                    overflow_step: 8,
                                    cursor_origin: 0,
                                    cursor_counts_down: false,
                                };
                                va.arg_rules.float = VaArgRule {
                                    cursor: 1,
                                    limit: 64,
                                    step: 16,
                                    cursor_origin: 32,
                                    ..va.arg_rules.int
                                };
                                if signed_cursor {
                                    // 共用高地址基址，负偏移仍指向与无符号夹具相同的对象字节。
                                    va.arg_rules.int.limit = (-80i64) as u64;
                                    va.arg_rules.float.limit = (-32i64) as u64;
                                    va.arg_rules.int.signed_limit = true;
                                    va.arg_rules.float.signed_limit = true;
                                    va.arg_rules.int.cursor_counts_down = true;
                                    va.arg_rules.float.cursor_counts_down = true;
                                }
                                va.arg_rules.aggregate = Some(VaAggregateArgRule::Eightbyte);
                                let places = expand(&mut f, &sites, &va);
                                let gp = if gp_full { 16u64 } else { 0 };
                                let fp = if fp_full { 64u64 } else { 32 };
                                let gp = if signed_cursor {
                                    gp.wrapping_sub(96)
                                } else {
                                    gp
                                };
                                let fp = if signed_cursor {
                                    fp.wrapping_sub(96)
                                } else {
                                    fp
                                };
                                // 对象只使用的类参与判断；全浮点对象不受整数池耗尽影响。
                                let saved = !fp_full && (kind != 0 || !gp_full);
                                let n = if kind == 1 { 12 } else { 16 };
                                let expected: Vec<u8> =
                                    (0..n).map(|i| (i * 11 + 3) as u8).collect();
                                let mut mem = HashMap::new();
                                write(&mut mem, 1, gp, cursor_bytes, endian);
                                write(&mut mem, 1 + cursor_bytes as u64, fp, cursor_bytes, endian);
                                write(&mut mem, 1 + 2 * cursor_bytes as u64, 208, pb, endian);
                                write(
                                    &mut mem,
                                    1 + 2 * cursor_bytes as u64 + pb as u64,
                                    if signed_cursor { 224 } else { 128 },
                                    pb,
                                    endian,
                                );
                                if saved {
                                    for (i, &byte) in expected.iter().enumerate() {
                                        let address = match kind {
                                            0 if i >= 8 => 128 + i - 8,
                                            1 if i >= 8 => 176 + i - 8,
                                            _ => 160 + i,
                                        };
                                        assert!(mem.insert(address as u64, byte).is_none());
                                    }
                                } else {
                                    for (i, &byte) in expected.iter().enumerate() {
                                        mem.insert(208 + i as u64, byte);
                                    }
                                }
                                let values = execute(&f, &mut mem);
                                let Some(Place::Mem(address)) = places.get(sites[0].1) else {
                                    panic!("object")
                                };
                                let result = values[address];
                                assert_eq!(
                                    (0..n).map(|i| mem[&(result + i)]).collect::<Vec<_>>(),
                                    expected
                                );
                                assert_eq!(
                                    read(&mem, 1, cursor_bytes, endian),
                                    gp.wrapping_add(u64::from(saved && kind == 0) * 8)
                                        & (u64::MAX >> (64 - cursor_bytes * 8))
                                );
                                assert_eq!(
                                    read(&mem, 1 + cursor_bytes as u64, cursor_bytes, endian),
                                    fp.wrapping_add(if saved {
                                        if kind == 1 { 32 } else { 16 }
                                    } else {
                                        0
                                    }) & (u64::MAX >> (64 - cursor_bytes * 8))
                                );
                                assert_eq!(
                                    read(&mem, 1 + 2 * cursor_bytes as u64, pb, endian),
                                    if saved { 208 } else { 224 }
                                );
                            }
                        }
                    }
                }
            }
        }
    }
}
