//! 全管线比较验收：运行时输入、独立字节序 oracle、全部十种条件及 O0/O2。
//! 发行目标均为 64 位；8/16/32 位计算肢和大小端另由比较模型验证。
#[cfg(target_arch = "x86_64")]
use code_forge::backend::x86;
use code_forge::backend::{CompileOptions, CompileSession, TargetMachine, arm64, riscv64};
use code_forge::prelude::*;
#[cfg(target_arch = "x86_64")]
use forge_tests::exec::executor::NativeExecutor;
use forge_tests::exec::executor::{Executor, QemuAarch64Executor, QemuRiscv64Executor};
use forge_tests::exec::qemu::qemu_riscv64_path;
use forge_tests::exec::qemu_aarch64::qemu_aarch64_path;
#[path = "../../../backend/forge-codegen/tests/fixtures/integer_comparison.rs"]
mod fixtures;

fn build(bits: u32, cases: &[(Vec<u8>, Vec<u8>)], conditions: &[IntCC]) -> Function {
    let types = TypeContext::new();
    let ty = types.int_ty(bits);
    let mut b = FunctionBuilder::new(
        "compare",
        types,
        FunctionSignature::new(&[(TypeId::I64, "seed")], &[TypeId::I64]),
    );
    let (_, p) = b.create_entry_block();
    let src = [b.alloca(ty, 1), b.alloca(ty, 1)];
    let mut difference = b.constant(0i64);
    for (a, c) in cases {
        let mut values = Vec::new();
        for (src, bytes) in src.into_iter().zip([a, c]) {
            for (i, &byte) in bytes.iter().enumerate() {
                // seed 由执行器提供 0；O2 看不到具体实参，不能折叠比较本身。
                let value = b.constant(i64::from(byte));
                let value = b.bxor(value, p[0]);
                let value = b.ireduce(value, TypeId::I8);
                let offset = b.const_int(i as i64, TypeId::PTR);
                let addr = b.iadd(src, offset);
                b.store(value, addr);
            }
            values.push(b.load(src, ty));
        }
        let mut comparisons = vec![(values[0], values[1])];
        if bits <= 64 {
            // 同一位图来自 load 或常量时，高于源位宽的寄存器位可能不同。
            // 每对比较仍至少包含一个运行时值，避免 O2 只验证常量折叠。
            let constant = |builder: &mut FunctionBuilder, bytes: &[u8]| {
                let mut raw = [0; 8];
                raw[..bytes.len()].copy_from_slice(bytes);
                builder.const_int(u64::from_le_bytes(raw) as i64, ty)
            };
            comparisons.push((values[0], constant(&mut b, c)));
            comparisons.push((constant(&mut b, a), values[1]));
        }
        for (lhs, rhs) in comparisons {
            for &cc in conditions {
                let result = b.icmp(cc, lhs, rhs);
                let result = b.uextend(result, TypeId::I64);
                let expected = b.constant(i64::from(fixtures::expected(a, c, bits, cc)));
                let diff = b.bxor(result, expected);
                difference = b.bor(difference, diff);
            }
        }
    }
    // QEMU 通过进程退出状态传结果，只保证低位；先压成 0/1，不能直接返回条件位图。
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
        let mut b = FunctionBuilder::new(
            "no_args",
            TypeContext::new(),
            FunctionSignature::new(&[], &[TypeId::I64]),
        );
        b.create_entry_block();
        let negative = b.const_int(1, TypeId::BOOL);
        let zero = b.const_int(0, TypeId::BOOL);
        let result = b.icmp(IntCC::Slt, negative, zero);
        let result = b.uextend(result, TypeId::I64);
        b.ret(&[result]);
        assert_eq!(
            executor
                .exec(&session.compile(&b.finish().unwrap()).unwrap(), &[])
                .unwrap(),
            1,
            "{} 无参数 i1 比较 {:?}",
            executor.name(),
            options.opt_level()
        );
        for bits in [
            1, 3, 7, 8, 9, 15, 16, 17, 31, 32, 33, 63, 64, 65, 127, 128, 129, 191, 257,
        ] {
            // 每组独立函数，失败报告保留源位宽和输入索引，不靠一个总布尔值猜失败位置。
            for (group, cases) in fixtures::cases(bits).chunks(8).enumerate() {
                let context = format!(
                    "{} i{bits} group={group} {:?}",
                    executor.name(),
                    options.opt_level()
                );
                let compiled = session
                    .compile(&build(bits, cases, &fixtures::CONDITIONS))
                    .unwrap_or_else(|e| panic!("{context}: {e}"));
                let passed = executor.exec(&compiled, &[0]).unwrap();
                if passed != 1 {
                    // 失败时独立重跑每对输入和条件；退出码仍只携带布尔值。
                    for pair in cases {
                        for cc in fixtures::CONDITIONS {
                            let single = session
                                .compile(&build(bits, std::slice::from_ref(pair), &[cc]))
                                .unwrap();
                            assert_eq!(
                                executor.exec(&single, &[0]).unwrap(),
                                1,
                                "{context} inputs={pair:x?}, condition={cc:?}"
                            );
                        }
                    }
                    panic!("{context}: grouped comparison returned {passed:#x}");
                }
            }
        }
    }
}

#[test]
#[cfg(target_arch = "x86_64")]
fn native_integer_comparison() {
    run(x86::TargetMachine::new, &NativeExecutor);
}

#[test]
fn aarch64_integer_comparison() {
    qemu_aarch64_path().expect("比较验收需要 qemu-system-aarch64");
    run(arm64::TargetMachine::new, &QemuAarch64Executor);
}

#[test]
fn riscv64_integer_comparison() {
    qemu_riscv64_path().expect("比较验收需要 qemu-system-riscv64");
    run(riscv64::TargetMachine::new, &QemuRiscv64Executor);
}
