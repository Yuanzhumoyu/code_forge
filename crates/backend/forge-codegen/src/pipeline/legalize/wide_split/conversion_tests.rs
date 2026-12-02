//! 用独立对象字节期望执行拆肢后的 IR；每个方向单独验证，不以转换往返作为正确性证据。
use super::*;
use forge_ir::entity::map::SecondaryMap;
use std::collections::HashMap;

/// 只解释拆肢后的标量 IR；每个结果按自己的类型截断，不能用宿主 u64 掩盖窄肢溢出。
pub(crate) fn execute(f: &Function, memory: &mut HashMap<u64, u8>, arguments: &[u64]) {
    let params = f.dfg.block_param_values(f.entry());
    assert_eq!(params.len(), arguments.len());
    // SSA 句柄是密集索引；已定义状态由容器保留，未定义值仍报错。
    // 对象地址可稀疏分布，内存仍按实际地址和独立字节期望验证。
    let mut values: SecondaryMap<Value, u64> = params
        .iter()
        .copied()
        .zip(arguments.iter().copied())
        .collect();
    let mut next = 64;
    let store = f.types.borrow();
    let mut block = f.entry();
    // 整数除法等合法化可建立循环；入边参数必须同时赋值，不能顺序覆盖 phi。
    for _ in 0..100_000 {
        for &id in &f.dfg.block(block).inst_order {
            let inst = f.dfg.inst_data(id);
            if inst.is_tombstone() {
                continue;
            }
            let args: smallvec::SmallVec<[u64; 4]> =
                inst.operands.iter().map(|&v| values[v]).collect();
            let bits = |v| store.scalar_bits(f.dfg.value_type(v).unwrap()).unwrap();
            let signed = |v: u64, n| ((v << (64 - n)) as i64) >> (64 - n);
            let value = match inst.opcode {
                Opcode::Alloca => {
                    let info = AllocaInfo::decode(&inst.immediates).unwrap();
                    let bytes = u64::from(store.allocation_size(info.element)) * info.count;
                    let at = next;
                    next += bytes + 1;
                    assert!(next < 128);
                    for i in 0..bytes {
                        assert!(memory.insert(at + i, 0xcc).is_none());
                    }
                    at
                }
                Opcode::Iconst => {
                    f.constants
                        .bits(inst.immediates[0].as_const().unwrap())
                        .unwrap()
                        .bits as u64
                }
                Opcode::Copy
                | Opcode::Uextend
                | Opcode::Ireduce
                | Opcode::Inttoptr
                | Opcode::Ptrtoint => args[0],
                Opcode::Sextend => signed(args[0], bits(inst.operands[0])) as u64,
                Opcode::Clz => u64::from(args[0].leading_zeros() - (64 - bits(inst.operands[0]))),
                Opcode::Ctz => u64::from(args[0].trailing_zeros().min(bits(inst.operands[0]))),
                Opcode::Popcnt => u64::from(args[0].count_ones()),
                Opcode::Bitreverse => args[0].reverse_bits() >> (64 - bits(inst.operands[0])),
                Opcode::Bswap => args[0].swap_bytes() >> (64 - bits(inst.operands[0])),
                Opcode::Iadd => args[0].wrapping_add(args[1]),
                Opcode::Isub => args[0].wrapping_sub(args[1]),
                Opcode::Imul => args[0].wrapping_mul(args[1]),
                Opcode::Udiv => args[0] / args[1],
                Opcode::Urem => args[0] % args[1],
                Opcode::Icmp => match inst.immediates[0] {
                    Immediate::IntCC(IntCC::Eq) => u64::from(args[0] == args[1]),
                    Immediate::IntCC(IntCC::Ne) => u64::from(args[0] != args[1]),
                    Immediate::IntCC(IntCC::Ult) => u64::from(args[0] < args[1]),
                    Immediate::IntCC(IntCC::Ule) => u64::from(args[0] <= args[1]),
                    Immediate::IntCC(IntCC::Ugt) => u64::from(args[0] > args[1]),
                    Immediate::IntCC(IntCC::Uge) => u64::from(args[0] >= args[1]),
                    Immediate::IntCC(cc) => {
                        let a = signed(args[0], bits(inst.operands[0]));
                        let b = signed(args[1], bits(inst.operands[1]));
                        u64::from(match cc {
                            IntCC::Slt => a < b,
                            IntCC::Sle => a <= b,
                            IntCC::Sgt => a > b,
                            IntCC::Sge => a >= b,
                            _ => unreachable!(),
                        })
                    }
                    other => panic!("unexpected comparison {other:?}"),
                },
                Opcode::Band => args[0] & args[1],
                Opcode::Bor => args[0] | args[1],
                Opcode::Bxor => args[0] ^ args[1],
                Opcode::Bnot => !args[0],
                Opcode::Select => {
                    if args[0] != 0 {
                        args[1]
                    } else {
                        args[2]
                    }
                }
                Opcode::Ishl => {
                    if args[1] >= 64 {
                        0
                    } else {
                        args[0] << args[1]
                    }
                }
                Opcode::Ushr => {
                    if args[1] >= 64 {
                        0
                    } else {
                        args[0] >> args[1]
                    }
                }
                Opcode::Sshr => (signed(args[0], bits(inst.operands[0])) >> args[1].min(63)) as u64,
                Opcode::Load | Opcode::Fload => {
                    let size = store.size_bytes(f.dfg.value_type(inst.results[0]).unwrap());
                    assert!(size <= 8);
                    let mut value = 0;
                    for i in 0..size {
                        let shift = if store.data_layout.endianness == Endianness::Little {
                            i
                        } else {
                            size - i - 1
                        } * 8;
                        value |= u64::from(
                            *memory
                                .get(&(args[0] + u64::from(i)))
                                .expect("out-of-bounds load"),
                        ) << shift;
                    }
                    value
                }
                Opcode::Store | Opcode::Fstore => {
                    let size = store.size_bytes(f.dfg.value_type(inst.operands[0]).unwrap());
                    assert!(size <= 8);
                    for i in 0..size {
                        let shift = if store.data_layout.endianness == Endianness::Little {
                            i
                        } else {
                            size - i - 1
                        } * 8;
                        *memory
                            .get_mut(&(args[1] + u64::from(i)))
                            .expect("out-of-bounds store") = (args[0] >> shift) as u8;
                    }
                    continue;
                }
                other => panic!("unexpected instruction {other:?}"),
            };
            let result = inst.results[0];
            assert!(bits(result) <= 64);
            values.insert(result, value & mask_of(bits(result)));
        }
        let (target, args) = match f.dfg.term_kind(block).unwrap() {
            TermKind::Return => return,
            TermKind::Jump => f.dfg.term_jump(block).unwrap(),
            TermKind::Branch => {
                let (cond, yes, yes_args, no, no_args) = f.dfg.term_branch(block).unwrap();
                if values[cond] != 0 {
                    (yes, yes_args)
                } else {
                    (no, no_args)
                }
            }
            other => panic!("unexpected terminator {other:?}"),
        };
        let incoming: smallvec::SmallVec<[u64; 4]> = args.iter().map(|&v| values[v]).collect();
        for (&param, value) in f.dfg.block_param_values(target).iter().zip(incoming) {
            values.insert(param, value);
        }
        block = target;
    }
    panic!("model execution exceeded its block budget");
}

