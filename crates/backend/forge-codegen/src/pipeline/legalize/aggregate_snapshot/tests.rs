use super::*;
use forge_ir::ir::mem_flags::MemFlags;
use std::collections::HashMap;

#[cfg(test)]
mod incoming;
#[cfg(test)]
mod outgoing;

/// 字节观察器只给对象与 alloca 映射空间，越界访问立即失败，独立记录 volatile 轨迹。
fn execute(f: &Function, args: &[u64], memory: &mut HashMap<u64, u8>) -> (Vec<u64>, Vec<u64>) {
    let mut values: HashMap<_, _> = f
        .dfg
        .block_param_values(f.entry())
        .iter()
        .copied()
        .zip(args.iter().copied())
        .collect();
    let mut next_slot = 64u64;
    let mut reads = Vec::new();
    let mut writes = Vec::new();
    for &id in &f.dfg.block(f.entry()).inst_order {
        let inst = f.dfg.inst_data(id);
        if inst.is_tombstone() {
            continue;
        }
        let args: Vec<_> = inst.operands.iter().map(|v| values[v]).collect();
        let value = match inst.opcode {
            Opcode::Alloca => {
                let Immediate::Uint(n) = inst.immediates[1] else {
                    panic!("alloca size")
                };
                let p = next_slot;
                next_slot += n + 1;
                for i in 0..n {
                    assert!(memory.insert(p + i, 0xcc).is_none());
                }
                p
            }
            Opcode::Iconst => f
                .constants
                .as_i64(inst.immediates[0].as_const().unwrap())
                .unwrap() as u64,
            Opcode::Iadd => args[0].wrapping_add(args[1]),
            Opcode::Ishl => args[0] << args[1],
            Opcode::Ushr => args[0] >> args[1],
            Opcode::Bor => args[0] | args[1],
            Opcode::Copy
            | Opcode::Uextend
            | Opcode::Ireduce
            | Opcode::Bitcast
            | Opcode::Inttoptr
            | Opcode::Ptrtoint => args[0],
            Opcode::Load | Opcode::Fload => {
                let store = f.types.borrow();
                let bytes = store.size_bytes(f.dfg.value_type(inst.results[0]).unwrap());
                if inst.mem_flags.is_volatile() {
                    reads.push(args[0]);
                }
                let mut value = 0;
                for i in 0..bytes {
                    let shift = match store.data_layout.endianness {
                        Endianness::Little => i,
                        Endianness::Big => bytes - 1 - i,
                    } * 8;
                    value |= u64::from(
                        *memory
                            .get(&(args[0] + u64::from(i)))
                            .expect("out-of-bounds read"),
                    ) << shift;
                }
                value
            }
            Opcode::Store | Opcode::Fstore => {
                let ty = f.dfg.value_type(inst.operands[0]).unwrap();
                let store = f.types.borrow();
                let bytes = store.size_bytes(ty);
                if inst.mem_flags.is_volatile() {
                    writes.push(args[1]);
                }
                for i in 0..bytes {
                    let shift = match store.data_layout.endianness {
                        Endianness::Little => i,
                        Endianness::Big => bytes - 1 - i,
                    } * 8;
                    *memory
                        .get_mut(&(args[1] + u64::from(i)))
                        .expect("out-of-bounds write") = (args[0] >> shift) as u8;
                }
                continue;
            }
            op => panic!("unexpected opcode {op:?}"),
        };
        let result = inst.results[0];
        let bits = f
            .types
            .borrow()
            .scalar_bits(f.dfg.value_type(result).unwrap())
            .unwrap();
        values.insert(result, value & (u64::MAX >> (64 - bits)));
    }
    (reads, writes)
}

fn lower(f: &mut Function) {
    capture_loads(f).unwrap();
    super::super::insertvalue::expand_insertvalues(f).unwrap();
    super::super::extractvalue::expand_extractvalues(f).unwrap();
    super::super::agg_store::expand_agg_stores(f).unwrap();
    super::super::agg_param::expand_large_aggs(f, &mut Default::default()).unwrap();
    Verifier::with_ctx(f.types.clone()).verify(f).unwrap();
}

