//! mem2reg 的语义回归：独立执行 CFG，并在转换前后校验 SSA/use-list。
//! 执行器只支持本文件使用的整数子集，不复用优化器的别名或数据流分析。
use forge_ir::ir::mem_flags::MemFlags;
use forge_ir::ir::opcode::Ordering;
use forge_ir::*;
use forge_opt::scalar::mem2reg::Mem2RegPass;
use forge_opt::{OptimizationLevel, OptimizationPass, PassManager};
use std::collections::HashMap;

fn builder() -> (FunctionBuilder, Value) {
    let mut b = FunctionBuilder::new(
        "promote",
        TypeContext::new(),
        FunctionSignature::new(&[(TypeId::I64, "input")], &[TypeId::I64]),
    );
    let (_, args) = b.create_entry_block();
    (b, args[0])
}

fn count(func: &Function, opcode: Opcode) -> usize {
    func.dfg.insts().filter(|(_, i)| i.opcode == opcode).count()
}

fn promote(func: &mut Function) {
    Verifier::with_ctx(func.types.clone()).verify(func).unwrap();
    Mem2RegPass::new().run_on_function(func).unwrap();
    Verifier::with_ctx(func.types.clone()).verify(func).unwrap();
}

fn width(ty: TypeId) -> usize {
    match ty {
        TypeId::I8 => 1,
        TypeId::I32 => 4,
        TypeId::I64 | TypeId::PTR => 8,
        _ => panic!("unsupported type {ty:?}"),
    }
}

fn execute(func: &Function, input: u64) -> u64 {
    let mut values = HashMap::new();
    values.insert(func.dfg.block_param_values(func.entry())[0], input);
    let mut memory = [0x55u8; 512];
    let mut allocation = 128;
    let mut block = func.entry();
    // 有界测试的循环若被错误改成不终止，直接报告失败。
    for _ in 0..1000 {
        for &id in &func.dfg.block(block).inst_order {
            let inst = func.dfg.inst_data(id);
            let result = match inst.opcode {
                Opcode::Iconst => Some(
                    func.constants
                        .as_i64(inst.immediates[0].as_const().unwrap())
                        .unwrap() as u64,
                ),
                Opcode::StackAddr => match inst.immediates[0] {
                    Immediate::Int(offset) => Some(offset as u64),
                    _ => panic!("invalid stack address"),
                },
                Opcode::Alloca => {
                    allocation += 16;
                    Some(allocation)
                }
                Opcode::Store => {
                    let bytes = if inst.mem_flags.contains(MemFlags::BIG_ENDIAN) {
                        values[&inst.operands[0]].to_be_bytes()
                    } else {
                        values[&inst.operands[0]].to_le_bytes()
                    };
                    let size = width(func.dfg.value_type(inst.operands[0]).unwrap());
                    let address = values[&inst.operands[1]] as usize;
                    let bytes = if inst.mem_flags.contains(MemFlags::BIG_ENDIAN) {
                        &bytes[8 - size..]
                    } else {
                        &bytes[..size]
                    };
                    memory[address..address + size].copy_from_slice(bytes);
                    None
                }
                Opcode::Load => {
                    let size = width(func.dfg.value_type(inst.results[0]).unwrap());
                    let address = values[&inst.operands[0]] as usize;
                    let mut bytes = [0; 8];
                    Some(if inst.mem_flags.contains(MemFlags::BIG_ENDIAN) {
                        bytes[8 - size..].copy_from_slice(&memory[address..address + size]);
                        u64::from_be_bytes(bytes)
                    } else {
                        bytes[..size].copy_from_slice(&memory[address..address + size]);
                        u64::from_le_bytes(bytes)
                    })
                }
                Opcode::Iadd => {
                    Some(values[&inst.operands[0]].wrapping_add(values[&inst.operands[1]]))
                }
                Opcode::Icmp => {
                    let a = values[&inst.operands[0]];
                    let b = values[&inst.operands[1]];
                    Some(match inst.immediates[0] {
                        Immediate::IntCC(IntCC::Eq) => a == b,
                        Immediate::IntCC(IntCC::Ult) => a < b,
                        _ => panic!("unsupported comparison"),
                    } as u64)
                }
                Opcode::Copy => Some(values[&inst.operands[0]]),
                // 仅供本文件的字节缓冲用例：`gep i8` 按线性字节偏移计算。
                Opcode::GetElementPtr => {
                    let base = values[&inst.operands[0]];
                    let index = values[&inst.operands[1]];
                    assert!(
                        matches!(inst.immediates[0], Immediate::Type(TypeId::I8)),
                        "executor only supports linear i8 geps"
                    );
                    Some(base.wrapping_add(index))
                }
                Opcode::Nop | Opcode::Ret | Opcode::Jmp | Opcode::Br | Opcode::Switch => None,
                opcode => panic!("unsupported instruction {opcode:?}"),
            };
            if let Some(result) = result {
                values.insert(inst.results[0], result);
            }
        }
        let (next, args) = match func.dfg.term_kind(block).unwrap() {
            TermKind::Return => return values[&func.dfg.term_return_values(block).unwrap()[0]],
            TermKind::Jump => func.dfg.term_jump(block).unwrap(),
            TermKind::Branch => {
                let (cond, yes, a, no, b) = func.dfg.term_branch(block).unwrap();
                if values[&cond] != 0 {
                    (yes, a)
                } else {
                    (no, b)
                }
            }
            TermKind::Switch => {
                let view = func.dfg.term_switch(block).unwrap();
                view.cases
                    .iter()
                    .find(|case| case.value as u64 == values[&view.discriminant])
                    .map(|case| (case.target, case.args))
                    .unwrap_or((view.default_block, view.default_args))
            }
            kind => panic!("unsupported terminator {kind:?}"),
        };
        // 块参数是并行赋值；回边的旧值须先全部求值，再写入新一轮参数。
        let args: Vec<_> = args.iter().map(|v| values[v]).collect();
        assert_eq!(args.len(), func.dfg.block_param_values(next).len());
        for (&param, value) in func.dfg.block_param_values(next).iter().zip(args) {
            values.insert(param, value);
        }
        block = next;
    }
    panic!("execution did not terminate");
}

