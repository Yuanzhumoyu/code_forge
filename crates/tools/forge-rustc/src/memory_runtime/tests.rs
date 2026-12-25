use super::*;
use code_forge::prelude::OptimizationLevel;

/// 有限观察器执行生产 IR；稀疏地址空间可模拟高地址，所有字节访问均要求已映射。
/// 结果按目标位宽截断；边上传参同时提交，避免把宿主整数或赋值顺序带入语义。
pub(crate) fn execute(
    f: &Function,
    args: &[u64],
    memory: &mut HashMap<u64, u8>,
) -> (u64, Vec<u64>, Vec<u64>) {
    let mut values: HashMap<Value, u64> = f
        .dfg
        .block_param_values(f.entry())
        .iter()
        .copied()
        .zip(args.iter().copied())
        .collect();
    let mut block = f.entry();
    let mut reads = Vec::new();
    let mut writes = Vec::new();
    for _ in 0..2048 {
        let body = f.dfg.block(block);
        for id in body.inst_order.iter().copied().chain([body.terminator()]) {
            let inst = f.dfg.inst_data(id);
            let args: Vec<_> = inst.operands.iter().map(|v| values[v]).collect();
            let result = match inst.opcode {
                Opcode::Iconst => f
                    .constants
                    .as_i64(inst.immediates[0].as_const().unwrap())
                    .unwrap() as u64,
                Opcode::Iadd | Opcode::GetElementPtr => {
                    if inst.opcode == Opcode::GetElementPtr {
                        assert!(inst.immediates.contains(&Immediate::Type(TypeId::I8)));
                        assert_eq!(args.len(), 2);
                    }
                    args[0].wrapping_add(args[1])
                }
                Opcode::Isub => args[0].wrapping_sub(args[1]),
                Opcode::Ishl => args[0] << args[1],
                Opcode::Ushr => args[0] >> args[1],
                Opcode::Band => args[0] & args[1],
                Opcode::Bor => args[0] | args[1],
                Opcode::Bxor => args[0] ^ args[1],
                Opcode::Ptrtoint | Opcode::Uextend | Opcode::Ireduce => args[0],
                Opcode::Sextend => {
                    let bits = f
                        .types
                        .borrow()
                        .scalar_bits(f.dfg.value_type(inst.operands[0]).unwrap())
                        .unwrap();
                    (((args[0] << (64 - bits)) as i64) >> (64 - bits)) as u64
                }
                Opcode::Icmp => {
                    let Immediate::IntCC(cc) = inst.immediates[0] else {
                        panic!("missing condition")
                    };
                    u64::from(match cc {
                        IntCC::Eq => args[0] == args[1],
                        IntCC::Ne => args[0] != args[1],
                        IntCC::Ult => args[0] < args[1],
                        IntCC::Ule => args[0] <= args[1],
                        IntCC::Ugt => args[0] > args[1],
                        IntCC::Uge => args[0] >= args[1],
                        _ => panic!("unexpected condition {cc:?}"),
                    })
                }
                Opcode::Load => {
                    let ty = f.dfg.value_type(inst.results[0]).unwrap();
                    let (width, endian) = {
                        let store = f.types.borrow();
                        (store.size_bytes(ty) as usize, store.data_layout.endianness)
                    };
                    let mut acc = 0u64;
                    for idx in 0..width {
                        let addr = args[0].wrapping_add(idx as u64);
                        reads.push(addr);
                        let byte = u64::from(*memory.get(&addr).expect("out-of-bounds read"));
                        match endian {
                            Endianness::Little => acc |= byte << (idx * 8),
                            Endianness::Big => acc = (acc << 8) | byte,
                        }
                    }
                    acc
                }
                Opcode::Store => {
                    let ty = f.dfg.value_type(inst.operands[0]).unwrap();
                    let (width, endian) = {
                        let store = f.types.borrow();
                        (store.size_bytes(ty) as usize, store.data_layout.endianness)
                    };
                    for idx in 0..width {
                        let addr = args[1].wrapping_add(idx as u64);
                        let byte = match endian {
                            Endianness::Little => (args[0] >> (idx * 8)) as u8,
                            Endianness::Big => (args[0] >> ((width - 1 - idx) * 8)) as u8,
                        };
                        *memory.get_mut(&addr).expect("out-of-bounds write") = byte;
                        writes.push(addr);
                    }
                    continue;
                }
                Opcode::Select => {
                    if args[0] != 0 {
                        args[1]
                    } else {
                        args[2]
                    }
                }
                Opcode::Ret => return (args[0], reads, writes),
                Opcode::Jmp | Opcode::Br => {
                    let (next, edge) = if let Some(jump) = f.dfg.term_jump(block) {
                        jump
                    } else {
                        let (cond, yes, yes_args, no, no_args) = f.dfg.term_branch(block).unwrap();
                        if values[&cond] != 0 {
                            (yes, yes_args)
                        } else {
                            (no, no_args)
                        }
                    };
                    let incoming: Vec<_> = edge.iter().map(|v| values[v]).collect();
                    for (param, value) in f.dfg.block_param_values(next).iter().zip(incoming) {
                        values.insert(*param, value);
                    }
                    block = next;
                    break;
                }
                op => panic!("unexpected observer opcode {op:?}"),
            };
            let value = inst.results[0];
            let bits = f
                .types
                .borrow()
                .scalar_bits(f.dfg.value_type(value).unwrap())
                .unwrap();
            values.insert(value, result & (u64::MAX >> (64 - bits)));
        }
    }
    panic!("{} failed to terminate", f.name);
}

