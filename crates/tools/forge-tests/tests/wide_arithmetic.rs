//! 宽整数算术的完整管线执行验收：运行时字节输入，核对全部结果及邻接哨兵。
//! 三份发行 ISA 为 64 位；8/16/32 位计算肢与大端由 wide_split 的独立位串模型覆盖。
#[cfg(target_arch = "x86_64")]
use code_forge::backend::x86;
use code_forge::backend::{CompileOptions, CompileSession, TargetMachine, arm64, riscv64};
use code_forge::ir::util::big::Big;
use code_forge::prelude::*;
#[cfg(target_arch = "x86_64")]
use forge_tests::exec::executor::NativeExecutor;
use forge_tests::exec::executor::{Executor, QemuAarch64Executor, QemuRiscv64Executor};
use forge_tests::exec::qemu::qemu_riscv64_path;
use forge_tests::exec::qemu_aarch64::qemu_aarch64_path;

fn address(b: &mut FunctionBuilder, base: Value, offset: usize) -> Value {
    let offset = b.const_int(offset as i64, TypeId::PTR);
    b.iadd(base, offset)
}

fn inputs(bits: u32, case: usize, seed: u8) -> (Vec<u8>, Vec<u8>) {
    let size = bits.div_ceil(8) as usize;
    let mut a = vec![0; size];
    let mut b = vec![0; size];
    b[0] = 1;
    match case {
        0 => a[..16].fill(0xff), // 加法连续穿过两个 64 位肢。
        1 => a[16] = 1,          // 减法连续借位。
        2 => {
            a.fill(0xff);
            b.fill(0xff);
        }
        3 => {
            for i in 0..size {
                a[i] = (i * 37 + 0x93) as u8;
                b[i] = (i * 73 + 0xe1) as u8;
            }
        }
        _ => unreachable!(),
    }
    for bytes in [&mut a, &mut b] {
        for byte in bytes.iter_mut() {
            *byte ^= seed;
        }
        if !bits.is_multiple_of(8) {
            *bytes.last_mut().unwrap() &= ((1u16 << (bits % 8)) - 1) as u8;
        }
    }
    (a, b)
}

/// 大整数参考仅用于宿主计算期望；被测 IR 从参数生成字节，不能常量折叠此算术。
fn expected(a: &[u8], b: &[u8], bits: u32, op: Opcode) -> Vec<u8> {
    let number = |bytes: &[u8]| {
        bytes.iter().rev().fold(Big::from_u64(0), |acc, byte| {
            (acc << 8usize) + Big::from_u64(u64::from(*byte))
        })
    };
    let a = number(a);
    let b = number(b);
    let result = match op {
        Opcode::Iadd => a + b,
        Opcode::Isub => a - b,
        Opcode::Imul => a * b,
        _ => unreachable!(),
    }
    .truncate_to_bits(bits);
    (0..bits.div_ceil(8))
        .map(|i| (result.clone() >> (i * 8) as usize).trunc_to_u64() as u8)
        .collect()
}

fn build(bits: u32, case: usize, seed: u8, op: Opcode) -> Function {
    let types = TypeContext::new();
    let ty = types.int_ty(bits);
    let mut b = FunctionBuilder::new(
        "arithmetic",
        types,
        FunctionSignature::new(&[(TypeId::I64, "seed")], &[TypeId::I64]),
    );
    let (_, p) = b.create_entry_block();
    let (a_bytes, b_bytes) = inputs(bits, case, 0);
    let mut values = Vec::new();
    for bytes in [&a_bytes, &b_bytes] {
        let src = b.alloca(ty, 1);
        for (i, byte) in bytes.iter().enumerate() {
            let value = b.constant(i64::from(*byte));
            let mut value = b.bxor(value, p[0]);
            if i == bytes.len() - 1 && !bits.is_multiple_of(8) {
                let mask = b.constant((1i64 << (bits % 8)) - 1);
                value = b.band(value, mask);
            }
            let value = b.ireduce(value, TypeId::I8);
            let at = address(&mut b, src, i);
            b.store(value, at);
        }
        values.push(b.load(src, ty));
    }
    let result = match op {
        Opcode::Iadd => b.iadd(values[0], values[1]),
        Opcode::Isub => b.isub(values[0], values[1]),
        Opcode::Imul => b.imul(values[0], values[1]),
        _ => unreachable!(),
    };
    let (a, c) = inputs(bits, case, seed);
    let mut expected = expected(&a, &c, bits, op);
    expected.extend([0xcc; 8]);
    let dst = b.alloca(TypeId::I8, expected.len() as u32);
    for i in 0..expected.len() {
        let at = address(&mut b, dst, i);
        let poison = b.const_int(0xcc, TypeId::I8);
        b.store(poison, at);
    }
    b.store(result, dst);
    let mut difference = b.constant(0i64);
    for (i, expected) in expected.into_iter().enumerate() {
        let at = address(&mut b, dst, i);
        let byte = b.load(at, TypeId::I8);
        let byte = b.uextend(byte, TypeId::I64);
        let expected = b.constant(i64::from(expected));
        let diff = b.bxor(byte, expected);
        difference = b.bor(difference, diff);
    }
    let zero = b.constant(0i64);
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
        for bits in [129, 191, 192, 257] {
            for case in 0..4 {
                for op in [Opcode::Iadd, Opcode::Isub, Opcode::Imul] {
                    // 零 seed 保留精确进位边界，混合位图使用非零 seed。两者均为运行时参数。
                    let seed = if case == 3 { 0x5a } else { 0 };
                    let context =
                        format!("{} i{bits} {op:?} case={case} {options:?}", executor.name());
                    let compiled = session
                        .compile(&build(bits, case, seed, op))
                        .unwrap_or_else(|e| panic!("{context}: {e}"));
                    assert_eq!(
                        executor.exec(&compiled, &[u64::from(seed)]).unwrap(),
                        1,
                        "{context}"
                    );
                }
            }
        }
    }
}

#[test]
#[cfg(target_arch = "x86_64")]
fn native_wide_arithmetic() {
    run(x86::TargetMachine::new, &NativeExecutor);
}

#[test]
fn aarch64_wide_arithmetic() {
    qemu_aarch64_path().expect("算术执行验收需要 qemu-system-aarch64");
    run(arm64::TargetMachine::new, &QemuAarch64Executor);
}

#[test]
fn riscv64_wide_arithmetic() {
    qemu_riscv64_path().expect("算术执行验收需要 qemu-system-riscv64");
    run(riscv64::TargetMachine::new, &QemuRiscv64Executor);
}