/// 数值字节在期望模型中按低位到高位保存；只有放入内存时才应用目标端序。
fn bytes(bits: u32, negative: bool) -> Vec<u8> {
    let mut bytes: Vec<_> = (0..bits.div_ceil(8))
        .map(|i| (0xa3 + i * 37) as u8)
        .collect();
    let top = ((bits - 1) % 8) as u8;
    let last = bytes.last_mut().unwrap();
    *last &= (u16::from(u8::MAX) >> (7 - top)) as u8;
    if negative {
        *last |= 1 << top;
    } else {
        *last &= !(1 << top);
    }
    bytes
}

fn check(w: u32, pointer: u32, endian: Endianness, from: u32, to: u32, op: Opcode, space: u32) {
    let types = TypeContext::new();
    let pointer_ty = types.pointer_ty(space);
    let src = if op == Opcode::Ptrtoint {
        pointer_ty
    } else {
        types.int_ty(from)
    };
    let dst = if op == Opcode::Inttoptr {
        pointer_ty
    } else {
        types.int_ty(to)
    };
    let mut b = FunctionBuilder::new(
        "conversion",
        types,
        FunctionSignature::new(&[(TypeId::PTR, "src"), (TypeId::PTR, "dst")], &[]),
    );
    let mut layout = DataLayout {
        endianness: endian,
        ..Default::default()
    };
    // 非默认地址空间专门使用不同宽度；不能让 pointer(0) 的碰巧一致掩盖错误。
    layout
        .pointer_layout
        .insert(0, (if space == 0 { pointer / 8 } else { 4 }, 1));
    layout
        .pointer_layout
        .insert(space, (pointer / 8, (pointer / 8).min(4)));
    b.set_data_layout(layout);
    let (_, p) = b.create_entry_block();
    let value = b.load(p[0], src);
    let value = match op {
        Opcode::Inttoptr => b.inttoptr(value, dst),
        Opcode::Ptrtoint => b.ptrtoint(value, dst),
        Opcode::Uextend => b.uextend(value, dst),
        Opcode::Sextend => b.sextend(value, dst),
        Opcode::Ireduce => b.ireduce(value, dst),
        _ => unreachable!(),
    };
    b.store(value, p[1]);
    b.ret(&[]);
    let mut f = b.finish().unwrap();
    let location = forge_ir::analysis::debug_info::SourceLocation::new("convert.rs", 19, 7);
    let original: Vec<_> = f.dfg.insts().map(|(id, _)| id).collect();
    for id in original {
        f.dfg.inst_mut(id).loc = Some(location.clone());
    }
    Verifier::with_ctx(f.types.clone()).verify(&f).unwrap();
    split(&mut f, w).unwrap();
    Verifier::with_ctx(f.types.clone()).verify(&f).unwrap();
    assert_eq!(split(&mut f, w).unwrap().total(), 0, "转换展开应幂等");
    for (_, inst) in f.dfg.insts().filter(|(_, i)| !i.is_tombstone()) {
        assert_eq!(inst.loc.as_ref(), Some(&location), "展开不得丢失源码位置");
        for value in inst.results.iter().chain(&inst.operands) {
            let store = f.types.borrow();
            let ty = f.dfg.value_type(*value).unwrap();
            assert!(!store.is_int(ty) || store.scalar_bits(ty).unwrap() <= w);
        }
    }
    for negative in [false, true] {
        let input = bytes(from, negative);
        let mut expected = input.clone();
        // 符号扩展从原位宽的符号位开始，包含源末字节未使用的高位。
        if op == Opcode::Sextend && negative {
            let used = from % 8;
            if used != 0 {
                *expected.last_mut().unwrap() |= u8::MAX << used;
            }
        }
        expected.resize(
            to.div_ceil(8) as usize,
            if op == Opcode::Sextend && negative {
                0xff
            } else {
                0
            },
        );
        if !to.is_multiple_of(8) {
            *expected.last_mut().unwrap() &= (1 << (to % 8)) - 1;
        }
        let mut memory = HashMap::new();
        for (i, byte) in input.iter().enumerate() {
            let i = if endian == Endianness::Little {
                i
            } else {
                input.len() - i - 1
            };
            memory.insert(16 + i as u64, *byte);
        }
        for i in 0..expected.len() {
            memory.insert(128 + i as u64, 0xdd);
        }
        execute(&f, &mut memory, &[16, 128]);
        for (i, byte) in expected.iter().enumerate() {
            let i = if endian == Endianness::Little {
                i
            } else {
                expected.len() - i - 1
            };
            assert_eq!(
                memory[&(128 + i as u64)],
                *byte,
                "W={w}, ptr={pointer}, {from}->{to}, {op:?}, {endian:?}, sign={negative}"
            );
        }
    }
}

