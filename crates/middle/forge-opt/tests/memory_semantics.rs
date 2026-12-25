//! 内存优化回归：独立执行器比较 DSE/CSE/GVN 的字节或返回值语义，
//! 并检查 LICM 对陷阱、写入和排序屏障的保守边界。执行器只支持各用例所需的 IR 子集，
//! 遇到未知指令直接失败，不将这些探针视为完整 IR 解释器或 ABI 执行验证。
use forge_ir::ir::mem_flags::MemFlags;
use forge_ir::ir::opcode::{AtomicRmwOp, Ordering};
use forge_ir::*;
use forge_opt::OptimizationPass;
use forge_opt::advanced::aegraph::AeGraphPass;
use forge_opt::scalar::dead_store::DeadStoreElimPass;
use std::collections::HashMap;

fn builder(params: &[(TypeId, &str)]) -> (FunctionBuilder, Vec<Value>) {
    let mut b = FunctionBuilder::new(
        "memory",
        TypeContext::new(),
        FunctionSignature::new(params, &[]),
    );
    let (entry, args) = b.create_block_with_params(params);
    b.switch_to_block(entry);
    (b, args)
}

// 有意不调用 AliasAnalysis、布局或优化器的偏移函数；这个执行器只接受测试使用的 i8 GEP。
fn execute_bytes(func: &Function, inputs: &[i64]) -> (Vec<u8>, Vec<Vec<u8>>) {
    let mut values: HashMap<Value, u64> = func
        .dfg
        .block_param_values(func.entry())
        .iter()
        .copied()
        .zip(inputs.iter().map(|v| *v as u64))
        .collect();
    let mut memory = vec![0x55u8; 64];
    let mut reads = Vec::new();
    for &id in &func.dfg.block(func.entry()).inst_order {
        let inst = func.dfg.inst_data(id);
        let result = match inst.opcode {
            Opcode::Iconst => Some(
                func.constants
                    .as_i64(inst.immediates[0].as_const().unwrap())
                    .unwrap() as u64,
            ),
            Opcode::Alloca => Some(0),
            Opcode::GetElementPtr => {
                assert_eq!(inst.immediates[0], Immediate::Type(TypeId::I8));
                Some(values[&inst.operands[0]].wrapping_add(values[&inst.operands[1]]))
            }
            Opcode::Store => {
                let size = match func.dfg.value_type(inst.operands[0]).unwrap() {
                    TypeId::I8 => 1,
                    TypeId::I16 => 2,
                    TypeId::I32 => 4,
                    TypeId::I64 => 8,
                    ty => panic!("unsupported {ty:?}"),
                };
                let addr = values[&inst.operands[1]] as usize;
                memory[addr..addr + size]
                    .copy_from_slice(&values[&inst.operands[0]].to_le_bytes()[..size]);
                None
            }
            Opcode::Load => {
                assert_eq!(func.dfg.value_type(inst.results[0]), Some(TypeId::I64));
                let addr = values[&inst.operands[0]] as usize;
                let bytes = memory[addr..addr + 8].to_vec();
                let value = u64::from_le_bytes(bytes.as_slice().try_into().unwrap());
                reads.push(bytes);
                Some(value)
            }
            Opcode::Nop | Opcode::Ret => None,
            opcode => panic!("unsupported {opcode:?}"),
        };
        if let Some(value) = result {
            values.insert(inst.results[0], value);
        }
    }
    (memory, reads)
}

fn constant(b: &mut FunctionBuilder, width: usize, pattern: i64) -> Value {
    match width {
        1 => b.constant(pattern as i8),
        2 => b.constant(pattern as i16),
        4 => b.constant(pattern as i32),
        8 => b.constant(pattern),
        _ => unreachable!(),
    }
}

fn count(func: &Function, opcode: Opcode) -> usize {
    func.dfg
        .insts()
        .filter(|(_, inst)| inst.opcode == opcode)
        .count()
}

#[test]
fn dse_preserves_bytes_for_disjoint_partial_and_complete_overwrites() {
    // 以最终字节和中途读取结果作独立参照，不复用被测的 fully_covers 判定；
    // 宽度与正负偏移组合同时覆盖相离、部分重叠和完整覆盖。
    let mut eliminated = 0;
    for first_width in [1, 2, 4, 8] {
        for second_width in [1, 2, 4, 8] {
            for offset in -8..=16 {
                for read_between in [false, true] {
                    let (mut b, _) = builder(&[]);
                    let allocation = b.alloca(TypeId::I8, 64);
                    let base_offset = b.constant(16i64);
                    let base = b.gep(allocation, &[base_offset], TypeId::I8);
                    let index = b.constant(offset as i64);
                    let other = b.gep(base, &[index], TypeId::I8);
                    let first = constant(&mut b, first_width, 0x1234567812345678);
                    let second = constant(&mut b, second_width, 0x7654321076543210);
                    b.store_with_flags(first, base, MemFlags::UNALIGNED);
                    if read_between {
                        b.load(base, TypeId::I64);
                    }
                    b.store_with_flags(second, other, MemFlags::UNALIGNED);
                    b.load(base, TypeId::I64);
                    b.ret(&[]);
                    let mut func = b.finish().unwrap();
                    let before = execute_bytes(&func, &[]);
                    eliminated += DeadStoreElimPass::new()
                        .run_on_function(&mut func)
                        .unwrap()
                        .instructions_removed;
                    assert_eq!(
                        execute_bytes(&func, &[]),
                        before,
                        "widths {first_width}/{second_width}, offset {offset}, read={read_between}"
                    );
                }
            }
        }
    }
    assert!(eliminated > 0, "完整覆盖必须仍能优化");
}