#[test]
fn frame_forwarding_preserves_writes_and_closes_replacement_chains() {
    let (mut b, input) = builder();
    let addr = b.stack_addr(0);
    b.store(input, addr);
    let first = b.load(addr, TypeId::I64);
    b.store(first, addr);
    let second = b.load(addr, TypeId::I64);
    let seven = b.constant(7i64);
    b.store(seven, addr);
    let third = b.load(addr, TypeId::I64);
    let sum = b.iadd(second, third);
    b.ret(&[sum]);
    let mut func = b.finish().unwrap();
    promote(&mut func);
    assert_eq!(count(&func, Opcode::Load), 0);
    assert_eq!(count(&func, Opcode::Store), 3);
    assert_eq!(count(&func, Opcode::StackAddr), 1);
    assert_eq!(execute(&func, 42), 49);
}

#[test]
fn frame_overlap_invalidates_forwarding_and_load_before_store_survives() {
    for overlap in [false, true] {
        let (mut b, input) = builder();
        let addr = b.stack_addr(0);
        let other = b.stack_addr(1);
        let prior = b.load(addr, TypeId::I64);
        b.store(input, addr);
        if overlap {
            let byte = b.constant(0x7fu8);
            b.store_with_flags(byte, other, MemFlags::UNALIGNED);
        }
        let after = b.load(addr, TypeId::I64);
        let sum = b.iadd(prior, after);
        b.ret(&[sum]);
        let mut func = b.finish().unwrap();
        let expected = execute(&func, 17);
        promote(&mut func);
        assert_eq!(execute(&func, 17), expected);
        assert_eq!(count(&func, Opcode::Load), if overlap { 2 } else { 1 });
    }
}