#[test]
fn pointer_integer_conversions_cross_widths_address_spaces_and_endian() {
    for w in [8, 16, 32, 64] {
        for pointer in [8, 16, 32, 64] {
            for endian in [Endianness::Little, Endianness::Big] {
                for space in [0, 3] {
                    for bits in [1, w - 1, w, w + 1, 2 * w - 1, 2 * w + 1, 3 * w - 1] {
                        check(w, pointer, endian, bits, pointer, Opcode::Inttoptr, space);
                        check(w, pointer, endian, pointer, bits, Opcode::Ptrtoint, space);
                    }
                }
            }
        }
    }
}

#[test]
fn wide_integer_resize_preserves_high_limbs_and_partial_sign_bits() {
    for w in [8, 16, 32, 64] {
        for endian in [Endianness::Little, Endianness::Big] {
            for from in [w + 1, 2 * w - 1, 2 * w + 1, 3 * w - 1] {
                for to in [w + 1, 2 * w - 1, 2 * w + 1, 3 * w - 1] {
                    if from > to {
                        check(w, 32, endian, from, to, Opcode::Ireduce, 0);
                    }
                    if from < to {
                        for op in [Opcode::Uextend, Opcode::Sextend] {
                            check(w, 32, endian, from, to, op, 0);
                        }
                    }
                }
            }
        }
    }
}
