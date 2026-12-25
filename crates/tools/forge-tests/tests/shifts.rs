//! 三架构执行对照独立位索引参考；覆盖动态／常量计数，检查完整输出与尾哨兵。
#[cfg(target_arch = "x86_64")]
use code_forge::backend::x86;
use code_forge::backend::{CompileOptions, CompileSession, TargetMachine, arm64, riscv64};
use code_forge::ir::InstFlags;
use code_forge::prelude::*;
#[cfg(target_arch = "x86_64")]
use forge_tests::exec::executor::NativeExecutor;
use forge_tests::exec::executor::{Executor, QemuAarch64Executor, QemuRiscv64Executor};
#[path = "../../../backend/forge-codegen/tests/fixtures/shifts.rs"]
mod fixtures;

fn write(b: &mut FunctionBuilder, ptr: Value, bytes: &[u8], seed: Value) {
    for (i, &byte) in bytes.iter().enumerate() {
        let x = b.constant(i64::from(byte));
        let x = b.bxor(x, seed);
        let x = b.ireduce(x, TypeId::I8);
        let offset = b.const_int(i as i64, TypeId::PTR);
        let addr = b.iadd(ptr, offset);
        b.store(x, addr);
    }
}

fn build(bits: u32, count_bits: u32, op: Opcode, counts: &[Vec<u8>], constant: bool) -> Function {
    if !constant {
        return build_dynamic(bits, count_bits, op, counts);
    }
    let types = TypeContext::new();
    let ty = types.int_ty(bits);
    let nt = types.int_ty(count_bits);
    let mut b = FunctionBuilder::new(
        "shift_exec",
        types,
        FunctionSignature::new(&[(TypeId::I64, "seed")], &[TypeId::I64]),
    );
    let (_, p) = b.create_entry_block();
    let src = b.alloca(ty, 1);
    let count = b.alloca(nt, 1);
    let dst = b.alloca(TypeId::I8, bits.div_ceil(8) + 1);
    let mut difference = b.constant(0i64);
    for a in fixtures::inputs(bits) {
        for n in counts {
            write(&mut b, src, &a, p[0]);
            write(&mut b, count, n, p[0]);
            let raw = n.iter().rev().fold(0u128, |a, &v| (a << 8) | u128::from(v));
            let amount = b.const_int(raw as i128, nt);
            let offset = b.const_int(a.len() as i64, TypeId::PTR);
            let sentinel = b.iadd(dst, offset);
            let v = b.constant(0xa5u8);
            b.store(v, sentinel);
            let value = b.load(src, ty);
            let result = b.emit1(op, vec![value, amount], vec![], ty, InstFlags::NONE);
            b.store(result, dst);
            let mut expected = fixtures::expected(&a, n, bits, op);
            expected.push(0xa5);
            for (i, byte) in expected.into_iter().enumerate() {
                let offset = b.const_int(i as i64, TypeId::PTR);
                let addr = b.iadd(dst, offset);
                let actual = b.load(addr, TypeId::I8);
                let actual = b.uextend(actual, TypeId::I64);
                let expect = b.constant(i64::from(byte));
                let diff = b.bxor(actual, expect);
                difference = b.bor(difference, diff);
            }
        }
    }
    let zero = b.constant(0i64);
    let equal = b.icmp(IntCC::Eq, difference, zero);
    let result = b.uextend(equal, TypeId::I64);
    b.ret(&[result]);
    b.finish().unwrap()
}

