//! 完整编译管线的转换验收：运行时输入，逐字节独立期望，两个方向分别验证。
//! 三个发行 ISA 均为 64 位；窄指针/窄计算肢和大端由 wide_split 模型覆盖。
#[cfg(target_arch = "x86_64")]
use code_forge::backend::x86;
use code_forge::backend::{CompileOptions, CompileSession, TargetMachine, arm64, riscv64};
use code_forge::prelude::*;
#[cfg(target_arch = "x86_64")]
use forge_tests::exec::executor::NativeExecutor;
use forge_tests::exec::executor::{Executor, QemuAarch64Executor, QemuRiscv64Executor};
use forge_tests::exec::qemu::qemu_riscv64_path;
use forge_tests::exec::qemu_aarch64::qemu_aarch64_path;

const SEED: u64 = 0xd7a3_59e1_8bc5_2f69;

fn address(b: &mut FunctionBuilder, base: Value, offset: u32) -> Value {
    let offset = b.const_int(i64::from(offset), TypeId::PTR);
    b.iadd(base, offset)
}

fn input_bytes(bits: u32, negative: bool) -> Vec<u8> {
    let mut bytes: Vec<_> = (0..bits.div_ceil(8))
        .map(|i| (SEED >> ((i % 8) * 8)) as u8 ^ (i * 37) as u8)
        .collect();
    let top = (bits - 1) % 8;
    let last = bytes.last_mut().unwrap();
    *last &= ((1u16 << top) - 1) as u8;
    if negative {
        *last |= 1 << top;
    }
    bytes
}

fn build(from: u32, to: u32, op: Opcode, negative: bool) -> Function {
    let types = TypeContext::new();
    let src_ty = if op == Opcode::Ptrtoint {
        TypeId::PTR
    } else {
        types.int_ty(from)
    };
    let dst_ty = if op == Opcode::Inttoptr {
        TypeId::PTR
    } else {
        types.int_ty(to)
    };
    let mut b = FunctionBuilder::new(
        "convert",
        types,
        FunctionSignature::new(&[(TypeId::I64, "seed")], &[TypeId::I64]),
    );
    let (_, params) = b.create_entry_block();
    let src = b.alloca(src_ty, 1);
    let count = from.div_ceil(8);
    for i in 0..count {
        // 源位图由执行时参数产生；O2 不能将被测转换整体折叠成常量。
        let shift = b.constant(i64::from((i % 8) * 8));
        let value = b.ushr(params[0], shift);
        let xor = b.constant(i64::from((i * 37) as u8));
        let mut value = b.bxor(value, xor);
        if i == count - 1 {
            let top = (from - 1) % 8;
            let mask = b.constant((1i64 << top) - 1);
            value = b.band(value, mask);
            if negative {
                let sign = b.constant(1i64 << top);
                value = b.bor(value, sign);
            }
        }
        let byte = b.ireduce(value, TypeId::I8);
        let at = address(&mut b, src, i);
        b.store(byte, at);
    }
    let source = b.load(src, src_ty);
    let value = match op {
        Opcode::Inttoptr => b.inttoptr(source, dst_ty),
        Opcode::Ptrtoint => b.ptrtoint(source, dst_ty),
        Opcode::Ireduce => b.ireduce(source, dst_ty),
        Opcode::Uextend => b.uextend(source, dst_ty),
        Opcode::Sextend => b.sextend(source, dst_ty),
        _ => unreachable!(),
    };
    let size = to.div_ceil(8);
    // 后缀放哨兵，确保短顶肢没有把对象访问扩大到完整机器字。
    let dst = b.alloca(TypeId::I8, size + 8);
    for i in 0..size + 8 {
        let at = address(&mut b, dst, i);
        let poison = b.const_int(0xcc, TypeId::I8);
        b.store(poison, at);
    }
    b.store(value, dst);

    // 期望只操作宿主字节数组，不使用待测整数转换或指针往返。
    let mut expected = input_bytes(from, negative);
    let signed = op == Opcode::Sextend && negative;
    if signed && !from.is_multiple_of(8) {
        *expected.last_mut().unwrap() |= u8::MAX << (from % 8);
    }
    expected.resize(size as usize, if signed { 0xff } else { 0 });
    if !to.is_multiple_of(8) {
        *expected.last_mut().unwrap() &= ((1u16 << (to % 8)) - 1) as u8;
    }
    expected.extend([0xcc; 8]);
    let mut difference = b.constant(0i64);
    for (i, expected) in expected.into_iter().enumerate() {
        let at = address(&mut b, dst, i as u32);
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
    let mut cases = Vec::new();
    for bits in [1, 8, 16, 32, 63, 64, 65, 127, 128, 129, 191] {
        cases.push((bits, 64, Opcode::Inttoptr));
        cases.push((64, bits, Opcode::Ptrtoint));
    }
    for (from, to) in [(65, 127), (65, 191), (127, 129), (128, 191)] {
        cases.push((from, to, Opcode::Uextend));
        cases.push((from, to, Opcode::Sextend));
        cases.push((to, from, Opcode::Ireduce));
    }
    // 同一套 ISA 转换也承担非原生窄整数；符号位不能固定在 bit7/15/31。
    for (from, to) in [(1, 8), (3, 16), (7, 32), (9, 63), (31, 64), (33, 64)] {
        cases.push((from, to, Opcode::Uextend));
        cases.push((from, to, Opcode::Sextend));
        cases.push((to, from, Opcode::Ireduce));
    }
    for options in [
        CompileOptions::off(),
        CompileOptions::speed(OptimizationLevel::O2),
    ] {
        let session = CompileSession::new(machine()).with_options(options.clone());
        for (from, to, op) in &cases {
            for negative in [false, true] {
                let f = build(*from, *to, *op, negative);
                let context = format!(
                    "{} {op:?} i{from}->i{to}, negative={negative}, {options:?}",
                    executor.name()
                );
                let compiled = session
                    .compile(&f)
                    .unwrap_or_else(|e| panic!("{context}: {e}"));
                // 虚构指针仅作为位模式存入私有槽，从不解引用。
                assert_eq!(executor.exec(&compiled, &[SEED]).unwrap(), 1, "{context}");
            }
        }
    }
}

#[test]
#[cfg(target_arch = "x86_64")]
fn native_conversions() {
    run(x86::TargetMachine::new, &NativeExecutor);
}

#[test]
fn aarch64_conversions() {
    qemu_aarch64_path().expect("转换执行验收需要 qemu-system-aarch64");
    run(arm64::TargetMachine::new, &QemuAarch64Executor);
}

#[test]
fn riscv64_conversions() {
    qemu_riscv64_path().expect("转换执行验收需要 qemu-system-riscv64");
    run(riscv64::TargetMachine::new, &QemuRiscv64Executor);
}