#[test]
fn incompatible_width_type_and_endian_remain_memory_accesses() {
    for variant in 0..3 {
        let (mut b, input) = builder();
        let addr = b.alloca(TypeId::I64, 1);
        match variant {
            0 => {
                let small = b.constant(7i32);
                b.store(small, addr);
            }
            1 => {
                let float = b.constant(7.0f64);
                b.fstore(float, addr);
            }
            _ => b.store_with_flags(input, addr, MemFlags::BIG_ENDIAN),
        }
        let value = b.load_with_flags(addr, TypeId::I64, MemFlags::LITTLE_ENDIAN);
        b.ret(&[value]);
        let mut func = b.finish().unwrap();
        promote(&mut func);
        assert_eq!(count(&func, Opcode::Load), 1);
        assert_eq!(count(&func, Opcode::Alloca), 1);
        if variant == 2 {
            assert_eq!(execute(&func, 0x0102030405060708), 0x0807060504030201);
        }
    }
}

#[test]
fn forwarding_does_not_cross_observation_or_synchronization_boundaries() {
    for variant in 0..6 {
        let (mut b, input) = builder();
        let addr = b.stack_addr(0);
        b.store(input, addr);
        match variant {
            0 => {
                b.load_with_flags(addr, TypeId::I64, MemFlags::VOLATILE);
            }
            1 => b.store_with_flags(input, addr, MemFlags::VOLATILE),
            2 => {
                b.atomic_load(
                    addr,
                    TypeId::I64,
                    forge_ir::AtomicAccess::new(Ordering::Acquire, 8),
                );
            }
            3 => b.atomic_store(
                input,
                addr,
                forge_ir::AtomicAccess::new(Ordering::Release, 8),
            ),
            4 => b.fence(Ordering::SequentiallyConsistent),
            _ => {
                b.call(FuncRef::new(0), &[addr], &[TypeId::I64]);
            }
        }
        let value = b.load(addr, TypeId::I64);
        b.ret(&[value]);
        let mut func = b.finish().unwrap();
        let loads = count(&func, Opcode::Load);
        promote(&mut func);
        assert_eq!(count(&func, Opcode::Load), loads);
    }
}

#[test]
fn stored_or_returned_pointer_is_an_escape() {
    for return_pointer in [false, true] {
        let mut b = FunctionBuilder::new(
            "escape",
            TypeContext::new(),
            FunctionSignature::new(&[], &[TypeId::PTR]),
        );
        b.create_entry_block();
        let addr = b.alloca(TypeId::PTR, 1);
        let destination = b.alloca(TypeId::PTR, 1);
        b.store(addr, destination);
        if return_pointer {
            b.ret(&[addr]);
        } else {
            b.ret(&[destination]);
        }
        let mut func = b.finish().unwrap();
        promote(&mut func);
        assert!(count(&func, Opcode::Alloca) >= 1);
        let returned = func.dfg.term_return_values(func.entry()).unwrap()[0];
        assert_eq!(returned, if return_pointer { addr } else { destination });
        if !return_pointer {
            assert_eq!(count(&func, Opcode::Alloca), 2);
        }
    }
}

fn diamond(initialize_both: bool) -> Function {
    let (mut b, input) = builder();
    let left = b.create_block();
    let right = b.create_block();
    let merge = b.create_block();
    let addr = b.alloca(TypeId::I64, 1);
    let zero = b.constant(0i64);
    let a = b.constant(11i64);
    let c = b.constant(23i64);
    let cond = b.icmp(IntCC::Eq, input, zero);
    b.branch(cond, left, &[], right, &[]);
    b.switch_to_block(left);
    b.store(a, addr);
    b.jump(merge, &[]);
    b.switch_to_block(right);
    if initialize_both {
        b.store(c, addr);
    }
    b.jump(merge, &[]);
    b.switch_to_block(merge);
    let value = b.load(addr, TypeId::I64);
    b.ret(&[value]);
    b.finish().unwrap()
}

