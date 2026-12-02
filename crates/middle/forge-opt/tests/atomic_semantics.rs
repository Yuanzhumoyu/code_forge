//! 多次 relaxed 读取也是独立观察；普通访存优化不能合并、删除或提升原子访问。
use forge_ir::*;
use forge_opt::{OptimizationLevel, PassManager};

fn atoms(f: &Function) -> Vec<(Opcode, AtomicInfo)> {
    f.dfg
        .blocks()
        .flat_map(|(_, b)| b.inst_order.iter())
        .filter_map(|i| {
            let inst = f.dfg.inst_data(*i);
            inst.atomic_info().unwrap().map(|info| (inst.opcode, info))
        })
        .collect()
}

#[test]
fn optimization_preserves_relaxed_observations_and_fence_scope() {
    for bits in [8, 16, 32, 64] {
        for endian in [Endianness::Little, Endianness::Big] {
            for level in [
                OptimizationLevel::O1,
                OptimizationLevel::O2,
                OptimizationLevel::O3,
            ] {
                let mut b = FunctionBuilder::new(
                    "atomic",
                    TypeContext::new(),
                    FunctionSignature::new(&[(TypeId::PTR, "p")], &[TypeId::I32]),
                );
                let mut layout = DataLayout {
                    endianness: endian,
                    ..DataLayout::default()
                };
                layout.pointer_layout.insert(0, (bits / 8, bits / 8));
                b.set_data_layout(layout);
                let (entry, p) = b.create_entry_block();
                b.switch_to_block(entry);
                let value = b.const_int(17i32, TypeId::I32);
                let relaxed = AtomicAccess::new(Ordering::Monotonic, 4);
                b.atomic_store(value, p[0], relaxed);
                b.atomic_load(p[0], TypeId::I32, relaxed); // 未使用的同步观察仍保留。
                let first = b.atomic_load(p[0], TypeId::I32, relaxed);
                b.fence_in_scope(Ordering::Acquire, SynchronizationScope::SingleThread);
                let second = b.atomic_load(p[0], TypeId::I32, relaxed);
                b.atomic_store(value, p[0], AtomicAccess::new(Ordering::Release, 4));
                b.fence(Ordering::SequentiallyConsistent);
                let result = b.isub(second, first);
                b.ret(&[result]);
                let mut f = b.finish().unwrap();
                let before = atoms(&f);
                PassManager::for_level(level)
                    .run_on_function(&mut f)
                    .unwrap();
                Verifier::with_ctx(f.types.clone()).verify(&f).unwrap();
                assert_eq!(
                    atoms(&f),
                    before,
                    "bits={bits} endian={endian:?} level={level:?}"
                );
            }
        }
    }
}

#[test]
fn atomic_poll_remains_inside_the_loop() {
    for level in [
        OptimizationLevel::O1,
        OptimizationLevel::O2,
        OptimizationLevel::O3,
    ] {
        let mut b = FunctionBuilder::new(
            "poll",
            TypeContext::new(),
            FunctionSignature::new(&[(TypeId::PTR, "p")], &[TypeId::I32]),
        );
        let (entry, p) = b.create_entry_block();
        let poll = b.create_block();
        let (exit, result) = b.create_block_with_tys(&[TypeId::I32]);
        b.switch_to_block(entry);
        b.jump(poll, &[]);
        b.switch_to_block(poll);
        let value = b.atomic_load(p[0], TypeId::I32, AtomicAccess::new(Ordering::Acquire, 4));
        let zero = b.const_int(0i32, TypeId::I32);
        let wait = b.icmp(IntCC::Eq, value, zero);
        b.branch(wait, poll, &[], exit, &[value]);
        b.switch_to_block(exit);
        b.ret(&[result[0]]);
        let mut f = b.finish().unwrap();
        let access = f
            .dfg
            .insts()
            .find(|(_, i)| i.opcode == Opcode::AtomicLoad)
            .unwrap()
            .0;
        PassManager::for_level(level)
            .run_on_function(&mut f)
            .unwrap();
        Verifier::with_ctx(f.types.clone()).verify(&f).unwrap();
        let inst = f.dfg.inst_data(access);
        assert!(!inst.is_tombstone());
        assert_eq!(
            inst.block, poll,
            "LICM must not move an atomic poll to the preheader"
        );
    }
}
