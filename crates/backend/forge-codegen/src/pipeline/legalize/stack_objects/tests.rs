use super::*;
use std::collections::HashMap;

/// 对原始槽注入每一种低位；只解释实际生成的地址算术，独立检查对齐和槽边界。
#[test]
fn aligned_objects_stay_inside_reservations_for_every_base_residue() {
    for bits in [8, 16, 32, 64] {
        for size in [0, 1, 3, 7, 17] {
            for align in [1, 2, 4, 8, 16, 32, 64] {
                for base in 65..65 + align {
                    let mut b = FunctionBuilder::new(
                        "align",
                        TypeContext::new(),
                        FunctionSignature::new(&[], &[TypeId::PTR]),
                    );
                    let mut dl = DataLayout::default();
                    dl.pointer_layout.insert(0, (bits / 8, bits / 8));
                    b.set_data_layout(dl);
                    b.create_entry_block();
                    let ptr = b.alloca_aligned(TypeId::I8, size, align);
                    b.ret(&[ptr]);
                    let mut f = b.finish().unwrap();
                    expand(&mut f).unwrap();
                    Verifier::with_ctx(f.types.clone()).verify(&f).unwrap();
                    let mut values = HashMap::<Value, u64>::new();
                    let mut capacity = 0;
                    for &id in &f.dfg.block(f.entry()).inst_order {
                        let i = f.dfg.inst_data(id);
                        let args: Vec<_> = i.operands.iter().map(|v| values[v]).collect();
                        let n = match i.opcode {
                            Opcode::Alloca => {
                                let info = AllocaInfo::decode(&i.immediates).unwrap();
                                assert_eq!(info.align, 1);
                                capacity = info.count.max(1);
                                u64::from(base)
                            }
                            Opcode::Iconst => f
                                .constants
                                .as_i64(i.immediates[0].as_const().unwrap())
                                .unwrap() as u64,
                            Opcode::Ptrtoint | Opcode::Inttoptr | Opcode::Copy => args[0],
                            Opcode::Iadd => args[0].wrapping_add(args[1]),
                            Opcode::Band => args[0] & args[1],
                            op => panic!("unexpected {op:?}"),
                        };
                        let ty = f.dfg.value_type(i.results[0]).unwrap();
                        let width = f.types.borrow().scalar_bits(ty).unwrap();
                        assert_eq!(width, bits);
                        values.insert(i.results[0], n & (u64::MAX >> (64 - bits)));
                    }
                    let address = values[&ptr];
                    assert_eq!(address % u64::from(align), 0);
                    assert!(address >= u64::from(base));
                    assert!(address + size.max(1) <= u64::from(base) + capacity);
                    assert_eq!(capacity, size.max(1) + u64::from(align - 1));
                }
            }
        }
    }
}

#[test]
fn pre_scan_and_materialized_objects_have_identical_footprints() {
    for bits in [8, 16, 32, 64] {
        for slot in [1, 2, 4, 8] {
            let mut b = FunctionBuilder::new(
                "footprint",
                TypeContext::new(),
                FunctionSignature::new(&[], &[]),
            );
            let mut dl = DataLayout::default();
            dl.pointer_layout.insert(0, (bits / 8, bits / 8));
            b.set_data_layout(dl);
            b.create_entry_block();
            b.stack_addr(-3);
            b.alloca_aligned(TypeId::I8, 3, 32);
            b.alloca(TypeId::F64, 1);
            let odd = b.int_type(24);
            b.alloca(odd, 3);
            b.alloca_aligned(TypeId::I8, 0, 16);
            b.ret(&[]);
            let mut f = b.finish().unwrap();
            let footprint = |f: &Function| {
                let bounds = FrameBounds::new(bits / 8).unwrap();
                let scan =
                    crate::pipeline::frame_slots::scan_frontend_slots(f, slot, bounds, |ty| {
                        f.types.borrow().allocation_size(ty)
                    })
                    .unwrap();
                scan.allocate(slot, bounds).unwrap().0
            };
            let before = footprint(&f);
            expand(&mut f).unwrap();
            assert_eq!(footprint(&f), before);
        }
    }
}

#[test]
fn padding_and_counts_are_checked_against_target_range() {
    for bits in [8, 16, 32, 64] {
        let limit = u64::from(FrameBounds::new(bits / 8).unwrap().limit);
        for (size, align) in [(limit, 2), (u64::MAX, 1)] {
            let mut b = FunctionBuilder::new(
                "overflow",
                TypeContext::new(),
                FunctionSignature::new(&[], &[]),
            );
            let mut dl = DataLayout::default();
            dl.pointer_layout.insert(0, (bits / 8, bits / 8));
            b.set_data_layout(dl);
            b.create_entry_block();
            b.alloca_aligned(TypeId::I8, size, align);
            b.ret(&[]);
            let mut f = b.finish().unwrap();
            // 对象本体可刚好容纳时，额外对齐填充仍须检查，不能在窄目标上回绕。
            assert!(
                expand(&mut f).is_err(),
                "PTR={bits}, size={size}, align={align}"
            );
        }
    }
}
