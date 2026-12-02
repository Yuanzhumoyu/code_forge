//! 宽分支条件必须检查完整位图，包括仅最高位为 1 的非零值。
use super::*;
use std::collections::HashMap;

#[test]
fn asm_edges_split_each_wide_argument_independently() {
    for w in [8, 16, 32, 64] {
        for endian in [Endianness::Little, Endianness::Big] {
            let types = TypeContext::new();
            let ty = types.int_ty(w * 2);
            let mut b = FunctionBuilder::new(
                "asm_phi",
                types,
                FunctionSignature::new(&[(TypeId::PTR, "out")], &[]),
            );
            let mut layout = DataLayout {
                endianness: endian,
                ..Default::default()
            };
            layout.pointer_layout.insert(0, (4, 4));
            b.set_data_layout(layout);
            b.set_current_loc(Some(forge_ir::analysis::debug_info::SourceLocation::new(
                "asm.rs", 7, 1,
            )));
            let (entry, p) = b.create_entry_block();
            let (done, q) = b.create_block_with_tys(&[ty]);
            b.switch_to_block(entry);
            let a = b.const_int((11i128 << w) | 5, ty);
            let c = b.const_int((29i128 << w) | 3, ty);
            b.asm_br("", "", &[], Some((done, &[a])), &[("exit", done, &[c])]);
            b.switch_to_block(done);
            b.store(q[0], p[0]);
            b.ret(&[]);
            let mut f = b.finish().unwrap();
            split(&mut f, w).unwrap();
            Verifier::with_ctx(f.types.clone()).verify(&f).unwrap();
            let view = f.dfg.term_asm_br(entry).unwrap();
            assert_ne!(view.edges[0].target, view.edges[1].target);
            for (edge, expected) in view.edges.iter().zip([[5, 11], [3, 29]]) {
                let (_, args) = f.dfg.term_jump(edge.target).unwrap();
                assert_eq!(args.len(), 2);
                for (&arg, expected) in args.iter().zip(expected) {
                    let ValueDef::Inst(id, _) = f.dfg.value_data(arg).def else {
                        panic!("constant limb")
                    };
                    let Immediate::Const(cid) = f.dfg.inst_data(id).immediates[0] else {
                        panic!("constant")
                    };
                    assert_eq!(f.constants.as_i64(cid), Some(expected));
                }
                assert!(
                    f.dfg
                        .inst_data(f.dfg.block_terminator(edge.target).unwrap())
                        .loc
                        .is_some()
                );
            }
        }
    }
}

#[test]
fn branch_truthiness_uses_every_limb() {
    for w in [8, 16, 32, 64] {
        for bits in [w + 1, w * 2, 129, 257] {
            for endian in [Endianness::Little, Endianness::Big] {
                let types = TypeContext::new();
                let ty = types.int_ty(bits);
                let mut b = FunctionBuilder::new(
                    "wide_branch",
                    types,
                    FunctionSignature::new(&[(TypeId::PTR, "in"), (TypeId::PTR, "out")], &[]),
                );
                let mut layout = DataLayout {
                    endianness: endian,
                    ..Default::default()
                };
                layout.pointer_layout.insert(0, (4, 4));
                b.set_data_layout(layout);
                b.set_current_loc(Some(forge_ir::analysis::debug_info::SourceLocation::new(
                    "branch.rs",
                    9,
                    1,
                )));
                let (_, p) = b.create_entry_block();
                let input = b.load(p[0], ty);
                let yes = b.create_block();
                let no = b.create_block();
                b.branch(input, yes, &[], no, &[]);
                for (block, marker) in [(yes, 17), (no, 29)] {
                    b.switch_to_block(block);
                    let value = b.const_int(marker, TypeId::I8);
                    b.store(value, p[1]);
                    b.ret(&[]);
                }
                let mut f = b.finish().unwrap();
                split(&mut f, w).unwrap();
                Verifier::with_ctx(f.types.clone()).verify(&f).unwrap();
                assert_eq!(split(&mut f, w).unwrap().total(), 0);
                assert!(
                    f.dfg
                        .insts()
                        .filter(|(_, d)| !d.is_tombstone())
                        .all(|(_, d)| d.loc.is_some())
                );
                // 零、每个肢边界、最高位与全部有效位置位；全 1 的两肢不能被 XOR 消掉。
                let mut cases = vec![Vec::new(), vec![bits - 1], (0..bits).collect()];
                cases.extend((0..bits).step_by(w as usize).map(|bit| vec![bit]));
                for set_bits in cases {
                    let size = bits.div_ceil(8) as usize;
                    let mut memory = HashMap::new();
                    for i in 0..size {
                        memory.insert(0x1000 + i as u64, 0);
                    }
                    for &bit in &set_bits {
                        let byte = (bit / 8) as usize;
                        let offset = if endian == Endianness::Little {
                            byte
                        } else {
                            size - 1 - byte
                        };
                        *memory.get_mut(&(0x1000 + offset as u64)).unwrap() |= 1 << (bit % 8);
                    }
                    memory.insert(0x3000, 0xcc);
                    conversion_tests::execute(&f, &mut memory, &[0x1000, 0x3000]);
                    assert_eq!(
                        memory[&0x3000],
                        if set_bits.is_empty() { 29 } else { 17 },
                        "W={w} i{bits} {endian:?} set_bits={set_bits:?}"
                    );
                }
            }
        }
    }
}