#[test]
fn byte_contracts_across_pointer_widths_and_c_data_models() {
    for bits in [8u16, 16, 32, 64] {
        for int_bits in [16u16, 32, 64] {
            for endian in [Endianness::Little, Endianness::Big] {
                for align in [u32::from(bits / 8), 16] {
                    let mut data =
                        crate::types::data_layout_for(bits, endian, Mangling::WindowsCoff);
                    data.pointer_layout.insert(0, (u32::from(bits / 8), align));
                    let fs = functions(data.clone(), int_bits, false).unwrap();
                    let size_ty = RuntimeLayout::new(data, false).unwrap().size_ty;
                    let int_ty = c_int_type(int_bits).unwrap();
                    for f in &fs {
                        Verifier::with_ctx(f.types.clone()).verify(f).unwrap();
                        assert_eq!(
                            f.types.borrow().data_layout.pointer_layout[&0],
                            (u32::from(bits / 8), align)
                        );
                        for (_, inst) in f.dfg.insts() {
                            if inst.opcode == Opcode::GetElementPtr {
                                assert_eq!(f.dfg.value_type(inst.operands[1]), Some(size_ty));
                            }
                        }
                    }
                    assert_eq!(fs[0].param_types(), [TypeId::PTR, TypeId::PTR, size_ty]);
                    assert_eq!(fs[2].param_types(), [TypeId::PTR, int_ty, size_ty]);
                    assert_eq!(fs[3].return_types(), [int_ty]);
                    assert_eq!(fs[4].return_types(), [size_ty]);
                    let base = if bits == 8 { 0 } else { 1u64 << (bits - 1) };
                    let initial: HashMap<_, _> = (0..256u64)
                        .map(|i| (base + i, (i * 37 + 11) as u8))
                        .collect();
                    for n in [0u64, 1, 7, 25, 127] {
                        let mut memory = initial.clone();
                        let (result, reads, writes) =
                            execute(&fs[0], &[base, base + 128, n], &mut memory);
                        assert_eq!(result, base);
                        assert_eq!(reads.len(), n as usize);
                        assert_eq!(writes.len(), n as usize);
                        let mut expected = initial.clone();
                        for i in 0..n {
                            expected.insert(base + i, initial[&(base + 128 + i)]);
                        }
                        assert_eq!(memory, expected);
                    }
                    // 双向重叠和自复制，以调用前快照定义期望值。
                    for dst in [55u64, 63, 64, 65, 73] {
                        for n in [0u64, 1, 7, 25] {
                            let mut memory = initial.clone();
                            let (result, _, _) =
                                execute(&fs[1], &[base + dst, base + 64, n], &mut memory);
                            assert_eq!(result, base + dst);
                            let mut expected = initial.clone();
                            for i in 0..n {
                                expected.insert(base + dst + i, initial[&(base + 64 + i)]);
                            }
                            assert_eq!(memory, expected);
                        }
                    }
                    let int_mask = u64::MAX >> (64 - int_bits);
                    for c in [0, 0x180, int_mask] {
                        let mut memory = initial.clone();
                        let (result, reads, writes) = execute(&fs[2], &[base, c, 255], &mut memory);
                        assert_eq!(result, base);
                        assert!(reads.is_empty());
                        assert_eq!(writes.len(), 255);
                        for i in 0..255 {
                            assert_eq!(memory[&(base + i)], c as u8);
                        }
                        assert_eq!(memory[&(base + 255)], initial[&(base + 255)]);
                    }
                    for (a, b) in [(255u8, 0u8), (0, 255), (128, 127)] {
                        let mut memory = HashMap::from([(base + 1, a), (base + 2, b)]);
                        // n 的最高位为 1：不可误作有符号长度，首字节不同必须立即停止。
                        let n = 1u64 << (bits - 1);
                        let (result, reads, writes) =
                            execute(&fs[3], &[base + 1, base + 2, n], &mut memory);
                        assert_eq!(result, (i64::from(a) - i64::from(b)) as u64 & int_mask);
                        assert_eq!(reads, [base + 1, base + 2]);
                        assert!(writes.is_empty());
                    }
                    let mut memory =
                        HashMap::from([(base + 1, 255), (base + 2, 128), (base + 3, 0)]);
                    assert_eq!(execute(&fs[3], &[base + 1, base + 1, 3], &mut memory).0, 0);
                    let (length, reads, writes) = execute(&fs[4], &[base + 1], &mut memory);
                    assert_eq!(length, 2);
                    assert_eq!(reads, [base + 1, base + 2, base + 3]);
                    assert!(writes.is_empty());
                    // unmapped 地址确保零长度路径根本没有读写。
                    for f in &fs[..4] {
                        let (result, reads, writes) = execute(f, &[7, 9, 0], &mut HashMap::new());
                        assert_eq!(result, if f.name.as_str() == "memcmp" { 0 } else { 7 });
                        assert!(reads.is_empty() && writes.is_empty());
                    }
                }
            }
        }
    }
}