#[test]
fn aggregate_snapshot_is_eager_exact_and_observable_on_all_pointer_widths() {
    for bits in [8, 16, 32, 64] {
        for endian in [Endianness::Little, Endianness::Big] {
            for size in [0, 1, 3, 7, 9, 17] {
                let tc = TypeContext::new();
                let ty = tc.borrow_mut().array_ty(TypeId::I8, size);
                let mut b = FunctionBuilder::new(
                    "snapshot",
                    tc,
                    FunctionSignature::new(&[(TypeId::PTR, "src"), (TypeId::PTR, "dst")], &[]),
                );
                let mut dl = DataLayout {
                    endianness: endian,
                    ..Default::default()
                };
                dl.pointer_layout.insert(0, (bits / 8, bits / 8));
                b.set_data_layout(dl);
                let (entry, p) = b.create_entry_block();
                b.switch_to_block(entry);
                let value = b.load_with_flags(p[0], ty, MemFlags::VOLATILE);
                if size != 0 {
                    let changed = b.const_int(0xee, TypeId::I8);
                    b.store(changed, p[0]);
                }
                b.store_with_flags(value, p[1], MemFlags::VOLATILE);
                b.store_with_flags(value, p[1], MemFlags::VOLATILE);
                // 未使用的聚合 volatile load 仍然完整读取一次。
                b.load_with_flags(p[0], ty, MemFlags::VOLATILE);
                b.ret(&[]);
                let mut f = b.finish().unwrap();
                lower(&mut f);
                let src = 1;
                let dst = (1u64 << (bits - 1)) + 1;
                let mut memory = HashMap::new();
                for i in 0..size {
                    memory.insert(src + i, (i * 13 + 7) as u8);
                    memory.insert(dst + i, 0);
                }
                let (reads, writes) = execute(&f, &[src, dst], &mut memory);
                assert_eq!(
                    reads,
                    (src..src + size).chain(src..src + size).collect::<Vec<_>>()
                );
                assert_eq!(
                    writes,
                    (dst..dst + size).chain(dst..dst + size).collect::<Vec<_>>()
                );
                for i in 0..size {
                    assert_eq!(memory[&(dst + i)], (i * 13 + 7) as u8);
                }
            }
        }
    }
}

#[test]
fn aggregate_constant_store_preserves_packed_fields_and_tail() {
    for bits in [8, 16, 32, 64] {
        for endian in [Endianness::Little, Endianness::Big] {
            let tc = TypeContext::new();
            let ty = tc
                .borrow_mut()
                .struct_anon(vec![TypeId::I8, TypeId::I16, TypeId::I32], true);
            let mut b = FunctionBuilder::new(
                "constant",
                tc,
                FunctionSignature::new(&[(TypeId::PTR, "dst")], &[]),
            );
            let mut dl = DataLayout {
                endianness: endian,
                ..Default::default()
            };
            dl.pointer_layout.insert(0, (bits / 8, bits / 8));
            b.set_data_layout(dl);
            let (entry, p) = b.create_entry_block();
            b.switch_to_block(entry);
            b.ret(&[]);
            let mut f = b.finish().unwrap();
            let children = vec![
                f.constants.intern_int(0x39, 8),
                f.constants.intern_int(0x1234, 16),
                f.constants.intern_int(0x56789abc, 32),
            ];
            let cid = f.constants.intern_agg(ty, children);
            let value = f.dfg.make_value(ty, ValueDef::AggConst(cid));
            let inst = f.make_inst(
                Opcode::Store,
                entry,
                smallvec::smallvec![value, p[0]],
                smallvec::smallvec![],
                &[],
                InstFlags::SIDE_EFFECT,
            );
            f.dfg.inst_mut(inst).mem_flags = MemFlags::VOLATILE;
            lower(&mut f);
            let dst = (1u64 << (bits - 1)) + 1;
            let mut memory = (dst..dst + 7).map(|p| (p, 0)).collect();
            let (reads, writes) = execute(&f, &[dst], &mut memory);
            assert!(reads.is_empty());
            assert_eq!(writes, (dst..dst + 7).collect::<Vec<_>>());
            let expected = if endian == Endianness::Little {
                [0x39, 0x34, 0x12, 0xbc, 0x9a, 0x78, 0x56]
            } else {
                [0x39, 0x12, 0x34, 0x56, 0x78, 0x9a, 0xbc]
            };
            for (i, byte) in expected.iter().enumerate() {
                assert_eq!(memory[&(dst + i as u64)], *byte);
            }
        }
    }
}