#[test]
fn diamond_merges_different_stores_and_preserves_uninitialized_paths() {
    let mut func = diamond(true);
    let expected: Vec<_> = [0, 1].map(|n| execute(&func, n)).to_vec();
    promote(&mut func);
    assert_eq!(count(&func, Opcode::Alloca), 0);
    assert_eq!(count(&func, Opcode::Load), 0);
    assert_eq!(count(&func, Opcode::Store), 0);
    assert_eq!([0, 1].map(|n| execute(&func, n)).as_slice(), expected);
    let mut uninitialized = diamond(false);
    promote(&mut uninitialized);
    assert_eq!(count(&uninitialized, Opcode::Alloca), 1);
    assert_eq!(count(&uninitialized, Opcode::Load), 1);
}

#[test]
fn loop_carries_values_through_backedges_and_survives_the_o3_pipeline() {
    let (mut b, limit) = builder();
    let header = b.create_block();
    let body = b.create_block();
    let exit = b.create_block();
    let addr = b.alloca(TypeId::I64, 1);
    let zero = b.constant(0i64);
    let one = b.constant(1i64);
    b.store(zero, addr);
    b.jump(header, &[]);
    b.switch_to_block(header);
    let current = b.load(addr, TypeId::I64);
    let cond = b.icmp(IntCC::Ult, current, limit);
    b.branch(cond, body, &[], exit, &[]);
    b.switch_to_block(body);
    let increment = b.iadd(current, one);
    b.store(increment, addr);
    b.jump(header, &[]);
    b.switch_to_block(exit);
    let result = b.load(addr, TypeId::I64);
    b.ret(&[result]);
    let original = b.finish().unwrap();
    let mut promoted = original.clone();
    promote(&mut promoted);
    assert_eq!(count(&promoted, Opcode::Alloca), 0);
    let mut pipeline = original.clone();
    PassManager::for_level(OptimizationLevel::O3)
        .run_on_function(&mut pipeline)
        .unwrap();
    Verifier::with_ctx(pipeline.types.clone())
        .verify(&pipeline)
        .unwrap();
    for n in 0..32 {
        assert_eq!(execute(&original, n), n);
        assert_eq!(execute(&promoted, n), n);
        assert_eq!(execute(&pipeline, n), n);
    }
}

#[test]
fn repeated_target_edges_keep_their_original_arguments() {
    for switch in [false, true] {
        let (mut b, input) = builder();
        let entry = b.current_block();
        let (merge, params) = b.create_block_with_tys(&[TypeId::I64]);
        b.switch_to_block(entry);
        let addr = b.alloca(TypeId::I64, 1);
        let zero = b.constant(0i64);
        let a = b.constant(11i64);
        let c = b.constant(23i64);
        b.store(input, addr);
        let cond = b.icmp(IntCC::Eq, input, zero);
        b.branch(cond, merge, &[a], merge, &[c]);
        b.switch_to_block(merge);
        let value = b.load(addr, TypeId::I64);
        let sum = b.iadd(value, params[0]);
        b.ret(&[sum]);
        let mut func = b.finish().unwrap();
        if switch {
            func.switch(func.entry(), input, merge, [c], &[(0, merge, &[a])]);
        }
        let expected = [0, 1, 9].map(|n| execute(&func, n));
        promote(&mut func);
        assert_eq!(count(&func, Opcode::Alloca), 0);
        assert_eq!([0, 1, 9].map(|n| execute(&func, n)), expected);
    }
}

