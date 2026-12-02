use super::*;

// 小目标的目录明确声明独立物理资源；不借宿主寄存器文件验证目标位宽。
fn expand(f: &mut Function, class: RegClass) -> Result<ChangeSet, IrError> {
    use crate::machine::inline_asm::AsmRegisterClass;
    let views = (0..4)
        .map(|n| crate::machine::reg_info::RegisterView {
            name: ["a", "b", "c", "d"][n as usize],
            aliases: &[],
            physical: PReg::new(n, class),
            pinned: false,
            allocatable: true,
        })
        .collect();
    let topology = RegTopology::new((0..4).map(|n| {
        (
            PReg::new(n, class),
            RegStorage::new(
                RegRegion::new(n, 0, u32::from(class.bits())),
                RegRegion::new(n, 0, u32::from(class.bits())),
            ),
        )
    }))
    .unwrap();
    let registers = AsmRegisterFile::new(
        views,
        topology,
        vec![AsmRegisterClass {
            name: "reg",
            carrier: class,
            spelling: class,
            max_bits: class.bits(),
            slots: vec![0, 1, 2, 3],
            modifiers: vec![],
        }],
    );
    super::expand(f, &registers)
}

#[test]
fn integer_and_pointer_carriers_follow_target_width_independently() {
    for width in [8, 16, 32, 64] {
        for pointer_bits in [8, 16, 32, 64] {
            for endian in [Endianness::Little, Endianness::Big] {
                for bits in [1, 8, 16, 32, 64] {
                    let types = TypeContext::new();
                    let ty = types.int_ty(bits);
                    for ty in [ty, TypeId::PTR] {
                        let mut b = FunctionBuilder::new(
                            "asm_carriers",
                            types.clone(),
                            FunctionSignature::new(&[(ty, "input")], &[ty, ty]),
                        );
                        let mut layout = DataLayout {
                            endianness: endian,
                            ..Default::default()
                        };
                        layout
                            .pointer_layout
                            .insert(0, (pointer_bits / 8, pointer_bits / 8));
                        b.set_data_layout(layout);
                        let (_, p) = b.create_entry_block();
                        b.set_current_loc(Some(
                            forge_ir::analysis::debug_info::SourceLocation::new("asm.rs", 11, 3),
                        ));
                        let result = b.inline_asm_with("io,g;o,g", "", &p, &[ty, ty]);
                        b.ret(&result);
                        let mut f = b.finish().unwrap();
                        let actual_bits = if ty == TypeId::PTR {
                            pointer_bits
                        } else {
                            bits
                        };
                        if actual_bits > width {
                            assert!(expand(&mut f, RegClass::GPR(width as u16)).is_err());
                            continue;
                        }
                        expand(&mut f, RegClass::GPR(width as u16)).unwrap();
                        Verifier::with_ctx(f.types.clone()).verify(&f).unwrap();
                        f.use_lists.verify(&f.dfg).unwrap();
                        let (_, asm) = f
                            .dfg
                            .insts()
                            .find(|(_, d)| d.opcode == Opcode::InlineAsm)
                            .unwrap();
                        for &v in asm.operands.iter().chain(&asm.results) {
                            assert_eq!(f.dfg.value_type(v), Some(f.types.int_ty(width)));
                        }
                        let ret = f
                            .dfg
                            .insts()
                            .find(|(_, d)| d.opcode == Opcode::Ret)
                            .unwrap()
                            .1;
                        for &v in &ret.operands {
                            assert_eq!(f.dfg.value_type(v), Some(ty));
                        }
                        assert!(
                            f.dfg
                                .insts()
                                .filter(|(_, d)| matches!(
                                    d.opcode,
                                    Opcode::Ptrtoint
                                        | Opcode::Inttoptr
                                        | Opcode::Uextend
                                        | Opcode::Ireduce
                                ))
                                .all(|(_, d)| d.loc.is_some())
                        );
                        assert_eq!(
                            expand(&mut f, RegClass::GPR(width as u16)).unwrap().total(),
                            0
                        );
                    }
                }
            }
        }
    }
}