#[test]
fn dse_unknown_gep_preserves_all_possible_outputs() {
    let (mut b, params) = builder(&[(TypeId::I64, "offset")]);
    let allocation = b.alloca(TypeId::I8, 64);
    let base_offset = b.constant(16i64);
    let base = b.gep(allocation, &[base_offset], TypeId::I8);
    let other = b.gep(base, &[params[0]], TypeId::I8);
    let first = b.constant(0x1234567812345678i64);
    let second = b.constant(7i64);
    b.store(first, base);
    b.store(second, other);
    b.load(base, TypeId::I64);
    b.ret(&[]);
    let mut func = b.finish().unwrap();
    let expected: Vec<_> = (-8..=16).map(|n| execute_bytes(&func, &[n])).collect();
    DeadStoreElimPass::new().run_on_function(&mut func).unwrap();
    for (n, expected) in (-8..=16).zip(expected) {
        assert_eq!(execute_bytes(&func, &[n]), expected);
    }
}

fn barrier(b: &mut FunctionBuilder, ptr: Value, value: Value, kind: usize) {
    match kind {
        0 => {
            b.load_with_flags(ptr, TypeId::I32, MemFlags::VOLATILE);
        }
        1 => b.store_with_flags(value, ptr, MemFlags::VOLATILE),
        2 => b.fence(Ordering::SequentiallyConsistent),
        3 => {
            b.atomic_load(
                ptr,
                TypeId::I32,
                forge_ir::AtomicAccess::new(Ordering::Acquire, 4),
            );
        }
        4 => b.atomic_store(
            value,
            ptr,
            forge_ir::AtomicAccess::new(Ordering::Release, 4),
        ),
        5 => {
            b.atomic_rmw(
                AtomicRmwOp::Add,
                ptr,
                value,
                Ordering::SequentiallyConsistent,
            );
        }
        6 => {
            b.call(FuncRef::new(0), &[ptr], &[TypeId::I32]);
        }
        _ => unreachable!(),
    }
}

#[test]
fn dse_and_load_reuse_respect_all_ordering_boundaries() {
    for kind in 0..7 {
        // 1) DSE 不可跨越任何排序屏障消除前序 store。
        let (mut b, _) = builder(&[]);
        let ptr = b.alloca(TypeId::I32, 1);
        let separate = b.alloca(TypeId::I32, 1);
        let value = b.constant(7i32);
        b.store(value, ptr);
        b.load(ptr, TypeId::I32);
        barrier(&mut b, separate, value, kind);
        b.store(value, ptr);
        b.load(ptr, TypeId::I32);
        b.ret(&[]);
        let mut dse_func = b.finish().unwrap();
        let orig_stores = count(&dse_func, Opcode::Store);
        DeadStoreElimPass::new()
            .run_on_function(&mut dse_func)
            .unwrap();
        assert_eq!(
            count(&dse_func, Opcode::Store),
            orig_stores,
            "dse barrier {kind}"
        );

        // 2) Load 复用不可跨越任何排序屏障（即便屏障操作的是不同对象 `separate`）。
        let (mut lb, _) = builder(&[]);
        let lptr = lb.alloca(TypeId::I32, 1);
        let lsep = lb.alloca(TypeId::I32, 1);
        let lval = lb.constant(7i32);
        lb.load(lptr, TypeId::I32);
        barrier(&mut lb, lsep, lval, kind);
        lb.load(lptr, TypeId::I32);
        lb.ret(&[]);
        let mut load_func = lb.finish().unwrap();
        let orig_loads = count(&load_func, Opcode::Load);
        AeGraphPass::new().run_on_function(&mut load_func).unwrap();
        assert_eq!(
            count(&load_func, Opcode::Load),
            orig_loads,
            "aegraph barrier {kind}"
        );
    }
}