/// 字段跨多个载体且未对齐：按独立字节序列检查结果，不绑定具体移位序列。
#[test]
fn nested_field_crosses_carriers_of_each_width_and_endian() {
    for pointer_bits in [8, 16, 32, 64] {
        for carrier_bits in [8, 16, 32, 64] {
            for endian in [Endianness::Little, Endianness::Big] {
                let tc = TypeContext::new();
                let inner = tc.array_ty(TypeId::I8, 7);
                let carrier = tc.int_ty(carrier_bits);
                let mut b = FunctionBuilder::new(
                    "nested",
                    tc,
                    FunctionSignature::new(&[(TypeId::PTR, "dst")], &[]),
                );
                let mut dl = DataLayout {
                    endianness: endian,
                    ..Default::default()
                };
                dl.pointer_layout
                    .insert(0, (pointer_bits / 8, pointer_bits / 8));
                b.set_data_layout(dl);
                let (entry, p) = b.create_entry_block();
                b.switch_to_block(entry);
                let bytes: Vec<u8> = (1..=16).collect();
                let words: Vec<_> = bytes
                    .chunks((carrier_bits / 8) as usize)
                    .map(|chunk| {
                        let mut value = 0u64;
                        for (i, byte) in chunk.iter().enumerate() {
                            let shift = if endian == Endianness::Little {
                                i
                            } else {
                                chunk.len() - i - 1
                            };
                            value |= u64::from(*byte) << (shift * 8);
                        }
                        b.const_int(i128::from(value), carrier)
                    })
                    .collect();
                let field = b.undef(inner);
                b.ret(&[]);
                let mut f = b.finish().unwrap();
                let ValueDef::Inst(inst, _) = f.dfg.value_data(field).def else {
                    unreachable!()
                };
                let parts: Vec<_> = (0..words.len())
                    .map(|index| forge_abi::RegisterPart {
                        offset: index as u32 * carrier_bits / 8,
                        size: carrier_bits / 8,
                        carrier: forge_abi::Carrier::Integer { bits: carrier_bits },
                    })
                    .collect();
                let (_, whole) = super::super::common::place_addr_of_slot(&mut f, entry, 16, 1);
                super::super::carriers::store(&mut f, entry, whole, &parts, &words).unwrap();
                let src = object_memory::offset(&mut f, entry, whole, 3);
                f.tombstone_inst(inst);
                object_memory::copy(&mut f, entry, src, p[0], 7, None, None);
                Verifier::with_ctx(f.types.clone()).verify(&f).unwrap();
                let mut memory = (192..199).map(|addr| (addr, 0)).collect();
                execute(&f, &[192], &mut memory);
                for i in 0..7 {
                    assert_eq!(memory[&(192 + i as u64)], bytes[3 + i]);
                }
            }
        }
    }
}

