//! 严格内存边界：槽内填充不映射，宽读、地址截断和错误端序都会失败。
//! 合成地址宽度用于验证通用物化，不能替代原生 32 位机器执行。
use super::*;
use crate::pipeline::legalize::{abi_projection, agg_param, plan};

fn put(memory: &mut HashMap<u64, u8>, addr: u64, value: u64, bytes: u32, endian: Endianness) {
    for i in 0..bytes {
        let shift = match endian {
            Endianness::Little => i,
            Endianness::Big => bytes - 1 - i,
        } * 8;
        assert!(
            memory
                .insert(addr + u64::from(i), (value >> shift) as u8)
                .is_none()
        );
    }
}

/// 将帧坐标重定位到模拟内存；验证平移抵消后仍使用原 ABI 的偏移。
fn relocate(f: &mut Function, shift: i32, base: u64, bits: u32) {
    let addresses: Vec<_> = f
        .dfg
        .insts()
        .filter_map(|(id, inst)| {
            if inst.opcode != Opcode::StackAddr {
                return None;
            }
            let Immediate::Int(off) = inst.immediates[0] else {
                panic!("frame offset")
            };
            Some((id, off - i64::from(shift)))
        })
        .collect();
    for (id, offset) in addresses {
        assert!(offset >= 0);
        let address = base + offset as u64;
        assert!(u128::from(address) < 1u128 << bits);
        let cid = f.constants.intern_int(i128::from(address), bits);
        let inst = f.dfg.inst_mut(id);
        inst.opcode = Opcode::Iconst;
        inst.immediates = smallvec::smallvec![Immediate::Const(cid)];
    }
}

#[test]
fn incoming_scalars_read_only_their_object_bytes() {
    for bits in [8, 16, 32, 64] {
        for endian in [Endianness::Little, Endianness::Big] {
            for slot in [1, 2, 4, 8] {
                let params = [
                    (TypeId::F32, "f"),
                    (TypeId::F64, "d"),
                    (TypeId::I16, "i"),
                    (TypeId::PTR, "p"),
                ];
                let types = TypeContext::new();
                types
                    .borrow_mut()
                    .data_layout
                    .pointer_layout
                    .insert(0, (bits / 8, bits / 8));
                types.borrow_mut().data_layout.endianness = endian;
                let mut b =
                    FunctionBuilder::new("receive", types, FunctionSignature::new(&params, &[]));
                let (_, p) = b.create_entry_block();
                // 所有输出通过最后一个指针参数，连栈上传入的指针也必须正确装载。
                for (i, value) in p.iter().enumerate() {
                    let off = b.const_int((i * 8) as i64, TypeId::I64);
                    let dst = b.iadd(p[3], off);
                    b.store(*value, dst);
                }
                b.ret(&[]);
                let mut f = b.finish().unwrap();
                let mut registry = forge_abi::builtin::registry().unwrap();
                let mut rules = registry.rules("sysv64").unwrap().clone();
                rules.classify = vec![forge_abi::ClassRule {
                    inreg: false,
                    requires_registers: false,
                    when: forge_abi::rules::TyPred {
                        kind: Some("scalar".into()),
                        ..Default::default()
                    },
                    do_: forge_abi::ClassAction::Stack { align: None },
                }];
                rules.stack.slot_bytes = slot;
                rules.stack.first_offset_slots = 3;
                rules.shadow_bytes = 3 * slot;
                registry.insert_rules(rules).unwrap();
                let edges = plan::plan_abi_edges(
                    &f,
                    &crate::arch::x86::TargetMachine::new(),
                    &registry,
                    "sysv64",
                    None,
                )
                .unwrap();
                let original = edges.entry_plan.as_ref().unwrap();
                agg_param::expand_large_agg_params(&mut f, &edges, &mut Default::default())
                    .unwrap();
                let projected = abi_projection::finish(&f, &edges, false).unwrap();
                assert!(f.param_types().is_empty());
                assert!(projected.entry.as_ref().unwrap().args.is_empty());
                assert_eq!(projected.entry.as_ref().unwrap().stack, original.stack);
                Verifier::with_ctx(f.types.clone()).verify(&f).unwrap();
                let base = 1u64 << (bits - 1);
                let output = 1;
                let input = [
                    u64::from(7.25f32.to_bits()),
                    (-3.5f64).to_bits(),
                    0xfedc,
                    output,
                ];
                let mut memory = HashMap::new();
                let mut expected = HashMap::new();
                for (i, (arg, value)) in original.args.iter().zip(input).enumerate() {
                    let addr = base + arg.place.stack_offset().unwrap() as u64;
                    put(&mut memory, addr, value, arg.size, endian);
                    put(
                        &mut expected,
                        output + i as u64 * 8,
                        value,
                        arg.size,
                        endian,
                    );
                    for byte in 0..arg.size {
                        memory.insert(output + i as u64 * 8 + u64::from(byte), 0xcc);
                    }
                }
                relocate(&mut f, edges.shift, base, bits);
                execute(&f, &[], &mut memory);
                for (addr, value) in expected {
                    assert_eq!(memory[&addr], value, "{bits}/{slot}/{endian:?}");
                }
            }
        }
    }
}