#[test]
fn cross_block_replacement_chains_do_not_depend_on_block_numbering() {
    let (mut b, input) = builder();
    // 故意先建消费者，块编号与支配顺序相反。
    let consumer = b.create_block();
    let producer = b.create_block();
    let addr = b.alloca(TypeId::I64, 1);
    b.store(input, addr);
    b.jump(producer, &[]);
    b.switch_to_block(producer);
    let a = b.load(addr, TypeId::I64);
    b.store(a, addr);
    b.jump(consumer, &[]);
    b.switch_to_block(consumer);
    let c = b.load(addr, TypeId::I64);
    b.ret(&[c]);
    let mut func = b.finish().unwrap();
    promote(&mut func);
    assert_eq!(count(&func, Opcode::Alloca), 0);
    assert_eq!(execute(&func, 42), 42);
}

#[test]
fn no_load_and_no_memory_functions_preserve_observable_behavior() {
    for frame in [false, true] {
        let (mut b, input) = builder();
        if frame {
            let addr = b.stack_addr(0);
            b.store(input, addr);
        }
        b.ret(&[input]);
        let mut func = b.finish().unwrap();
        let result = Mem2RegPass::new().run_on_function(&mut func).unwrap();
        assert!(!result.changed);
        assert_eq!(execute(&func, 42), 42);
    }
}

#[test]
fn owned_slot_requires_initialization_before_the_first_read() {
    let (mut b, input) = builder();
    let addr = b.alloca(TypeId::I64, 1);
    let prior = b.load(addr, TypeId::I64);
    b.store(input, addr);
    let after = b.load(addr, TypeId::I64);
    let sum = b.iadd(prior, after);
    b.ret(&[sum]);
    let mut func = b.finish().unwrap();
    promote(&mut func);
    assert_eq!(count(&func, Opcode::Alloca), 1);
    assert_eq!(count(&func, Opcode::Load), 1);
    assert_eq!(count(&func, Opcode::Store), 1);
}

#[test]
fn raw_frame_access_asm_and_volatile_prevent_owned_promotion() {
    for variant in 0..3 {
        let (mut b, input) = builder();
        let next = b.create_block();
        let addr = b.alloca(TypeId::I64, 1);
        b.store(input, addr);
        match variant {
            0 => {
                let frame = b.stack_addr(0);
                b.store(input, frame);
            }
            1 => b.inline_asm(""),
            _ => {
                b.load_with_flags(addr, TypeId::I64, MemFlags::VOLATILE);
            }
        }
        b.jump(next, &[]);
        b.switch_to_block(next);
        let value = b.load(addr, TypeId::I64);
        b.ret(&[value]);
        let mut func = b.finish().unwrap();
        promote(&mut func);
        assert_eq!(count(&func, Opcode::Alloca), 1);
        assert_eq!(count(&func, Opcode::Load), if variant == 2 { 2 } else { 1 });
    }
}

#[test]
fn independent_scalar_and_float_allocations_are_fully_removed() {
    let mut b = FunctionBuilder::new(
        "scalars",
        TypeContext::new(),
        FunctionSignature::new(&[], &[TypeId::I64, TypeId::F64]),
    );
    b.create_entry_block();
    let next = b.create_block();
    let integer = b.alloca(TypeId::I64, 1);
    let float = b.alloca(TypeId::F64, 1);
    let a = b.constant(7i64);
    let c = b.constant(3.5f64);
    b.store(a, integer);
    b.fstore(c, float);
    b.jump(next, &[]);
    b.switch_to_block(next);
    let x = b.load(integer, TypeId::I64);
    let y = b.fload(float, TypeId::F64);
    b.ret(&[x, y]);
    let mut func = b.finish().unwrap();
    promote(&mut func);
    for opcode in [
        Opcode::Alloca,
        Opcode::Load,
        Opcode::Store,
        Opcode::Fload,
        Opcode::Fstore,
    ] {
        assert_eq!(count(&func, opcode), 0);
    }
    let (_, args) = func.dfg.term_jump(func.entry()).unwrap();
    assert_eq!(args, &[a, c]);
    assert_eq!(
        func.dfg.term_return_values(next).unwrap(),
        func.dfg.block_param_values(next)
    );
}