/// 运行真实入口物化器，再用独立字节观察器检查对象内容和短尾越界。
/// 地址宽度、寄存器容量分别变化；8 位指针并不意味着只能使用 8 位计算载体。
#[test]
fn entry_carriers_preserve_bytes_across_pointer_width_register_width_and_endian() {
    use forge_abi::{ArgLoc, Carrier, Placement, RegRef, RegisterPart};
    for pointer_bits in [8, 16, 32, 64] {
        for register_bits in [8, 16, 32, 64] {
            for endian in [Endianness::Little, Endianness::Big] {
                for size in [1, 3, 7, 9, 17] {
                    let tc = TypeContext::new();
                    let object = tc.array_ty(TypeId::I8, size as u64);
                    let mut b = FunctionBuilder::new(
                        "entry_bytes",
                        tc,
                        FunctionSignature::new(&[(TypeId::PTR, "dst"), (object, "obj")], &[]),
                    );
                    let mut dl = DataLayout {
                        endianness: endian,
                        ..Default::default()
                    };
                    dl.pointer_layout
                        .insert(0, (pointer_bits / 8, pointer_bits / 8));
                    b.set_data_layout(dl);
                    let (_, args) = b.create_entry_block();
                    b.store(args[1], args[0]);
                    b.ret(&[]);
                    let mut f = b.finish().unwrap();
                    let width = register_bits / 8;
                    let parts: Vec<_> = (0..size)
                        .step_by(width as usize)
                        .map(|offset| RegisterPart {
                            offset,
                            size: width.min(size - offset),
                            carrier: Carrier::Integer {
                                bits: register_bits,
                            },
                        })
                        .collect();
                    let regs = (0..parts.len())
                        .map(|i| {
                            RegRef::new(
                                i as u32,
                                i as u32,
                                RegClass::GPR(register_bits as u16),
                                format!("r{i}"),
                            )
                        })
                        .collect();
                    let edges = super::super::plan::AbiEdges {
                        params: vec![super::super::plan::ParamEdge {
                            index: 1,
                            loc: ArgLoc {
                                what: "obj".into(),
                                index: Some(1),
                                size,
                                place: Placement::RegGroup { regs },
                                parts: parts.clone(),
                                copies: vec![],
                            },
                        }],
                        ..Default::default()
                    };
                    let mut places = Default::default();
                    super::super::agg_param::expand_large_agg_params(&mut f, &edges, &mut places)
                        .unwrap();
                    super::super::materialize::materialize_memory_uses(&mut f, &mut places)
                        .unwrap();
                    Verifier::with_ctx(f.types.clone()).verify(&f).unwrap();
                    let bytes: Vec<_> = (0..size).map(|i| (i * 13 + 129) as u8).collect();
                    let mut values = vec![192];
                    for part in parts {
                        let mut word = 0;
                        for i in 0..part.size {
                            let index = if endian == Endianness::Little {
                                i
                            } else {
                                width - i - 1
                            };
                            word |= u64::from(bytes[(part.offset + i) as usize]) << (8 * index);
                        }
                        values.push(word);
                    }
                    let mut memory = (192..192 + u64::from(size)).map(|a| (a, 0)).collect();
                    execute(&f, &values, &mut memory);
                    for (i, byte) in bytes.into_iter().enumerate() {
                        assert_eq!(memory[&(192 + i as u64)], byte);
                    }
                }
            }
        }
    }
}

#[cfg(all(target_arch = "x86_64", feature = "jit"))]
#[test]
fn jit_call_receives_the_snapshot_before_source_mutation() {
    use crate::{CompileContext, CompileOptions};
    use forge_opt::OptimizationLevel;
    use std::sync::Arc;
    for level in [OptimizationLevel::O0, OptimizationLevel::O2] {
        for fields in [1, 2] {
            let tc = TypeContext::new();
            let ty = tc
                .borrow_mut()
                .struct_anon(vec![TypeId::I64; fields], false);
            let mut m = Module::new();
            let mut b = FunctionBuilder::new(
                "callee",
                tc.clone(),
                FunctionSignature::new(&[(ty, "value")], &[TypeId::I64]),
            );
            let (entry, p) = b.create_entry_block();
            b.switch_to_block(entry);
            let first = b.extract_value(p[0], 0);
            let result = if fields == 2 {
                let second = b.extract_value(p[0], 1);
                b.iadd(first, second)
            } else {
                first
            };
            b.ret(&[result]);
            let callee = m.add_function(b.finish().unwrap());
            let mut b = FunctionBuilder::new(
                "caller",
                tc,
                FunctionSignature::new(&[(TypeId::PTR, "src")], &[TypeId::I64]),
            );
            let (entry, p) = b.create_entry_block();
            b.switch_to_block(entry);
            let value = b.load(p[0], ty);
            let changed = b.const_int(99, TypeId::I64);
            b.store(changed, p[0]);
            let result = b.call(callee, &[value], &[TypeId::I64]);
            b.ret(&result);
            m.add_function(b.finish().unwrap());
            let mut jit = crate::jit::JitLoader::from_context(Arc::new(CompileContext::new(
                Arc::new(crate::arch::x86::TargetMachine::new()),
                CompileOptions::new().with_opt_level(level),
            )));
            jit.compile_module(&m).unwrap();
            let fun = jit
                .bind::<extern "C" fn(*mut u64) -> u64>("caller")
                .unwrap();
            let mut src = [11u64, 17];
            // SAFETY: src 包含所声明的字段，caller 只改首字段，callee 仅读取按值实参。
            let got = unsafe { fun.call(src.as_mut_ptr()) };
            assert_eq!(src[0], 99);
            assert_eq!(got, if fields == 1 { 11 } else { 28 });
        }
    }
}