#[test]
fn load_reuse_invalidates_returning_calls_and_atomics() {
    for kind in [5, 6] {
        let (mut b, _) = builder(&[]);
        let ptr = b.alloca(TypeId::I32, 1);
        let value = b.constant(7i32);
        b.load(ptr, TypeId::I32);
        barrier(&mut b, ptr, value, kind);
        b.load(ptr, TypeId::I32);
        b.ret(&[]);
        let func = b.finish().unwrap();
        let pass = AeGraphPass::new();
        let mut transformed = func.clone();
        pass.run_on_function(&mut transformed).unwrap();
        assert_eq!(
            count(&transformed, Opcode::Load),
            2,
            "{} barrier {kind}",
            pass.name()
        );
    }
}

#[test]
fn load_reuse_distinguishes_overlapping_frame_bytes() {
    for offset in [1, 8] {
        let (mut b, _) = builder(&[]);
        let ptr = b.stack_addr(0);
        let other = b.stack_addr(offset);
        let byte = b.constant(9i8);
        b.load(ptr, TypeId::I64);
        b.store(byte, other);
        b.load(ptr, TypeId::I64);
        b.ret(&[]);
        let func = b.finish().unwrap();
        let pass = AeGraphPass::new();
        let mut transformed = func.clone();
        pass.run_on_function(&mut transformed).unwrap();
        assert_eq!(
            count(&transformed, Opcode::Load),
            if offset == 1 { 2 } else { 1 }
        );
    }
}

#[test]
fn load_reuse_preserves_endian_semantics() {
    let (mut b, _) = builder(&[]);
    let ptr = b.alloca(TypeId::I64, 1);
    b.load_with_flags(ptr, TypeId::I64, MemFlags::LITTLE_ENDIAN);
    b.load_with_flags(ptr, TypeId::I64, MemFlags::BIG_ENDIAN);
    b.ret(&[]);
    let func = b.finish().unwrap();
    let pass = AeGraphPass::new();
    let mut transformed = func.clone();
    pass.run_on_function(&mut transformed).unwrap();
    assert_eq!(count(&transformed, Opcode::Load), 2);
}

#[test]
fn dse_does_not_cross_a_barrier_without_intervening_reads() {
    for kind in 0..7 {
        let (mut b, _) = builder(&[]);
        let ptr = b.alloca(TypeId::I32, 1);
        let other = b.alloca(TypeId::I32, 1);
        let value = b.constant(7i32);
        b.store(value, ptr);
        barrier(&mut b, other, value, kind);
        b.store(value, ptr);
        b.ret(&[]);
        let mut func = b.finish().unwrap();
        let expected = count(&func, Opcode::Store);
        DeadStoreElimPass::new().run_on_function(&mut func).unwrap();
        assert_eq!(count(&func, Opcode::Store), expected, "barrier {kind}");
    }
}

#[test]
fn aegraph_merge_cannot_reuse_a_load_from_before_a_conditional_write() {
    let (mut b, args) = builder(&[(TypeId::BOOL, "condition")]);
    let ptr = b.alloca(TypeId::I32, 1);
    let value = b.constant(7i32);
    b.load(ptr, TypeId::I32);
    // 创建顺序让 merge 先于分支被 DFS 访问，不能依赖兄弟块访问顺序使 load 失效。
    let merge = b.create_block();
    let left = b.create_block();
    let right = b.create_block();
    b.branch(args[0], left, &[], right, &[]);
    b.switch_to_block(left);
    b.store(value, ptr);
    b.jump(merge, &[]);
    b.switch_to_block(right);
    b.jump(merge, &[]);
    b.switch_to_block(merge);
    b.load(ptr, TypeId::I32);
    b.ret(&[]);
    let mut func = b.finish().unwrap();
    AeGraphPass::new().run_on_function(&mut func).unwrap();
    assert_eq!(count(&func, Opcode::Load), 2);
}

#[test]
fn licm_requires_nontrapping_reads_and_checks_write_ranges() {
    use forge_opt::loops::licm::LicmPass;
    for notrap in [false, true] {
        for overlap in [false, true] {
            let (mut b, args) = builder(&[(TypeId::BOOL, "condition")]);
            let ptr = b.stack_addr(0);
            let other = b.stack_addr(if overlap { 1 } else { 8 });
            let value = b.constant(7i8);
            let header = b.create_block();
            let body = b.create_block();
            let exit = b.create_block();
            b.jump(header, &[]);
            b.switch_to_block(header);
            b.branch(args[0], body, &[], exit, &[]);
            b.switch_to_block(body);
            b.load_with_flags(
                ptr,
                TypeId::I64,
                if notrap {
                    MemFlags::NOTRAP
                } else {
                    MemFlags::NONE
                },
            );
            b.store(value, other);
            b.jump(header, &[]);
            b.switch_to_block(exit);
            b.ret(&[]);
            let mut func = b.finish().unwrap();
            LicmPass::new().run_on_function(&mut func).unwrap();
            let remains = func
                .dfg
                .block(body)
                .inst_order
                .iter()
                .any(|id| func.dfg.inst_data(*id).opcode == Opcode::Load);
            assert_eq!(
                remains,
                !notrap || overlap,
                "notrap={notrap}, overlap={overlap}"
            );
        }
    }
}
