//! 模拟内存只映射对象有效字节；尾部多读、多写和地址截断都会直接失败。
use super::*;
use crate::pipeline::legalize::{abi_projection, agg_call, plan};

/// 指针、槽步长和标量对象宽度彼此独立；只映射对象有效字节，宽写会立即失败。
#[test]
fn outgoing_scalars_keep_type_width_and_original_stack_plan() {
    for bits in [8, 16, 32, 64] {
        for endian in [Endianness::Little, Endianness::Big] {
            for slot in [1, 2, 4, 8] {
                for indirect in [false, true] {
                    let params = [
                        (TypeId::F32, "f"),
                        (TypeId::F64, "d"),
                        (TypeId::I16, "i"),
                        (TypeId::PTR, "p"),
                    ];
                    let mut b = FunctionBuilder::new(
                        "scalar_stack",
                        TypeContext::new(),
                        FunctionSignature::new(&params, &[]),
                    );
                    let mut dl = DataLayout {
                        endianness: endian,
                        ..Default::default()
                    };
                    dl.pointer_layout.insert(0, (bits / 8, bits / 8));
                    b.set_data_layout(dl);
                    let (_, p) = b.create_entry_block();
                    // 重复的浮点 SSA 值仍是两个独立实参位置。
                    let actual = [p[0], p[1], p[2], p[3], p[0]];
                    if indirect {
                        b.call_indirect(p[3], &actual, &[]);
                    } else {
                        b.call(FuncRef::new(0), &actual, &[]);
                    }
                    b.ret(&[]);
                    let mut f = b.finish().unwrap();
                    let id = f
                        .dfg
                        .insts()
                        .find(|(_, i)| matches!(i.opcode, Opcode::Call | Opcode::CallIndirect))
                        .unwrap()
                        .0;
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
                    let mut edges = plan::plan_abi_edges(
                        &f,
                        &crate::arch::x86::TargetMachine::new(),
                        &registry,
                        "sysv64",
                        None,
                    )
                    .unwrap();
                    let original = edges.call_plans[id].clone();
                    // 本夹具单独执行调用侧物化；入口由解释器注入，不投影入口。
                    edges.entry_plan = None;
                    agg_call::expand_agg_call_args(&mut f, &edges, &mut Default::default())
                        .unwrap();
                    assert_eq!(f.dfg.inst_data(id).operands.len(), usize::from(indirect));
                    let projected = abi_projection::finish(&f, &edges, false).unwrap();
                    assert_eq!(projected.calls[id].stack, original.stack);
                    assert!(projected.calls[id].args.is_empty());
                    Verifier::with_ctx(f.types.clone()).verify(&f).unwrap();
                    let input = [
                        u64::from(7.25f32.to_bits()),
                        (-3.5f64).to_bits(),
                        0x1234,
                        0x91,
                    ];
                    let expected = [input[0], input[1], input[2], input[3], input[0]];
                    let dst = (1u64 << (bits - 1)) + 1;
                    let mut memory = HashMap::new();
                    let mut bytes = HashMap::new();
                    for (arg, value) in original.args.iter().zip(expected) {
                        let start = (arg.place.stack_offset().unwrap()
                            - original.stack.first_arg_offset)
                            as u64;
                        for i in 0..arg.size {
                            let shift = match endian {
                                Endianness::Little => i,
                                Endianness::Big => arg.size - 1 - i,
                            } * 8;
                            memory.insert(dst + start + u64::from(i), 0xcc);
                            bytes.insert(dst + start + u64::from(i), (value >> shift) as u8);
                        }
                    }
                    let addresses: Vec<_> = f
                        .dfg
                        .insts()
                        .filter(|(_, i)| i.opcode == Opcode::OutgoingArgAddr)
                        .map(|(id, _)| id)
                        .collect();
                    let cid = f.constants.intern_int(i128::from(dst), bits);
                    for address in addresses {
                        let inst = f.dfg.inst_mut(address);
                        assert_eq!(
                            inst.immediates.as_slice(),
                            &[Immediate::Uint(u64::from(original.stack.arg_area_bytes))]
                        );
                        inst.opcode = Opcode::Iconst;
                        inst.immediates = smallvec::smallvec![Immediate::Const(cid)];
                    }
                    f.tombstone_inst(id);
                    execute(&f, &input, &mut memory);
                    assert_eq!(memory, bytes, "pointer={bits}, slot={slot}, {endian:?}");
                }
            }
        }
    }
}