#[cfg(all(target_arch = "x86_64", feature = "jit"))]
#[test]
fn jit_aggregate_snapshot_survives_source_mutation_and_packed_update() {
    use crate::{CompileContext, CompileOptions};
    use forge_opt::OptimizationLevel;
    use std::sync::Arc;
    crate::arch::x86::ensure_registered();
    for level in [OptimizationLevel::O0, OptimizationLevel::O2] {
        for size in [3u64, 7, 9, 17] {
            let tc = TypeContext::new();
            let ty = tc.array_ty(TypeId::I8, size);
            let mut b = FunctionBuilder::new(
                "snapshot",
                tc,
                FunctionSignature::new(&[(TypeId::PTR, "src"), (TypeId::PTR, "dst")], &[]),
            );
            let (entry, p) = b.create_entry_block();
            b.switch_to_block(entry);
            let value = b.load_with_flags(p[0], ty, MemFlags::VOLATILE);
            let changed = b.const_int(0xee, TypeId::I8);
            b.store(changed, p[0]);
            b.store_with_flags(value, p[1], MemFlags::VOLATILE);
            b.ret(&[]);
            let mut m = Module::new();
            m.add_function(b.finish().unwrap());
            let mut jit = crate::jit::JitLoader::from_context(Arc::new(CompileContext::new(
                Arc::new(crate::arch::x86::TargetMachine::new()),
                CompileOptions::new().with_opt_level(level),
            )));
            jit.compile_module(&m).unwrap();
            let fun = jit
                .bind::<extern "C" fn(*mut u8, *mut u8)>("snapshot")
                .unwrap();
            let mut src: [u8; 19] = std::array::from_fn(|i| (i * 13 + 5) as u8);
            let initial = src;
            let mut dst = [0xa5; 19];
            unsafe {
                fun.call(src.as_mut_ptr().add(1), dst.as_mut_ptr().add(1));
            }
            assert_eq!(&dst[1..1 + size as usize], &initial[1..1 + size as usize]);
            assert_eq!(src[1], 0xee);
            assert_eq!(dst[0], 0xa5);
            assert_eq!(dst[1 + size as usize], 0xa5);
        }
        // 7 字节 packed 对象：插入 f32 不能写成 i64，也必须保留其余字段。
        let tc = TypeContext::new();
        let ty = tc
            .borrow_mut()
            .struct_anon(vec![TypeId::I8, TypeId::F32, TypeId::I16], true);
        let mut b = FunctionBuilder::new(
            "packed",
            tc,
            FunctionSignature::new(
                &[(TypeId::PTR, "src"), (TypeId::PTR, "dst")],
                &[TypeId::F32],
            ),
        );
        let (entry, p) = b.create_entry_block();
        b.switch_to_block(entry);
        let original = b.load(p[0], ty);
        let float = b.const_float((-3.25f32).to_bits() as u64, TypeId::F32);
        let changed = b.insert_value(original, float, 1);
        b.store(changed, p[1]);
        let field = b.extract_value(changed, 1);
        b.ret(&[field]);
        let mut m = Module::new();
        m.add_function(b.finish().unwrap());
        let mut jit = crate::jit::JitLoader::from_context(Arc::new(CompileContext::new(
            Arc::new(crate::arch::x86::TargetMachine::new()),
            CompileOptions::new().with_opt_level(level),
        )));
        jit.compile_module(&m).unwrap();
        let fun = jit
            .bind::<extern "C" fn(*const u8, *mut u8) -> f32>("packed")
            .unwrap();
        let src = [0x39u8, 0, 0, 0, 0, 0x12, 0x34];
        let mut dst = [0xa5u8; 9];
        // SAFETY: 两个缓冲包含 packed 对象的完整七字节，周围哨兵属于同一分配。
        let field = unsafe { fun.call(src.as_ptr(), dst.as_mut_ptr().add(1)) };
        assert_eq!(field.to_bits(), (-3.25f32).to_bits());
        let mut expected = [0xa5, 0x39, 0, 0, 0, 0, 0x12, 0x34, 0xa5];
        expected[2..6].copy_from_slice(&(-3.25f32).to_le_bytes());
        assert_eq!(dst, expected);
    }
}