/// 全部样本由运行时循环逐项计算。只生成一份动态移位，避免把同一宽旋转
/// 展开十六次后再让优化器处理巨型直线函数；输入与计数的覆盖没有减少。
fn build_dynamic(bits: u32, count_bits: u32, op: Opcode, counts: &[Vec<u8>]) -> Function {
    let types = TypeContext::new();
    let ty = types.int_ty(bits);
    let nt = types.int_ty(count_bits);
    let alignment = types
        .borrow()
        .alignment(ty)
        .max(types.borrow().alignment(nt)) as usize;
    let mut b = FunctionBuilder::new(
        "dynamic_shift_exec",
        types,
        FunctionSignature::new(&[(TypeId::I64, "seed")], &[TypeId::I64]),
    );
    let (entry, p) = b.create_entry_block();
    let inputs = fixtures::inputs(bits);
    let bytes = bits.div_ceil(8) as usize;
    let count_bytes = count_bits.div_ceil(8) as usize;
    // 样本字段各自保留自然对齐；紧密排列的 i3 + i32 会在 AArch64 裸机触发对齐异常。
    let count_offset = bytes.div_ceil(alignment) * alignment;
    let expected_offset = count_offset + count_bytes;
    let stride = (expected_offset + bytes).div_ceil(alignment) * alignment;
    let samples = inputs.len() * counts.len();
    let table = b.alloca_aligned(TypeId::I8, (stride * samples) as u64, alignment as u32);
    let dst = b.alloca(ty, 2);
    let zero_seed = b.constant(0i64);
    for (i, (a, n)) in inputs
        .iter()
        .flat_map(|a| counts.iter().map(move |n| (a, n)))
        .enumerate()
    {
        for (off, data, seed) in [
            (0, a.clone(), p[0]),
            (count_offset, n.clone(), p[0]),
            (
                expected_offset,
                fixtures::expected(a, n, bits, op),
                zero_seed,
            ),
        ] {
            let offset = b.const_int((i * stride + off) as i64, TypeId::PTR);
            let ptr = b.iadd(table, offset);
            write(&mut b, ptr, &data, seed);
        }
    }
    let (body, state) =
        b.create_block_with_params(&[(TypeId::I64, "index"), (TypeId::I64, "difference")]);
    let exit = b.create_block();
    b.switch_to_block(entry);
    let zero = b.constant(0i64);
    b.jump(body, &[zero, zero]);
    b.switch_to_block(body);
    let step = b.constant(stride as i64);
    let offset = b.imul(state[0], step);
    let offset = b.inttoptr(offset, TypeId::PTR);
    let record = b.iadd(table, offset);
    let offset = b.const_int(count_offset as i64, TypeId::PTR);
    let count_ptr = b.iadd(record, offset);
    let value = b.load(record, ty);
    let amount = b.load(count_ptr, nt);
    let result = b.emit1(op, vec![value, amount], vec![], ty, InstFlags::NONE);
    let offset = b.const_int(bytes as i64, TypeId::PTR);
    let sentinel = b.iadd(dst, offset);
    let marker = b.constant(0xa5u8);
    b.store(marker, sentinel);
    b.store(result, dst);
    let mut difference = state[1];
    for i in 0..=bytes {
        let offset = b.const_int(i as i64, TypeId::PTR);
        let ptr = b.iadd(dst, offset);
        let actual = b.load(ptr, TypeId::I8);
        let expected = if i == bytes {
            marker
        } else {
            let offset = b.const_int((expected_offset + i) as i64, TypeId::PTR);
            let ptr = b.iadd(record, offset);
            b.load(ptr, TypeId::I8)
        };
        let diff = b.bxor(actual, expected);
        let diff = b.uextend(diff, TypeId::I64);
        difference = b.bor(difference, diff);
    }
    let one = b.constant(1i64);
    let next = b.iadd(state[0], one);
    let limit = b.constant(samples as i64);
    let done = b.icmp(IntCC::Eq, next, limit);
    b.branch(done, exit, &[], body, &[next, difference]);
    b.switch_to_block(exit);
    let equal = b.icmp(IntCC::Eq, difference, zero);
    let result = b.uextend(equal, TypeId::I64);
    b.ret(&[result]);
    b.finish().unwrap()
}

fn run<M: TargetMachine>(machine: impl Fn() -> M, executor: &dyn Executor) {
    for options in [
        CompileOptions::off(),
        CompileOptions::speed(OptimizationLevel::O2),
    ] {
        let session = CompileSession::new(machine()).with_options(options.clone());
        // 无参数常量函数也必须进入合法化；O2 的常量折叠须与 O0 运行结果一致。
        for op in fixtures::OPS {
            for amount in [0, 63, 64, 65, 127] {
                let mut b = FunctionBuilder::new(
                    "constant_shift",
                    TypeContext::new(),
                    FunctionSignature::new(&[], &[TypeId::I64]),
                );
                b.create_entry_block();
                let a = b.constant(i64::MIN);
                let n = b.constant(amount as i64);
                let x = b.emit1(op, vec![a, n], vec![], TypeId::I64, InstFlags::NONE);
                let expected = fixtures::expected(
                    &(i64::MIN as u64).to_le_bytes(),
                    &(amount as u64).to_le_bytes(),
                    64,
                    op,
                );
                let expected = b.constant(u64::from_le_bytes(expected.try_into().unwrap()) as i64);
                let equal = b.icmp(IntCC::Eq, x, expected);
                let out = b.uextend(equal, TypeId::I64);
                b.ret(&[out]);
                let compiled = session.compile(&b.finish().unwrap()).unwrap();
                assert_eq!(
                    executor.exec(&compiled, &[]).unwrap(),
                    1,
                    "{} {op:?} n={amount} {:?}",
                    executor.name(),
                    options.opt_level()
                );
            }
        }
        for (bits, count_bits) in [
            (1, 8),
            (3, 32),
            (7, 8),
            (8, 32),
            (16, 8),
            (24, 128),
            (31, 32),
            (32, 8),
            (48, 32),
            (63, 128),
            (64, 32),
            (65, 8),
            (127, 32),
            (128, 32),
            (129, 128),
            (257, 129),
        ] {
            eprintln!(
                "{} shifts i{bits} count=i{count_bits} {:?}",
                executor.name(),
                options.opt_level()
            );
            for op in fixtures::OPS {
                for constant in [false, true] {
                    if constant && count_bits > 128 {
                        continue;
                    }
                    for (group, counts) in fixtures::amounts(bits, count_bits).chunks(4).enumerate()
                    {
                        let context = format!(
                            "{} i{bits} count=i{count_bits} {op:?} constant={constant} group={group} {:?}",
                            executor.name(),
                            options.opt_level()
                        );
                        let compiled = session
                            .compile(&build(bits, count_bits, op, counts, constant))
                            .unwrap_or_else(|e| panic!("{context}: {e}"));
                        assert_eq!(executor.exec(&compiled, &[0]).unwrap(), 1, "{context}");
                    }
                }
            }
        }
    }
}
#[test]
#[cfg(target_arch = "x86_64")]
fn native_shifts() {
    run(x86::TargetMachine::new, &NativeExecutor);
}
#[test]
fn aarch64_shifts() {
    run(arm64::TargetMachine::new, &QemuAarch64Executor);
}
#[test]
fn riscv64_shifts() {
    run(riscv64::TargetMachine::new, &QemuRiscv64Executor);
}
