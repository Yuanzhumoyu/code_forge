//! 合法化语义矩阵独立于宿主 ABI；这里不宣称原生 8/16/32 位执行支持。
use super::*;

#[test]
fn atomic_rmw_cfg_preserves_width_order_and_use_lists() {
    for pointer_bits in [8, 16, 32, 64] {
        for endian in [Endianness::Little, Endianness::Big] {
            for bits in [8u32, 16, 32, 64, 128] {
                let types = TypeContext::new();
                let mut layout = DataLayout {
                    endianness: endian,
                    ..DataLayout::default()
                };
                layout
                    .pointer_layout
                    .insert(0, (pointer_bits / 8, pointer_bits / 8));
                types.borrow_mut().set_data_layout(layout);
                let ty = types.int_ty(bits);
                let mut b = FunctionBuilder::new(
                    "rmw",
                    types,
                    FunctionSignature::new(&[(TypeId::PTR, "p"), (ty, "v")], &[ty]),
                );
                let (_, p) = b.create_entry_block();
                let first = b.atomic_rmw(AtomicRmwOp::Min, p[0], p[1], Ordering::AcquireRelease);
                let second = b.atomic_rmw(
                    AtomicRmwOp::Nand,
                    p[0],
                    first,
                    Ordering::SequentiallyConsistent,
                );
                b.ret(&[second]);
                let mut f = b.finish().unwrap();
                // 先建立 CFG 缓存，验证拆块后缓存与 use-lists 都被正确维护。
                let _ = f.successors();
                let jobs: Vec<_> = f
                    .dfg
                    .insts()
                    .filter(|(_, d)| d.opcode == Opcode::AtomicRmw)
                    .map(|(i, _)| i)
                    .collect();
                for i in jobs {
                    expand(&mut f, i, &[pointer_bits as u16]).unwrap();
                }
                Verifier::with_ctx(f.types.clone()).verify(&f).unwrap();
                let loads: Vec<_> = f
                    .dfg
                    .insts()
                    .filter(|(_, d)| d.opcode == Opcode::AtomicLoad)
                    .collect();
                let swaps: Vec<_> = f
                    .dfg
                    .insts()
                    .filter(|(_, d)| d.opcode == Opcode::Cmpxchg)
                    .collect();
                assert_eq!(loads.len(), 2);
                assert_eq!(swaps.len(), 2);
                assert!(!f.dfg.insts().any(|(_, d)| matches!(
                    d.opcode,
                    Opcode::Load | Opcode::Store | Opcode::AtomicRmw
                )));
                for (_, d) in loads.iter().chain(swaps.iter()) {
                    assert_eq!(f.dfg.value_type(d.results[0]), Some(ty));
                    assert_eq!(d.atomic_info().unwrap().unwrap().align, Some(bits / 8));
                }
                for ((_, d), order) in swaps
                    .iter()
                    .zip([Ordering::AcquireRelease, Ordering::SequentiallyConsistent])
                {
                    let info = d.atomic_info().unwrap().unwrap();
                    assert_eq!(info.ordering, order);
                    assert_eq!(info.failure, Some(Ordering::Monotonic));
                    assert!(!info.weak);
                }
            }
        }
    }
}