#[test]
fn memory_ir_compiles_for_each_shipped_c_abi() {
    // 除窄指针语义观察器外，还检验实际发行 ISA 的字节 load/store、块参数和 C ABI。
    // 这里是代码生成检查，不能冒充其它架构的原生运行结果。
    for conv in [
        ConvName::Win64,
        ConvName::SysV64,
        ConvName::Aapcs64,
        ConvName::Lp64d,
    ] {
        for level in [OptimizationLevel::O0, OptimizationLevel::O2] {
            let data = crate::types::data_layout_for(64, Endianness::Little, Mangling::Elf);
            for mut f in functions(data, 32, false).unwrap() {
                f.calling_convention = CallConvId::builtin(conv);
                let options = CompileOptions::new().with_opt_level(level);
                let result = match conv {
                    ConvName::Win64 | ConvName::SysV64 => {
                        CompileSession::new(code_forge::backend::x86::TargetMachine::new())
                            .with_options(options)
                            .compile(&f)
                    }
                    ConvName::Aapcs64 => {
                        CompileSession::new(code_forge::backend::arm64::TargetMachine::new())
                            .with_options(options)
                            .compile(&f)
                    }
                    _ => CompileSession::new(code_forge::backend::riscv64::TargetMachine::new())
                        .with_options(options)
                        .compile(&f),
                };
                result.unwrap_or_else(|error| panic!("{} / {conv:?} / {level:?}: {error}", f.name));
            }
        }
    }
}

#[test]
fn runtime_rejects_unknown_data_models() {
    for pointer in [
        None,
        Some((3, 1)),
        Some((16, 16)),
        Some((4, 0)),
        Some((4, 3)),
    ] {
        let mut data = DataLayout::default();
        data.pointer_layout.remove(&0);
        if let Some(pointer) = pointer {
            data.pointer_layout.insert(0, pointer);
        }
        assert!(functions(data, 32, false).is_err());
    }
    for int_bits in [0, 8, 24, 128] {
        assert!(functions(DataLayout::default(), int_bits, false).is_err());
    }
}
