//! 常量链经原生／客体实际执行，分别验证三个独立 pass 和完整 O2 管线。
//! 普通加乘保留逐条舍入边界，不能因传播高精度中间值意外变成融合运算。
use code_forge::backend::{self, CompileOptions, CompileSession, TargetMachine};
use code_forge::ir::{Big, FloatFormat, InstFlags, Verifier};
use code_forge::prelude::*;
use forge_test_model::{CaseResult, MatrixReport, Outcome};
use forge_tests::exec::executor::{Executor, QemuAarch64Executor, QemuRiscv64Executor};

fn build(ty: TypeId, op: Opcode) -> (Function, u64) {
    let (fmt, delta, power) = if ty == TypeId::F32 {
        (FloatFormat::F32, 2f64.powi(-26), 13)
    } else {
        (FloatFormat::F64, 2f64.powi(-55), 27)
    };
    let mut b = FunctionBuilder::new(
        "float_chain",
        TypeContext::new(),
        FunctionSignature::new(&[], &[TypeId::I64]),
    );
    b.create_entry_block();
    let constant = |b: &mut FunctionBuilder, x| {
        b.const_float(Big::from_f64(x).unwrap().to_float_bits(fmt).unwrap(), ty)
    };
    let (value, expected) = if op == Opcode::Fmul {
        let a = constant(&mut b, 1.0 + 2f64.powi(-power));
        let c = constant(&mut b, 1.0 - 2f64.powi(-power));
        let d = constant(&mut b, -1.0);
        let product = b.fmul(a, c);
        (b.fadd(product, d), 0.0)
    } else {
        let (a, c, expected) = match op {
            Opcode::Fround => (0.5, delta, 0.0),
            Opcode::Ffloor => (1.0, -delta, 1.0),
            Opcode::Fceil => (1.0, delta, 1.0),
            Opcode::Ftrunc => (-1.0, delta, -1.0),
            _ => unreachable!(),
        };
        let a = constant(&mut b, a);
        let c = constant(&mut b, c);
        let sum = b.fadd(a, c);
        (
            b.emit1(op, vec![sum], vec![], ty, InstFlags::NONE),
            expected,
        )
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
    (
        b.finish().unwrap(),
        Big::from_f64(expected).unwrap().to_float_bits(fmt).unwrap() as u64,
    )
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
            for op in [
                Opcode::Fround,
                Opcode::Ffloor,
                Opcode::Fceil,
                Opcode::Ftrunc,
                Opcode::Fmul,
            ] {
                cases.push(CaseResult::observe(
                    format!("{level}/{ty:?}/{op:?}"),
                    || {
                        let (mut f, expected) = build(ty, op);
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
                            expected,
                            "{name}/{level}/{ty:?}/{op:?}"
                        );
                        Outcome::Executed
                    },
                ));
            }
        }
    }
    let report = MatrixReport::new(name, cases).unwrap();
    eprintln!("{}", report.event_line().unwrap());
    assert_eq!(report.counts().executed, 50, "{report:?}");
    assert_eq!(report.counts().failed, 0, "{report:?}");
}

#[cfg(all(windows, target_arch = "x86_64"))]
#[test]
fn float_propagation_native() {
    run(
        "float_propagation_native",
        backend::x86::TargetMachine::new,
        &forge_tests::exec::executor::NativeExecutor,
    );
}
#[test]
fn float_propagation_guest_arm64() {
    run(
        "float_propagation_guest_arm64",
        backend::arm64::TargetMachine::new,
        &QemuAarch64Executor,
    );
}
#[test]
fn float_propagation_guest_riscv64() {
    run(
        "float_propagation_guest_riscv64",
        backend::riscv64::TargetMachine::new,
        &QemuRiscv64Executor,
    );
}