#[test]
fn branch_arguments_are_not_register_inputs() {
    for width in [8, 16, 32, 64] {
        let mut b = FunctionBuilder::new(
            "asm_edge_values",
            TypeContext::new(),
            FunctionSignature::new(&[], &[TypeId::I128]),
        );
        let (entry, _) = b.create_entry_block();
        let (done, q) = b.create_block_with_tys(&[TypeId::I128]);
        b.switch_to_block(entry);
        let input = b.const_int(3, TypeId::I8);
        let arg = b.const_int(17, TypeId::I128);
        b.asm_br(
            "i,g",
            "",
            &[input],
            Some((done, &[arg])),
            &[("exit", done, &[arg])],
        );
        b.switch_to_block(done);
        b.ret(&q);
        let mut f = b.finish().unwrap();
        expand(&mut f, RegClass::GPR(width)).unwrap();
        Verifier::with_ctx(f.types.clone()).verify(&f).unwrap();
        let view = f.dfg.term_asm_br(entry).unwrap();
        assert_eq!(
            f.dfg.value_type(view.inputs[0]),
            Some(f.types.int_ty(u32::from(width)))
        );
        for edge in view.edges {
            assert_eq!(edge.args, &[arg]);
        }
    }
}

#[test]
fn wide_or_vector_values_are_not_silently_copied_through_gprs() {
    for ty in [TypeId::F64, TypeId::V128] {
        let mut b = FunctionBuilder::new(
            "bad_asm",
            TypeContext::new(),
            FunctionSignature::new(&[], &[ty]),
        );
        b.create_entry_block();
        let result = b.inline_asm_with("o,g", "", &[], &[ty]);
        b.ret(&result);
        assert!(expand(&mut b.finish().unwrap(), RegClass::GPR32).is_err());
    }
}

#[test]
fn scalar_float_asm_uses_bit_patterns_in_integer_carriers() {
    for width in [32, 64] {
        let types = TypeContext::new();
        let mut b = FunctionBuilder::new(
            "float_bits",
            types,
            FunctionSignature::new(&[(TypeId::F32, "input")], &[TypeId::F32]),
        );
        let (_, p) = b.create_entry_block();
        let result = b.inline_asm_with("io,g", "", &p, &[TypeId::F32]);
        b.ret(&result);
        let mut f = b.finish().unwrap();
        expand(&mut f, RegClass::GPR(width)).unwrap();
        Verifier::with_ctx(f.types.clone()).verify(&f).unwrap();
        f.use_lists.verify(&f.dfg).unwrap();
        assert!(f.dfg.insts().all(|(_, d)| !matches!(
            d.opcode,
            Opcode::Fptosi | Opcode::Fptoui | Opcode::Sitofp | Opcode::Uitofp
        )));
        assert_eq!(expand(&mut f, RegClass::GPR(width)).unwrap().total(), 0);
    }
}

#[test]
fn branch_captures_stay_before_all_conversions_on_every_target_width() {
    for width in [8, 16, 32, 64] {
        for pointer_bits in [8, 16, 32, 64] {
            for endian in [Endianness::Little, Endianness::Big] {
                let mut b = FunctionBuilder::new(
                    "capture_carriers",
                    TypeContext::new(),
                    FunctionSignature::new(&[], &[TypeId::I8, TypeId::PTR]),
                );
                let mut layout = DataLayout {
                    endianness: endian,
                    ..Default::default()
                };
                layout
                    .pointer_layout
                    .insert(0, (pointer_bits / 8, pointer_bits / 8));
                b.set_data_layout(layout);
                let (entry, _) = b.create_entry_block();
                let exits = [b.create_block(), b.create_block()];
                b.switch_to_block(entry);
                b.asm_br(
                    "o,g;o,g",
                    "",
                    &[],
                    Some((exits[0], &[])),
                    &[("exit", exits[1], &[])],
                );
                for exit in exits {
                    b.switch_to_block(exit);
                    let a = b.asm_result(0, TypeId::I8);
                    let p = b.asm_result(1, TypeId::PTR);
                    b.ret(&[a, p]);
                }
                let mut f = b.finish().unwrap();
                let result = expand(&mut f, RegClass::GPR(width));
                if pointer_bits > u32::from(width) {
                    assert!(result.is_err());
                    continue;
                }
                result.unwrap();
                Verifier::with_ctx(f.types.clone()).verify(&f).unwrap();
                f.use_lists.verify(&f.dfg).unwrap();
                for captures in f.asm_output_captures(entry).unwrap() {
                    assert_eq!(captures.len(), 2);
                    for id in captures {
                        let value = f.dfg.inst_data(id).results[0];
                        assert_eq!(
                            f.dfg.value_type(value),
                            Some(f.types.int_ty(u32::from(width)))
                        );
                    }
                }
                assert_eq!(expand(&mut f, RegClass::GPR(width)).unwrap().total(), 0);
            }
        }
    }
}
