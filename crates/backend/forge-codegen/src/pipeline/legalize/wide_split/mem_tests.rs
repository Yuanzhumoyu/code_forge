//! 执行生产访存展开后的 IR，以独立字节模型验证范围、端序与值。
use super::*;
use forge_ir::ir::mem_flags::MemFlags;
use std::collections::HashMap;

fn execute(
    f: &Function,
    args: &[u64],
    memory: &mut HashMap<u64, u8>,
) -> (HashMap<Value, u64>, Vec<u64>, Vec<u64>) {
    let mut values: HashMap<Value, u64> = f
        .dfg
        .block_param_values(f.entry())
        .iter()
        .copied()
        .zip(args.iter().copied())
        .collect();
    let mut reads = Vec::new();
    let mut writes = Vec::new();
    let endian = f.types.borrow().data_layout.endianness;
    for &id in &f.dfg.block(f.entry()).inst_order {
        let inst = f.dfg.inst_data(id);
        if inst.is_tombstone() {
            continue;
        }
        let args: Vec<_> = inst.operands.iter().map(|v| values[v]).collect();
        let bits_of = |v| {
            f.types
                .borrow()
                .scalar_bits(f.dfg.value_type(v).unwrap())
                .unwrap()
        };
        let result = match inst.opcode {
            Opcode::Iconst => f
                .constants
                .as_i64(inst.immediates[0].as_const().unwrap())
                .unwrap() as u64,
            Opcode::Iadd => args[0].wrapping_add(args[1]),
            Opcode::Uextend | Opcode::Ireduce => args[0],
            Opcode::Ishl => args[0] << args[1],
            Opcode::Ushr => args[0] >> args[1],
            Opcode::Band => args[0] & args[1],
            Opcode::Bor => args[0] | args[1],
            Opcode::Load => {
                let bytes = bits_of(inst.results[0]).div_ceil(8);
                let mut result = 0;
                for j in 0..bytes {
                    let address = args[0] + u64::from(j);
                    reads.push(address);
                    let shift = if endian == Endianness::Little {
                        j
                    } else {
                        bytes - j - 1
                    } * 8;
                    result |=
                        u64::from(*memory.get(&address).expect("out-of-bounds read")) << shift;
                }
                result
            }
            Opcode::Store => {
                let bytes = bits_of(inst.operands[0]).div_ceil(8);
                for j in 0..bytes {
                    let address = args[1] + u64::from(j);
                    writes.push(address);
                    let shift = if endian == Endianness::Little {
                        j
                    } else {
                        bytes - j - 1
                    } * 8;
                    *memory.get_mut(&address).expect("out-of-bounds write") =
                        (args[0] >> shift) as u8;
                }
                continue;
            }
            op => panic!("unexpected opcode {op:?}"),
        };
        let value = inst.results[0];
        values.insert(value, result & mask_of(bits_of(value)));
    }
    (values, reads, writes)
}