#[test]
fn incoming_indirect_stack_pointer_uses_address_width() {
    for bits in [8, 16, 32, 64] {
        for endian in [Endianness::Little, Endianness::Big] {
            for slot in [1, 2, 4, 8] {
                for byval in [false, true] {
                    let types = TypeContext::new();
                    types
                        .borrow_mut()
                        .data_layout
                        .pointer_layout
                        .insert(0, (bits / 8, bits / 8));
                    types.borrow_mut().data_layout.endianness = endian;
                    let object = types.array_ty(TypeId::I8, 17);
                    let mut params = vec![(TypeId::I64, "prefix"); 6];
                    params.push((if byval { TypeId::PTR } else { object }, "object"));
                    let mut b = FunctionBuilder::new(
                        "indirect",
                        types,
                        FunctionSignature::new(&params, &[]),
                    );
                    let (_, p) = b.create_entry_block();
                    let value = if byval { b.load(p[6], object) } else { p[6] };
                    let raw = b.const_int(32, TypeId::I64);
                    let dst = b.inttoptr(raw, TypeId::PTR);
                    b.store(value, dst);
                    b.ret(&[]);
                    let mut f = b.finish().unwrap();
                    if byval {
                        f.param_attrs.resize(7, Default::default());
                        f.param_attrs[6].byval = Some(object);
                    }
                    let mut registry = forge_abi::builtin::registry().unwrap();
                    let mut rules = registry.rules("sysv64").unwrap().clone();
                    rules.classify.insert(
                        0,
                        forge_abi::ClassRule {
                            inreg: false,
                            requires_registers: false,
                            when: forge_abi::rules::TyPred {
                                kind: Some("aggregate".into()),
                                ..Default::default()
                            },
                            do_: forge_abi::ClassAction::Indirect {
                                via: forge_abi::rules::IndirectVia::CallerStackCopy,
                            },
                        },
                    );
                    rules.stack.slot_bytes = slot;
                    registry.insert_rules(rules).unwrap();
                    let edges = plan::plan_abi_edges(
                        &f,
                        &crate::arch::x86::TargetMachine::new(),
                        &registry,
                        "sysv64",
                        None,
                    )
                    .unwrap();
                    let original = edges.entry_plan.as_ref().unwrap();
                    let forge_abi::Placement::Indirect {
                        pointer: forge_abi::PointerLoc::Stack { offset, size, .. },
                        ..
                    } = original.args[6].place
                    else {
                        panic!("expected stack pointer")
                    };
                    assert_eq!(size, bits / 8);
                    let mut places = Default::default();
                    agg_param::expand_large_agg_params(&mut f, &edges, &mut places).unwrap();
                    agg_param::expand_large_aggs(&mut f, &mut places).unwrap();
                    let projected = abi_projection::finish(&f, &edges, false).unwrap();
                    assert_eq!(projected.entry.unwrap().args.len(), 6);
                    Verifier::with_ctx(f.types.clone()).verify(&f).unwrap();
                    let base = 1u64 << (bits - 1);
                    let src = base + 64;
                    let mut memory = HashMap::new();
                    put(&mut memory, base + offset as u64, src, size, endian);
                    for i in 0..17 {
                        memory.insert(src + i, (i * 13 + 7) as u8);
                        memory.insert(32 + i, 0xcc);
                    }
                    relocate(&mut f, edges.shift, base, bits);
                    execute(&f, &[0; 6], &mut memory);
                    for i in 0..17 {
                        assert_eq!(
                            memory[&(32 + i)],
                            (i * 13 + 7) as u8,
                            "{bits}/{slot}/{endian:?}/{byval}"
                        );
                    }
                }
            }
        }
    }
}