#[test]
fn invoke_edges_receive_promoted_values_without_losing_existing_arguments() {
    let (mut b, input) = builder();
    let entry = b.current_block();
    let (normal, a) = b.create_block_with_tys(&[TypeId::I64]);
    let (unwind, c) = b.create_block_with_tys(&[TypeId::I64]);
    b.switch_to_block(entry);
    let addr = b.alloca(TypeId::I64, 1);
    let first = b.constant(11i64);
    let second = b.constant(23i64);
    b.store(input, addr);
    // 调用没有取得 addr，因而无法观察此独占对象；两条边的原实参不同。
    b.invoke(
        FuncRef::new(0),
        &[],
        TypeId::VOID,
        normal,
        &[first],
        unwind,
        &[second],
    );
    b.switch_to_block(normal);
    let x = b.load(addr, TypeId::I64);
    let x = b.iadd(x, a[0]);
    b.ret(&[x]);
    b.switch_to_block(unwind);
    let y = b.load(addr, TypeId::I64);
    let y = b.iadd(y, c[0]);
    b.ret(&[y]);
    let mut func = b.finish().unwrap();
    promote(&mut func);
    assert_eq!(count(&func, Opcode::Alloca), 0);
    let (_, _, _, _, normal_args, _, unwind_args) = func.dfg.term_invoke(entry).unwrap();
    assert_eq!(normal_args, &[first, input]);
    assert_eq!(unwind_args, &[second, input]);
}

/// rustc 降级把指针/返回槽做成 `alloca i8, count N, align N`（逐字节缓冲）。
/// 只要所有直接访问是同一类型且大小、对齐成立，就应提升成 SSA。
/// 逐字节常量写满 8 字节后按 i64 读回：应折叠成常量，缓冲整体消失。
#[test]
fn byte_constant_stores_fold_into_wide_load() {
    let (mut b, input) = builder();
    let slot = b.alloca_aligned(TypeId::I8, 8, 8);
    let one = b.constant(1i8);
    b.store(one, slot);
    for offset in 1..8i64 {
        let index = b.constant(offset);
        let addr = b.gep(slot, &[index], TypeId::I8);
        let zero = b.constant(0i8);
        b.store(zero, addr);
    }
    let loaded = b.load(slot, TypeId::I64);
    let sum = b.iadd(loaded, input);
    b.ret(&[sum]);
    let mut func = b.finish().unwrap();
    promote(&mut func);
    // mem2reg 只负责把 load 折成常量；死 store/alloca 交给后续 DCE。
    assert_eq!(count(&func, Opcode::Load), 0);
    for n in 0..8 {
        assert_eq!(execute(&func, n), n + 1);
    }
}

/// 只有部分字节已知时不能折叠（其余字节可能来自任何写入）。
#[test]
fn partial_constant_bytes_keep_the_load() {
    let (mut b, input) = builder();
    let slot = b.alloca_aligned(TypeId::I8, 8, 8);
    let one = b.constant(1i8);
    b.store(one, slot);
    let loaded = b.load(slot, TypeId::I64);
    let sum = b.iadd(loaded, input);
    b.ret(&[sum]);
    let mut func = b.finish().unwrap();
    promote(&mut func);
    assert_eq!(count(&func, Opcode::Alloca), 1);
    assert_eq!(count(&func, Opcode::Load), 1);
}