#[test]
fn memory_limbs_cross_pointer_width_endian_and_partial_extent() {
    for ptr_bits in [8, 16, 32, 64] {
        for w in [8, 16, 32, 64] {
            for native in [Endianness::Little, Endianness::Big] {
                for endian in [Endianness::Little, Endianness::Big] {
                    for extra in [1, 7, 8, w] {
                        for unaligned in [false, true] {
                            let bits = w + extra;
                            let tc = TypeContext::new();
                            let wide = tc.int_ty(bits);
                            let mut b = FunctionBuilder::new(
                                "memory_limbs",
                                tc,
                                FunctionSignature::new(
                                    &[(TypeId::PTR, "src"), (TypeId::PTR, "dst")],
                                    &[],
                                ),
                            );
                            let mut dl = DataLayout::default();
                            dl.pointer_layout.insert(0, (ptr_bits / 8, ptr_bits / 8));
                            dl.endianness = native;
                            b.set_data_layout(dl);
                            let (entry, p) = b.create_entry_block();
                            b.switch_to_block(entry);
                            let mut flags = MemFlags::VOLATILE
                                | if endian == Endianness::Little {
                                    MemFlags::LITTLE_ENDIAN
                                } else {
                                    MemFlags::BIG_ENDIAN
                                };
                            if unaligned {
                                flags |= MemFlags::UNALIGNED;
                            }
                            let loaded = b.load_with_flags(p[0], wide, flags);
                            b.store_with_flags(loaded, p[1], flags);
                            b.ret(&[]);
                            let mut f = b.finish().unwrap();
                            let load = *f.dfg.block(entry).inst_order.first().unwrap();
                            let store = f.dfg.block(entry).inst_order[1];
                            let limbs = {
                                let mut e = LimbEmitter::new(&mut f);
                                let limbs = mem::load_limbs(&mut e, load, p[0], w, bits);
                                mem::store_limbs(&mut e, store, &limbs, p[1], w, bits);
                                e.kill(store);
                                e.kill(load);
                                limbs
                            };
                            Verifier::with_ctx(f.types.clone()).verify(&f).unwrap();
                            for (_, inst) in f.dfg.insts() {
                                if matches!(inst.opcode, Opcode::Load | Opcode::Store) {
                                    assert!(inst.mem_flags.is_volatile());
                                    assert!(!inst.mem_flags.intersects(
                                        MemFlags::BIG_ENDIAN | MemFlags::LITTLE_ENDIAN
                                    ));
                                }
                                if inst.opcode == Opcode::Iconst
                                    && f.dfg.value_type(inst.results[0]) == Some(TypeId::PTR)
                                {
                                    assert_eq!(
                                        f.constants
                                            .bits(inst.immediates[0].as_const().unwrap())
                                            .unwrap()
                                            .width,
                                        ptr_bits
                                    );
                                }
                            }
                            let bytes = u64::from(bits.div_ceil(8));
                            let src = 16;
                            let dst = (1u64 << (ptr_bits - 1)) + 16;
                            let mut memory = HashMap::new();
                            let mut input = Vec::new();
                            for j in 0..bytes {
                                let byte = (j * 37 + 0xa3) as u8;
                                input.push(byte);
                                memory.insert(src + j, byte);
                                memory.insert(dst + j, 0);
                            }
                            let number =
                                input.iter().enumerate().fold(0u128, |value, (j, byte)| {
                                    let index = if endian == Endianness::Little {
                                        j
                                    } else {
                                        bytes as usize - j - 1
                                    };
                                    value | (u128::from(*byte) << (index * 8))
                                }) & (u128::MAX >> (128 - bits));
                            let (values, mut reads, mut writes) =
                                execute(&f, &[src, dst], &mut memory);
                            for (k, limb) in limbs.iter().enumerate() {
                                assert_eq!(
                                    values[limb],
                                    (number >> (k as u32 * w)) as u64 & mask_of(w)
                                );
                            }
                            reads.sort_unstable();
                            writes.sort_unstable();
                            assert_eq!(reads, (src..src + bytes).collect::<Vec<_>>());
                            assert_eq!(writes, (dst..dst + bytes).collect::<Vec<_>>());
                            for j in 0..bytes {
                                let index = if endian == Endianness::Little {
                                    j
                                } else {
                                    bytes - j - 1
                                };
                                assert_eq!(memory[&(dst + j)], (number >> (index * 8)) as u8);
                            }
                        }
                    }
                }
            }
        }
    }
}

/// 真正通过编译入口，防止只有直接调用展开函数的矩阵通过、生产管线却绕过它。
#[cfg(all(target_arch = "x86_64", feature = "jit"))]
#[test]
fn jit_partial_integer_memory_keeps_neighbor_bytes() {
    crate::arch::x86::ensure_registered();
    for bits in [1u32, 3, 9, 24, 40, 65, 100, 127] {
        let tc = TypeContext::new();
        let ty = tc.int_ty(bits);
        let mut b = FunctionBuilder::new(
            "partial_memory",
            tc,
            FunctionSignature::new(
                &[(TypeId::PTR, "src"), (TypeId::PTR, "dst")],
                &[TypeId::I64],
            ),
        );
        let (entry, args) = b.create_entry_block();
        b.switch_to_block(entry);
        let value = b.load_with_flags(args[0], ty, MemFlags::VOLATILE | MemFlags::UNALIGNED);
        b.store_with_flags(value, args[1], MemFlags::VOLATILE | MemFlags::UNALIGNED);
        let result = if bits < 64 {
            b.uextend(value, TypeId::I64)
        } else {
            b.ireduce(value, TypeId::I64)
        };
        b.ret(&[result]);
        let mut module = Module::new();
        module.add_function(b.finish().unwrap());
        let mut jit = crate::jit::JitLoader::new(crate::arch::x86::TargetMachine::new());
        jit.compile_module(&module).unwrap();
        let function = jit
            .bind::<extern "C" fn(*const u8, *mut u8) -> u64>("partial_memory")
            .unwrap();
        let source: [u8; 18] = std::array::from_fn(|i| (i * 17 + 3) as u8);
        let mut destination = [0xa5u8; 18];
        // 两端都故意非对齐；除对象本身外的所有字节保持哨兵值。
        let actual =
            unsafe { function.call(source.as_ptr().add(1), destination.as_mut_ptr().add(1)) };
        let bytes = bits.div_ceil(8) as usize;
        let mut representation = [0u8; 16];
        representation[..bytes].copy_from_slice(&source[1..1 + bytes]);
        let expected = u128::from_le_bytes(representation) & (u128::MAX >> (128 - bits));
        assert_eq!(actual, expected as u64, "i{bits}");
        let mut output = [0xa5u8; 18];
        output[1..1 + bytes].copy_from_slice(&expected.to_le_bytes()[..bytes]);
        assert_eq!(destination, output, "i{bits}");
    }
}
