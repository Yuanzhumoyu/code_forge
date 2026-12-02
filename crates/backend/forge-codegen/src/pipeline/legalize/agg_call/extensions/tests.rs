//! 变更只扩展整数载体，不重排实际计划中的寄存器、重复值、指针或间接目标。
use super::*;
use crate::pipeline::legalize::{abi_projection, plan};

#[test]
fn integer_call_extensions_preserve_scoped_operands_across_layouts() {
    for target_bits in [8u16, 16, 32, 64] {
        for pointer_bits in [8u32, 16, 24, 32, 64] {
            for endian in [Endianness::Little, Endianness::Big] {
                for indirect in [false, true] {
                    let types = TypeContext::new();
                    types.borrow_mut().data_layout.endianness = endian;
                    types.borrow_mut().data_layout.pointer_layout.insert(
                        0,
                        (pointer_bits / 8, (pointer_bits / 8).next_power_of_two()),
                    );
                    let small = types.int_ty(u32::from(target_bits) - 3);
                    let mut b = FunctionBuilder::new(
                        "extend",
                        types.clone(),
                        FunctionSignature::new(&[(small, "value"), (TypeId::PTR, "pointer")], &[]),
                    );
                    let (_, p) = b.create_entry_block();
                    let attrs = [
                        ParamAttributes {
                            signext: true,
                            ..Default::default()
                        },
                        ParamAttributes {
                            zeroext: true,
                            ..Default::default()
                        },
                        ParamAttributes::default(),
                    ];
                    if indirect {
                        b.call_indirect_with_site(
                            p[1],
                            &[p[0], p[0], p[1]],
                            &[],
                            &attrs,
                            Default::default(),
                        );
                    } else {
                        b.call_with_site(
                            FuncRef::new(0),
                            &[p[0], p[0], p[1]],
                            &[],
                            &attrs,
                            Default::default(),
                        );
                    }
                    b.ret(&[]);
                    let mut f = b.finish().unwrap();
                    let id = f
                        .dfg
                        .insts()
                        .find(|(_, inst)| {
                            matches!(inst.opcode, Opcode::Call | Opcode::CallIndirect)
                        })
                        .unwrap()
                        .0;
                    let mut edges = plan::plan_abi_edges(
                        &f,
                        &crate::x86::TargetMachine::new(),
                        &forge_abi::builtin::registry().unwrap(),
                        "sysv64",
                        None,
                    )
                    .unwrap();
                    edges.entry_plan = None;
                    for arg in edges
                        .call_plans
                        .get_mut(id)
                        .unwrap()
                        .args
                        .iter_mut()
                        .take(2)
                    {
                        let Placement::Reg { reg, .. } = &mut arg.place else {
                            panic!("register plan")
                        };
                        // 布局模型显式替换整数寄存器宽度，不声称相应 x86 代码可执行。
                        reg.class = RegClass::GPR(target_bits);
                    }
                    let original = edges.call_plans[id].clone();
                    expand(&mut f, &edges).unwrap();
                    let skip = usize::from(indirect);
                    let operands = f.dfg.inst_data(id).operands.clone();
                    assert_eq!(operands[skip + 2], p[1]);
                    if indirect {
                        assert_eq!(operands[0], p[1]);
                    }
                    assert_ne!(
                        operands[skip],
                        operands[skip + 1],
                        "重复 SSA 值按两个属性分别扩展"
                    );
                    for (value, opcode) in [
                        (operands[skip], Opcode::Sextend),
                        (operands[skip + 1], Opcode::Uextend),
                    ] {
                        let ValueDef::Inst(def, _) = f.dfg.value_data(value).def else {
                            panic!("extension")
                        };
                        assert_eq!(f.dfg.inst_data(def).opcode, opcode);
                        assert_eq!(f.dfg.inst_data(def).operands.as_slice(), &[p[0]]);
                        assert_eq!(
                            types.scalar_bits(f.dfg.value_type(value).unwrap()),
                            Some(u32::from(target_bits))
                        );
                    }
                    let projected = abi_projection::finish(&f, &edges, false).unwrap();
                    for (old, new) in original.args.iter().zip(&projected.calls[id].args) {
                        assert_eq!(old.place, new.place);
                    }
                    assert_eq!(projected.calls[id].stack, original.stack);
                    assert_eq!(projected.calls[id].args[0].size, u32::from(target_bits / 8));
                    assert_eq!(projected.calls[id].args[2].size, pointer_bits / 8);
                    let before = f.dfg.insts().count();
                    expand(&mut f, &edges).unwrap();
                    assert_eq!(f.dfg.insts().count(), before, "重复执行不增加扩展");
                    f.use_lists.verify(&f.dfg).unwrap();
                    Verifier::with_ctx(types).verify(&f).unwrap();
                }
            }
        }
    }
    for indirect in [false, true] {
        let types = TypeContext::new();
        let object = types.borrow_mut().struct_anon(vec![TypeId::I64; 3], false);
        let mut b = FunctionBuilder::new(
            "hidden",
            types.clone(),
            FunctionSignature::new(&[(TypeId::I8, "small"), (TypeId::PTR, "target")], &[]),
        );
        let (_, p) = b.create_entry_block();
        let attrs = [ParamAttributes {
            signext: true,
            ..Default::default()
        }];
        if indirect {
            b.call_indirect_with_site(p[1], &[p[0]], &[object], &attrs, Default::default());
        } else {
            b.call_with_site(
                FuncRef::new(0),
                &[p[0]],
                &[object],
                &attrs,
                Default::default(),
            );
        }
        b.ret(&[]);
        let mut f = b.finish().unwrap();
        let id = f
            .dfg
            .insts()
            .find(|(_, inst)| matches!(inst.opcode, Opcode::Call | Opcode::CallIndirect))
            .unwrap()
            .0;
        let mut edges = plan::plan_abi_edges(
            &f,
            &crate::x86::TargetMachine::new(),
            &forge_abi::builtin::registry().unwrap(),
            "sysv64",
            None,
        )
        .unwrap();
        edges.entry_plan = None;
        assert!(matches!(
            edges.call_result_of(id),
            Some(forge_abi::RetLoc::Indirect { .. })
        ));
        crate::pipeline::legalize::agg_call::expand_large_agg_call_results(
            &mut f,
            &edges,
            &mut Default::default(),
        )
        .unwrap();
        let skip = usize::from(indirect);
        let hidden = f.dfg.inst_data(id).operands[skip];
        expand(&mut f, &edges).unwrap();
        assert_eq!(f.dfg.inst_data(id).operands[skip], hidden);
        assert_eq!(f.dfg.value_type(hidden), Some(TypeId::PTR));
        assert_eq!(
            f.dfg.value_type(f.dfg.inst_data(id).operands[skip + 1]),
            Some(TypeId::I64)
        );
        let projected = abi_projection::finish(&f, &edges, false).unwrap();
        assert_eq!(projected.calls[id].args.len(), 2);
        assert_eq!(
            projected.calls[id].args[1].place,
            edges.call_plans[id].args[0].place
        );
        if indirect {
            assert_eq!(f.dfg.inst_data(id).operands[0], p[1]);
        }
        f.use_lists.verify(&f.dfg).unwrap();
        Verifier::with_ctx(types).verify(&f).unwrap();
    }
}
