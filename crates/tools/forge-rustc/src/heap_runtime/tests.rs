use super::*;

/// 有限 IR 观察器：按结果类型截断整数，按目标端序写内存；未知指令直接失败。
/// 它执行生产 alloc IR，既不调用堆的布局计算，也不把宿主 usize 当目标整数。
fn execute_alloc(f: &Function, size: u64, align: u64) -> (u64, Vec<u64>, Vec<u8>) {
    let mut values: HashMap<Value, u64> = f
        .dfg
        .block_param_values(f.entry())
        .iter()
        .copied()
        .zip([size, align])
        .collect();
    let mut block = f.entry();
    let mut calls = Vec::new();
    let mut memory = vec![0u8; 256];
    for _ in 0..10 {
        let body = f.dfg.block(block);
        for id in body.inst_order.iter().copied().chain([body.terminator()]) {
            let inst = f.dfg.inst_data(id);
            let args: Vec<_> = inst.operands.iter().map(|v| values[v]).collect();
            let value = match inst.opcode {
                Opcode::Iconst => f
                    .constants
                    .as_i64(inst.immediates[0].as_const().unwrap())
                    .unwrap() as u64,
                Opcode::Iadd => args[0].wrapping_add(args[1]),
                Opcode::Isub => args[0].wrapping_sub(args[1]),
                Opcode::Band => args[0] & args[1],
                Opcode::Inttoptr | Opcode::Ptrtoint => args[0],
                Opcode::IsNotNull => u64::from(args[0] != 0),
                Opcode::Icmp => {
                    let Immediate::IntCC(cc) = inst.immediates[0] else {
                        panic!("missing condition")
                    };
                    u64::from(match cc {
                        IntCC::Eq => args[0] == args[1],
                        IntCC::Ne => args[0] != args[1],
                        IntCC::Ult => args[0] < args[1],
                        IntCC::Ule => args[0] <= args[1],
                        _ => panic!("unsupported condition"),
                    })
                }
                Opcode::Select => {
                    if args[0] != 0 {
                        args[1]
                    } else {
                        args[2]
                    }
                }
                Opcode::Call => {
                    assert_eq!(args[0], 0);
                    assert_eq!(&args[2..], &[0x3000, 4]);
                    calls.push(args[1]);
                    if args[1] <= 128 { 32 } else { 0 }
                }
                Opcode::Store => {
                    let types = f.types.borrow();
                    let width = types.data_layout.pointer_size(0) as usize;
                    let bytes = if types.data_layout.endianness == Endianness::Little {
                        args[0].to_le_bytes()[..width].to_vec()
                    } else {
                        args[0].to_be_bytes()[8 - width..].to_vec()
                    };
                    let start = args[1] as usize;
                    memory[start..start + width].copy_from_slice(&bytes);
                    continue;
                }
                Opcode::Ret => return (args[0], calls, memory),
                Opcode::Br => {
                    let (_, yes, _, no, _) = f.dfg.term_branch(block).unwrap();
                    block = if args[0] != 0 { yes } else { no };
                    break;
                }
                op => panic!("unsupported observer opcode: {op:?}"),
            };
            let result = inst.results[0];
            let ty = f.dfg.value_type(result).unwrap();
            let bits = f.types.borrow().scalar_bits(ty).unwrap();
            let mask = u64::MAX >> (64 - bits);
            values.insert(result, value & mask);
        }
    }
    panic!("allocator did not return");
}

#[test]
fn heap_ir_respects_target_width_alignment_and_endianness() {
    for bits in [8u16, 16, 32, 64] {
        for endian in [Endianness::Little, Endianness::Big] {
            for pointer_align in [u32::from(bits / 8), 16] {
                let mut data = crate::types::data_layout_for(bits, endian, Mangling::WindowsCoff);
                data.pointer_layout
                    .insert(0, (u32::from(bits / 8), pointer_align));
                let target = HeapLayout::new(data, false).unwrap();
                let mut table = FuncRefTable::default();
                for f in [
                    alloc(&mut table, &target),
                    dealloc(&mut table, &target),
                    alloc_zeroed(&mut table, &target),
                    realloc(&mut table, &target),
                ] {
                    let f = f.unwrap();
                    code_forge::ir::verify::Verifier::with_ctx(f.types.clone())
                        .verify(&f)
                        .unwrap();
                    assert_eq!(
                        f.types.borrow().data_layout.pointer_size(0),
                        u32::from(bits / 8)
                    );
                    assert!(
                        f.param_types()
                            .iter()
                            .all(|ty| *ty == TypeId::PTR || *ty == target.size_ty)
                    );
                }
                let f = alloc(&mut table, &target).unwrap();
                let (address, calls, memory) = execute_alloc(&f, 13, 32);
                assert_eq!(address, 64, "{bits} / {endian:?}");
                assert!(calls[0] >= address - 32 + 13);
                let width = usize::from(bits / 8);
                let header = width.div_ceil(pointer_align as usize) * pointer_align as usize;
                let bytes = &memory[64 - header..64 - header + width];
                let base = if endian == Endianness::Little {
                    bytes
                        .iter()
                        .rev()
                        .fold(0u64, |n, b| n * 256 + u64::from(*b))
                } else {
                    bytes.iter().fold(0u64, |n, b| n * 256 + u64::from(*b))
                };
                assert_eq!(base, 32);
                assert!(memory[64..77].iter().all(|byte| *byte == 0));
                let high_bit = 1u64 << (bits - 1);
                for (size, align) in [
                    (0, 1),
                    (13, 0),
                    (13, 3),
                    (13, high_bit),
                    (high_bit - 1, 1),
                    (high_bit, 8),
                ] {
                    let (result, calls, memory) = execute_alloc(&f, size, align);
                    assert_eq!(result, 0, "{bits} / size={size} / align={align}");
                    assert!(
                        calls.is_empty(),
                        "overflow must be rejected before OS allocation"
                    );
                    assert!(memory.iter().all(|b| *b == 0));
                }
            }
        }
    }
}

#[test]
fn heap_rejects_missing_or_unrepresentable_pointer_layout() {
    for layout in [
        None,
        Some((3, 1)),
        Some((16, 16)),
        Some((4, 3)),
        Some((4, 0)),
    ] {
        let mut data = DataLayout::default();
        data.pointer_layout.remove(&0);
        if let Some(layout) = layout {
            data.pointer_layout.insert(0, layout);
        }
        assert!(HeapLayout::new(data, false).is_err());
    }
}
