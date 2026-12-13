use super::*;
use std::collections::HashMap;

#[test]
fn malformed_gep_and_unaddressable_lanes_have_distinct_errors() {
    for malformed in [false, true] {
        let types = TypeContext::new();
        let indexed = if malformed {
            TypeId::I8
        } else {
            types.vector_ty(TypeId::BOOL, 8)
        };
        let mut builder = FunctionBuilder::new(
            "gep_boundary",
            types.clone(),
            FunctionSignature::new(&[(TypeId::PTR, "base")], &[TypeId::PTR]),
        );
        let (_, args) = builder.create_entry_block();
        let zero = builder.const_int(0, TypeId::I32);
        let lane = builder.const_int(1, TypeId::I32);
        let indices = if malformed {
            vec![zero]
        } else {
            vec![zero, lane]
        };
        let result = builder.gep(args[0], &indices, indexed);
        builder.ret(&[result]);
        let mut function = builder.finish().unwrap();
        Verifier::with_ctx(types).verify(&function).unwrap();
        if malformed {
            let id = function
                .dfg
                .insts()
                .find(|(_, data)| data.opcode == Opcode::GetElementPtr)
                .unwrap()
                .0;
            function.dfg.inst_mut(id).immediates.clear();
        }
        let error = expand_geps(&mut function).unwrap_err();
        if malformed {
            assert!(matches!(error, IrError::Internal(_)), "{error}");
            assert_eq!(error.gap_id(), None);
        } else {
            assert_eq!(error.gap_id().as_deref(), Some("GEP_SUBBYTE_LANE"));
        }
    }
}

fn mask(bits: u32) -> u128 {
    u128::MAX >> (128 - bits)
}

/// 解释展开后的标准 IR，期望地址按独立的有符号整数算式给出。
/// 合成窄目标验证语义，不能替代实际 ISA 的发射与执行验收。
#[test]
fn signed_indices_use_pointer_width_and_object_stride() {
    for pointer_bits in [8, 16, 32, 64, 128] {
        for index_bits in [8, 16, 32, 64, 128] {
            for endian in ["e", "E"] {
                for input in [-129i128, -1, 0, 3, 257] {
                    for dynamic in [false, true] {
                        let types = TypeContext::from_store(TypeStore::with_data_layout(
                            DataLayout::parse(&format!("{endian}-p:{pointer_bits}:8-i24:32"))
                                .unwrap(),
                        ));
                        let index_ty = types.int_ty(index_bits);
                        let i24 = types.int_ty(24);
                        let array = types.borrow_mut().array_ty(i24, 3);
                        let mut b = FunctionBuilder::new(
                            "gep",
                            types,
                            FunctionSignature::new(
                                &[(TypeId::PTR, "base"), (index_ty, "index")],
                                &[TypeId::PTR],
                            ),
                        );
                        let (_, params) = b.create_entry_block();
                        let idx = if dynamic {
                            params[1]
                        } else {
                            b.const_int(input, index_ty)
                        };
                        let lane = b.constant(2i32);
                        let result = b.gep(params[0], &[idx, lane], array);
                        b.ret(&[result]);
                        let mut f = b.finish().unwrap();
                        expand_geps(&mut f).unwrap();
                        Verifier::with_ctx(f.types.clone()).verify(&f).unwrap();
                        // GEP 已被 RAUW 删除（不再保留 Copy）；取 return 的实际值。
                        let result = f.dfg.term_return_values(f.entry()).unwrap()[0];
                        let mut values = HashMap::from([
                            (params[0], 96u128),
                            (params[1], input as u128 & mask(index_bits)),
                        ]);
                        for &id in &f.dfg.block(f.entry()).inst_order {
                            let inst = f.dfg.inst_data(id);
                            let args: Vec<_> = inst.operands.iter().map(|v| values[v]).collect();
                            let Some(&out) = inst.results.first() else {
                                continue;
                            };
                            let bits = f.types.scalar_bits(f.dfg.value_type(out).unwrap()).unwrap();
                            let n = match inst.opcode {
                                Opcode::Iconst => match inst.immediates[0] {
                                    Immediate::Const(c) => f.constants.bits(c).unwrap().bits,
                                    _ => panic!("constant shape"),
                                },
                                Opcode::Copy
                                | Opcode::Ptrtoint
                                | Opcode::Inttoptr
                                | Opcode::Ireduce => args[0],
                                Opcode::Sextend => {
                                    let source = f
                                        .types
                                        .scalar_bits(f.dfg.value_type(inst.operands[0]).unwrap())
                                        .unwrap();
                                    if args[0] & (1u128 << (source - 1)) != 0 {
                                        args[0] | !mask(source)
                                    } else {
                                        args[0]
                                    }
                                }
                                Opcode::Iadd => args[0].wrapping_add(args[1]),
                                Opcode::Imul => args[0].wrapping_mul(args[1]),
                                op => panic!("unexpected {op:?}"),
                            };
                            values.insert(out, n & mask(bits));
                        }
                        let signed = input.wrapping_shl(128 - index_bits) >> (128 - index_bits);
                        let expected = 96i128.wrapping_add(signed.wrapping_mul(12)).wrapping_add(8)
                            as u128
                            & mask(pointer_bits);
                        assert_eq!(
                            values[&result], expected,
                            "ptr={pointer_bits}, index={index_bits}, input={input}, dynamic={dynamic}"
                        );
                    }
                }
            }
        }
    }
}