#[test]
fn byte_counted_slot_with_consistent_typed_access_is_promoted() {
    let (mut b, input) = builder();
    let next = b.create_block();
    let slot = b.alloca_aligned(TypeId::I8, 8, 8);
    b.store(input, slot);
    b.jump(next, &[]);
    b.switch_to_block(next);
    let loaded = b.load(slot, TypeId::I64);
    let one = b.constant(1i64);
    let sum = b.iadd(loaded, one);
    b.ret(&[sum]);
    let mut func = b.finish().unwrap();
    promote(&mut func);
    assert_eq!(count(&func, Opcode::Alloca), 0);
    assert_eq!(count(&func, Opcode::Load), 0);
    assert_eq!(count(&func, Opcode::Store), 0);
    for n in 0..8 {
        assert_eq!(execute(&func, n), n + 1);
    }
}

/// 逐字节缓冲的对齐默认是 i8 的自然对齐（1 字节）：更宽的访问不能提升。
#[test]
fn byte_counted_slot_without_wide_alignment_stays_in_memory() {
    let (mut b, input) = builder();
    let slot = b.alloca(TypeId::I8, 8);
    b.store(input, slot);
    let loaded = b.load(slot, TypeId::I64);
    let one = b.constant(1i64);
    let sum = b.iadd(loaded, one);
    b.ret(&[sum]);
    let mut func = b.finish().unwrap();
    promote(&mut func);
    assert_eq!(count(&func, Opcode::Alloca), 1);
}

/// 同一缓冲被不同类型访问（i64 写、i32 读）时不是单一值，不能提升。
#[test]
fn byte_counted_slot_with_mixed_access_types_stays_in_memory() {
    let (mut b, input) = builder();
    let slot = b.alloca_aligned(TypeId::I8, 8, 8);
    b.store(input, slot);
    let low = b.load(slot, TypeId::I32);
    let one = b.constant(1i32);
    let sum = b.iadd(low, one);
    let wide = b.sextend(sum, TypeId::I64);
    b.ret(&[wide]);
    let mut func = b.finish().unwrap();
    promote(&mut func);
    assert_eq!(count(&func, Opcode::Alloca), 1);
}

/// 逐字节缓冲按常量偏移 GEP 访问多个同类型字段：拆成独立槽后各自提升为 SSA。
#[test]
fn byte_counted_slot_constant_offset_fields_are_split_and_promoted() {
    let (mut b, input) = builder();
    let slot = b.alloca_aligned(TypeId::I8, 16, 8);
    let zero = b.constant(0i64);
    let first = b.gep(slot, &[zero], TypeId::I8);
    b.store(input, first);
    let eight = b.constant(8i64);
    let second = b.gep(slot, &[eight], TypeId::I8);
    let one = b.constant(1i64);
    let plus = b.iadd(input, one);
    b.store(plus, second);
    let a = b.load(first, TypeId::I64);
    let c = b.load(second, TypeId::I64);
    let sum = b.iadd(a, c);
    b.ret(&[sum]);
    let mut func = b.finish().unwrap();
    promote(&mut func);
    assert_eq!(count(&func, Opcode::Alloca), 0);
    assert_eq!(count(&func, Opcode::Load), 0);
    assert_eq!(count(&func, Opcode::Store), 0);
    for n in 0..8 {
        assert_eq!(execute(&func, n), 2 * n + 1);
    }
}

/// 常量偏移字段区间重叠（i64 写、i32 读中间四字节）不是独立标量槽，不能拆。
#[test]
fn byte_counted_slot_overlapping_gep_fields_stay_in_memory() {
    let (mut b, input) = builder();
    let slot = b.alloca_aligned(TypeId::I8, 16, 8);
    let zero = b.constant(0i64);
    let wide = b.gep(slot, &[zero], TypeId::I8);
    b.store(input, wide);
    let four = b.constant(4i64);
    let mid = b.gep(slot, &[four], TypeId::I8);
    let low = b.load(mid, TypeId::I32);
    let one = b.constant(1i32);
    let sum = b.iadd(low, one);
    let wide_sum = b.sextend(sum, TypeId::I64);
    b.ret(&[wide_sum]);
    let mut func = b.finish().unwrap();
    promote(&mut func);
    assert_eq!(count(&func, Opcode::Alloca), 1);
}