#[test]
fn outgoing_copy_is_exact_across_pointer_widths_and_stack_coordinates() {
    for bits in [8, 16, 32, 64] {
        for endian in [Endianness::Little, Endianness::Big] {
            for size in [1, 3, 7, 9, 17, 31] {
                for slot in [1, 2, 4, 8] {
                    let types = TypeContext::new();
                    let object = types.borrow_mut().array_ty(TypeId::I8, size);
                    let mut b = FunctionBuilder::new(
                        "stack_bytes",
                        types,
                        FunctionSignature::new(&[(TypeId::PTR, "src")], &[]),
                    );
                    let mut dl = DataLayout {
                        endianness: endian,
                        ..Default::default()
                    };
                    dl.pointer_layout.insert(0, (bits / 8, bits / 8));
                    b.set_data_layout(dl);
                    let (_, p) = b.create_entry_block();
                    b.call(FuncRef::new(0), &[p[0], p[0]], &[]);
                    b.ret(&[]);
                    let mut f = b.finish().unwrap();
                    let id = f
                        .dfg
                        .insts()
                        .find(|(_, i)| i.opcode == Opcode::Call)
                        .unwrap()
                        .0;
                    f.dfg.inst_mut(id).param_attrs = vec![
                        ParamAttributes {
                            byval: Some(object),
                            ..Default::default()
                        };
                        2
                    ]
                    .into();
                    let mut registry = forge_abi::builtin::registry().unwrap();
                    let mut rules = registry.rules("sysv64").unwrap().clone();
                    // 全部强制在栈上传递，独立变化槽单位、shadow 和 frame 坐标差。
                    rules.classify.clear();
                    rules.classify.push(forge_abi::ClassRule {
                        inreg: false,
                        requires_registers: false,
                        when: forge_abi::rules::TyPred {
                            kind: Some("aggregate".into()),
                            ..Default::default()
                        },
                        do_: forge_abi::ClassAction::Stack { align: None },
                    });
                    rules.stack.slot_bytes = slot;
                    rules.stack.first_offset_slots = 3;
                    rules.shadow_bytes = 3 * slot;
                    registry.insert_rules(rules).unwrap();
                    let machine = crate::arch::x86::TargetMachine::new();
                    let mut edges =
                        plan::plan_abi_edges(&f, &machine, &registry, "sysv64", None).unwrap();
                    let original = edges.call_plans[id].clone();
                    edges.entry_plan = None;
                    let ranges: Vec<_> = original
                        .args
                        .iter()
                        .map(|arg| {
                            let start = (arg.place.stack_offset().unwrap()
                                - original.stack.first_arg_offset)
                                as u64;
                            start..start + size
                        })
                        .collect();
                    agg_call::expand_agg_call_args(&mut f, &edges, &mut Default::default())
                        .unwrap();
                    assert!(f.dfg.inst_data(id).operands.is_empty());
                    let projected = abi_projection::finish(&f, &edges, false).unwrap();
                    assert_eq!(projected.calls[id].stack, original.stack);
                    assert!(projected.calls[id].args.is_empty());
                    Verifier::with_ctx(f.types.clone()).verify(&f).unwrap();
                    // 用高半区地址检查窄指针；只映射两个目的对象，不映射槽内填充。
                    let src = 1u64;
                    let dst = (1u64 << (bits - 1)) + 1;
                    let mut memory: HashMap<_, _> =
                        (0..size).map(|i| (src + i, (i * 13 + 7) as u8)).collect();
                    for range in &ranges {
                        for i in range.clone() {
                            memory.insert(dst + i, 0xcc);
                        }
                    }
                    // 将基址指令替为输入地址后复用严格字节解释器。调用单独在上面验证。
                    let addresses: Vec<_> = f
                        .dfg
                        .insts()
                        .filter(|(_, i)| i.opcode == Opcode::OutgoingArgAddr)
                        .map(|(id, _)| id)
                        .collect();
                    let cid = f.constants.intern_int(i128::from(dst), bits);
                    for address in addresses {
                        let inst = f.dfg.inst_mut(address);
                        assert_eq!(
                            inst.immediates.as_slice(),
                            &[Immediate::Uint(u64::from(original.stack.arg_area_bytes))]
                        );
                        inst.opcode = Opcode::Iconst;
                        inst.immediates = smallvec::smallvec![Immediate::Const(cid)];
                    }
                    f.tombstone_inst(id);
                    execute(&f, &[src], &mut memory);
                    for range in ranges {
                        for (i, off) in range.enumerate() {
                            assert_eq!(memory[&(dst + off)], (i * 13 + 7) as u8);
                        }
                    }
                }
            }
        }
    }
}
