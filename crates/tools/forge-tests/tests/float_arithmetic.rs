//! 相同常量运算分别经过关闭优化、三个传播 pass 和 O2 后实际执行。
//! 宿主算术提供独立期望，重点覆盖精确乘积位于舍入中点附近的情形。
use code_forge::backend::{self, CompileOptions, CompileSession, TargetMachine};
use code_forge::ir::{InstFlags, Verifier};
use code_forge::prelude::*;
use forge_test_model::{CaseResult, MatrixReport, Outcome};
use forge_tests::exec::executor::{Executor, QemuAarch64Executor, QemuRiscv64Executor};

fn inputs(ty: TypeId) -> Vec<(Opcode, [u64; 2])> {
    let fmt = ty.try_float_format().unwrap();
    let bias = (1u64 << (fmt.exp_bits - 1)) - 1;
    let one = bias << fmt.sig_bits;
    let two = (bias + 1) << fmt.sig_bits;
    let half = (bias - 1) << fmt.sig_bits;
    let sign = 1u64 << (fmt.total_bits() - 1);
    let one_half = one + (1 << (fmt.sig_bits - 1));
    let mut cases = Vec::new();
    for sa in [0, sign] {
        for sb in [0, sign] {
            cases.push((Opcode::Fmul, [(one + 1) | sa, (one_half + 1) | sb]));
        }
    }
    cases.extend([
        (Opcode::Fmul, [((2 * bias + 1) << fmt.sig_bits) - 1, two]),
        (Opcode::Fmul, [1 << fmt.sig_bits, half]),
        (Opcode::Fmul, [1, half]),
        (Opcode::Fmul, [sign, two]),
        (Opcode::Fadd, [sign, sign]),
        (Opcode::Fadd, [1, sign]),
        (Opcode::Fsub, [sign, 0]),
        (Opcode::Fsub, [one, one]),
    ]);
    // 直接返回常量位图，隔离浮点算术。低字的 ADDI 符号扩展和跨字进位
    // 都不能修改高字；NaN 载荷也应原样装载，不经过任何浮点运算。
    if ty == TypeId::F32 {
        for bits in [
            0,
            0x7ff,
            0x800,
            0x7fff_f7ff,
            0x7fff_f800,
            0x8000_0000,
            0xffff_f7ff,
            0xffff_f800,
            0xffff_ffff,
            0x7f80_0000,
            0x7fc1_2345,
            0x8000_0001,
        ] {
            cases.push((Opcode::Fconst, [bits, 0]));
        }
    } else {
        for high in [
            0u64,
            0x3ff0_0000,
            0x7fef_ffff,
            0x8000_0000,
            0xbff0_0000,
            0x7ff8_1234,
        ] {
            for low in [
                0,
                0x7ff,
                0x800,
                0x7fff_f7ff,
                0x7fff_f800,
                0x8000_0000,
                0xffff_f7ff,
                0xffff_f800,
                0xffff_ffff,
            ] {
                cases.push((Opcode::Fconst, [(high << 32) | low, 0]));
            }
        }
    }
    cases
}

fn build(ty: TypeId, op: Opcode, bits: [u64; 2]) -> Function {
    let mut b = FunctionBuilder::new(
        "float_arithmetic",
        TypeContext::new(),
        FunctionSignature::new(&[], &[TypeId::I64]),
    );
    b.create_entry_block();
    let values = bits.map(|bits| b.const_float(bits, ty));
    let value = if op == Opcode::Fconst {
        values[0]
    } else {
        b.emit1(op, values.to_vec(), vec![], ty, InstFlags::NONE)
    };
    let slot = b.alloca(ty, 1);
    b.store(value, slot);
    let raw = b.load(
        slot,
        if ty == TypeId::F32 {
            TypeId::I32
        } else {
            TypeId::I64
        },
    );
    let raw = if ty == TypeId::F32 {
        b.uextend(raw, TypeId::I64)
    } else {
        raw
    };
    b.ret(&[raw]);
    b.finish().unwrap()
}

fn expected(ty: TypeId, op: Opcode, bits: [u64; 2]) -> u64 {
    if op == Opcode::Fconst {
        return bits[0];
    }
    if ty == TypeId::F32 {
        let [a, b] = bits.map(|bits| f32::from_bits(bits as u32));
        u64::from(
            match op {
                Opcode::Fadd => a + b,
                Opcode::Fsub => a - b,
                Opcode::Fmul => a * b,
                _ => unreachable!(),
            }
            .to_bits(),
        )
    } else {
        let [a, b] = bits.map(f64::from_bits);
        match op {
            Opcode::Fadd => a + b,
            Opcode::Fsub => a - b,
            Opcode::Fmul => a * b,
            _ => unreachable!(),
        }
        .to_bits()
    }
}

fn run<M: TargetMachine>(name: &str, machine: fn() -> M, executor: &dyn Executor) {
    let mut cases = Vec::new();
    for level in ["off", "const-fold", "sccp", "aegraph", "O2"] {
        let session = CompileSession::new(machine()).with_options(if level == "O2" {
            CompileOptions::speed(OptimizationLevel::O2)
        } else {
            CompileOptions::off()
        });
        for ty in [TypeId::F32, TypeId::F64] {
            for (i, (op, bits)) in inputs(ty).into_iter().enumerate() {
                if op == Opcode::Fconst && !matches!(level, "off" | "O2") {
                    continue;
                }
                cases.push(CaseResult::observe(
                    format!("{level}/{ty:?}/{op:?}/{i}"),
                    || {
                        let mut f = build(ty, op, bits);
                        match level {
                            "const-fold" => {
                                code_forge::optimize::scalar::const_fold::fold_function(&mut f)
                                    .unwrap();
                            }
                            "sccp" => {
                                code_forge::optimize::scalar::sccp::sccp(&mut f).unwrap();
                            }
                            "aegraph" => {
                                code_forge::optimize::advanced::aegraph::run_aegraph(&mut f)
                                    .unwrap();
                            }
                            _ => {}
                        }
                        Verifier::with_ctx(f.types.clone()).verify(&f).unwrap();
                        let compiled = session.compile(&f).unwrap();
                        assert_eq!(
                            executor.exec(&compiled, &[]).unwrap(),
                            expected(ty, op, bits),
                            "{name}/{level}/{ty:?}/{op:?}/{bits:x?}"
                        );
                        Outcome::Executed
                    },
                ));
            }
        }
    }
    let report = MatrixReport::new(name, cases).unwrap();
    eprintln!("{}", report.event_line().unwrap());
    assert_eq!(report.counts().failed, 0, "{report:?}");
    assert_eq!(report.counts().executed, 252, "{report:?}");
}

#[cfg(all(windows, target_arch = "x86_64"))]
#[test]
fn float_arithmetic_native() {
    run(
        "float_arithmetic_native",
        backend::x86::TargetMachine::new,
        &forge_tests::exec::executor::NativeExecutor,
    );
}

#[test]
fn float_arithmetic_guest_arm64() {
    run(
        "float_arithmetic_guest_arm64",
        backend::arm64::TargetMachine::new,
        &QemuAarch64Executor,
    );
}

#[test]
fn float_arithmetic_guest_riscv64() {
    run(
        "float_arithmetic_guest_riscv64",
        backend::riscv64::TargetMachine::new,
        &QemuRiscv64Executor,
    );
}
