//! 除法全管线：O0/O2、运行时样本、完整结果字节、对象尾哨兵及三种发行 ISA。
#[cfg(target_arch = "x86_64")]
use code_forge::backend::x86;
use code_forge::backend::{CompileOptions, CompileSession, TargetMachine, arm64, riscv64};
use code_forge::ir::InstFlags;
use code_forge::prelude::*;
#[cfg(target_arch = "x86_64")]
use forge_tests::exec::executor::NativeExecutor;
use forge_tests::exec::executor::{Executor, QemuAarch64Executor, QemuRiscv64Executor};
#[path = "../../../backend/forge-codegen/tests/fixtures/integer_division.rs"]
mod fixtures;

fn address(b: &mut FunctionBuilder, base: Value, offset: usize) -> Value {
    let offset = b.const_int(offset as i64, TypeId::PTR);
    b.iadd(base, offset)
}

fn build(bits: u32, op: Opcode) -> Function {
    let types = TypeContext::new();
    let ty = types.int_ty(bits);
    let alignment = types.borrow().alignment(ty) as usize;
    let mut b = FunctionBuilder::new(
        "divide_exec",
        types,
        FunctionSignature::new(&[(TypeId::I64, "seed")], &[TypeId::I64]),
    );
    let (entry, p) = b.create_entry_block();
    let cases = fixtures::inputs(bits);
    let bytes = bits.div_ceil(8) as usize;
    let rhs_offset = bytes.div_ceil(alignment) * alignment;
    let expected_offset = rhs_offset + bytes;
    let stride = (expected_offset + bytes).div_ceil(alignment) * alignment;
    let table = b.alloca_aligned(TypeId::I8, (stride * cases.len()) as u64, alignment as u32);
    let dst = b.alloca(ty, 2);
    for (i, (a, rhs)) in cases.iter().enumerate() {
        let expected = fixtures::expected(a, rhs, bits, op);
        for (offset, data, dynamic) in [
            (0, a, true),
            (rhs_offset, rhs, true),
            (expected_offset, &expected, false),
        ] {
            for (j, &byte) in data.iter().enumerate() {
                let value = b.constant(i64::from(byte));
                // 执行器传入 0，但编译器不知道；O2 必须执行实际除法。
                let value = if dynamic { b.bxor(value, p[0]) } else { value };
                let value = b.ireduce(value, TypeId::I8);
                let ptr = address(&mut b, table, i * stride + offset + j);
                b.store(value, ptr);
            }
        }
    }
    let (body, state) =
        b.create_block_with_params(&[(TypeId::I64, "index"), (TypeId::I64, "diff")]);
    let exit = b.create_block();
    b.switch_to_block(entry);
    let zero = b.constant(0i64);
    b.jump(body, &[zero, zero]);
    b.switch_to_block(body);
    let stride_value = b.constant(stride as i64);
    let offset = b.imul(state[0], stride_value);
    let offset = b.inttoptr(offset, TypeId::PTR);
    let record = b.iadd(table, offset);
    let rhs_ptr = address(&mut b, record, rhs_offset);
    let a = b.load(record, ty);
    let rhs = b.load(rhs_ptr, ty);
    let result = b.emit1(op, vec![a, rhs], vec![], ty, InstFlags::NONE);
    let sentinel = address(&mut b, dst, bytes);
    let marker = b.constant(0xa5u8);
    b.store(marker, sentinel);
    b.store(result, dst);
    let mut diff = state[1];
    for i in 0..=bytes {
        let ptr = address(&mut b, dst, i);
        let actual = b.load(ptr, TypeId::I8);
        let expected = if i == bytes {
            marker
        } else {
            let ptr = address(&mut b, record, expected_offset + i);
            b.load(ptr, TypeId::I8)
        };
        let delta = b.bxor(actual, expected);
        let delta = b.uextend(delta, TypeId::I64);
        diff = b.bor(diff, delta);
    }
    let one = b.constant(1i64);
    let next = b.iadd(state[0], one);
    let limit = b.constant(cases.len() as i64);
    let done = b.icmp(IntCC::Eq, next, limit);
    b.branch(done, exit, &[], body, &[next, diff]);
    b.switch_to_block(exit);
    let equal = b.icmp(IntCC::Eq, diff, zero);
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
        for op in fixtures::OPS {
            // 无参数函数验证准入，同时覆盖 O2 常量求值的符号／除零／溢出契约。
            for (a, rhs) in [(0i64, 0i64), (-1, 3), (i64::MIN, -1), (i64::MIN, 0)] {
                let mut b = FunctionBuilder::new(
                    "constant_division",
                    TypeContext::new(),
                    FunctionSignature::new(&[], &[TypeId::I64]),
                );
                b.create_entry_block();
                let x = b.constant(a);
                let y = b.constant(rhs);
                let value = b.emit1(op, vec![x, y], vec![], TypeId::I64, InstFlags::NONE);
                let expected = fixtures::expected(&a.to_le_bytes(), &rhs.to_le_bytes(), 64, op);
                let expected = b.constant(i64::from_le_bytes(expected.try_into().unwrap()));
                let equal = b.icmp(IntCC::Eq, value, expected);
                let result = b.uextend(equal, TypeId::I64);
                b.ret(&[result]);
                let compiled = session.compile(&b.finish().unwrap()).unwrap();
                assert_eq!(
                    executor.exec(&compiled, &[]).unwrap(),
                    1,
                    "{} constant {op:?} {a}/{rhs} {:?}",
                    executor.name(),
                    options.opt_level()
                );
            }
            for bits in [1, 3, 8, 16, 32, 64, 65, 128, 129, 257] {
                let f = build(bits, op);
                let compiled = session
                    .compile(&f)
                    .unwrap_or_else(|e| panic!("i{bits} {op:?}: {e}"));
                assert_eq!(
                    executor.exec(&compiled, &[0]).unwrap(),
                    1,
                    "{} i{bits} {op:?} {:?}",
                    executor.name(),
                    options.opt_level()
                );
            }
        }
    }
}

#[test]
#[cfg(target_arch = "x86_64")]
fn x86_division() {
    run(x86::TargetMachine::new, &NativeExecutor);
}
#[test]
fn arm64_division() {
    assert!(forge_tests::exec::qemu_aarch64::qemu_aarch64_path().is_some());
    run(arm64::TargetMachine::new, &QemuAarch64Executor);
}
#[test]
fn riscv64_division() {
    assert!(forge_tests::exec::qemu::qemu_riscv64_path().is_some());
    run(riscv64::TargetMachine::new, &QemuRiscv64Executor);
}
