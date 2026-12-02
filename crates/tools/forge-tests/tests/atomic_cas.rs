//! 客体使用自己的对齐对象和运行时输入，逐字核对旧值、最终值及相邻哨兵。
use code_forge::backend::{self, CompileOptions, CompileSession};
use code_forge::prelude::*;
use forge_test_model::{CaseResult, MatrixReport, Outcome};
use forge_tests::exec::executor::{Executor, QemuRiscv64Executor};

fn at(b: &mut FunctionBuilder, base: Value, offset: i64) -> Value {
    let offset = b.const_int(offset, TypeId::PTR);
    b.iadd(base, offset)
}

fn build(bits: u32, operation: Option<AtomicRmwOp>, weak: bool) -> Function {
    let types = TypeContext::new();
    let ty = types.int_ty(bits);
    let mut b = FunctionBuilder::new(
        "atomic_object",
        types,
        FunctionSignature::new(
            &[
                (TypeId::I64, "initial"),
                (TypeId::I64, "expected"),
                (TypeId::I64, "replacement"),
                (TypeId::I64, "wanted_old"),
                (TypeId::I64, "wanted_cell"),
            ],
            &[TypeId::I64],
        ),
    );
    let (_, p) = b.create_entry_block();
    let object = b.alloca(TypeId::I64, 3);
    let cell = at(&mut b, object, 8);
    let tail = at(&mut b, object, 16);
    let guard = b.constant(0xa5a5_a5a5_a5a5_a5a5u64 as i64);
    for addr in [object, cell, tail] {
        b.store(guard, addr);
    }
    let initial = if bits == 64 {
        p[0]
    } else {
        b.ireduce(p[0], ty)
    };
    let expected = if bits == 64 {
        p[1]
    } else {
        b.ireduce(p[1], ty)
    };
    let replacement = if bits == 64 {
        p[2]
    } else {
        b.ireduce(p[2], ty)
    };
    b.store(initial, cell);
    let old = match operation {
        Some(op) => b.atomic_rmw(op, cell, replacement, Ordering::SequentiallyConsistent),
        None => b.cmpxchg(
            cell,
            expected,
            replacement,
            Ordering::Release,
            Ordering::Acquire,
            weak,
        ),
    };
    let old = if bits == 64 {
        old
    } else {
        b.uextend(old, TypeId::I64)
    };
    let mut difference = b.bxor(old, p[3]);
    for (addr, wanted) in [(object, guard), (cell, p[4]), (tail, guard)] {
        let actual = b.load(addr, TypeId::I64);
        let diff = b.bxor(actual, wanted);
        difference = b.bor(difference, diff);
    }
    let zero = b.constant(0i64);
    let correct = b.icmp(IntCC::Eq, difference, zero);
    let result = b.uextend(correct, TypeId::I64);
    b.ret(&[result]);
    b.finish().unwrap()
}

fn final_value(op: AtomicRmwOp, old: u64, input: u64, bits: u32) -> u64 {
    let mask = u64::MAX >> (64 - bits);
    let signed = |value: u64| {
        if bits == 32 {
            value as u32 as i32 as i64
        } else {
            value as i64
        }
    };
    (match op {
        AtomicRmwOp::Xchg => input,
        AtomicRmwOp::Add => old.wrapping_add(input),
        AtomicRmwOp::Sub => old.wrapping_sub(input),
        AtomicRmwOp::And => old & input,
        AtomicRmwOp::Nand => !(old & input),
        AtomicRmwOp::Or => old | input,
        AtomicRmwOp::Xor => old ^ input,
        AtomicRmwOp::Max => {
            if signed(old) > signed(input) {
                old
            } else {
                input
            }
        }
        AtomicRmwOp::Min => {
            if signed(old) < signed(input) {
                old
            } else {
                input
            }
        }
        AtomicRmwOp::Umax => old.max(input),
        AtomicRmwOp::Umin => old.min(input),
        _ => panic!("此矩阵只接受整数 RMW"),
    }) & mask
}

#[test]
fn riscv_atomic_cas_and_integer_rmw_execute_with_exact_object_boundaries() {
    use AtomicRmwOp::*;
    let mut results = Vec::new();
    for level in [OptimizationLevel::O0, OptimizationLevel::O2] {
        let session = CompileSession::new(backend::riscv64::TargetMachine::new()).with_options(
            CompileOptions::speed(level)
                .with_target_features(backend::TargetFeatures::from_names(["a"]).unwrap()),
        );
        for bits in [32, 64] {
            let old = if bits == 32 {
                0xf123_4567
            } else {
                0xf123_4567_89ab_cdef
            };
            let cell = |value: u64| {
                if bits == 32 {
                    0xa5a5_a5a5_0000_0000 | value
                } else {
                    value
                }
            };
            for weak in [false, true] {
                let compiled = session.compile(&build(bits, None, weak)).unwrap();
                for expected in [old, 3] {
                    results.push(CaseResult::observe(
                        format!("{level:?}/{bits}/cas/{weak}/{expected:x}"),
                        || {
                            let value = if expected == old { 0x7654 } else { old };
                            let actual = QemuRiscv64Executor
                                .exec(&compiled, &[old, expected, 0x7654, old, cell(value)])
                                .unwrap();
                            assert_eq!(actual, 1);
                            Outcome::Executed
                        },
                    ));
                }
            }
            for op in [Xchg, Add, Sub, And, Nand, Or, Xor, Max, Min, Umax, Umin] {
                let compiled = session.compile(&build(bits, Some(op), false)).unwrap();
                results.push(CaseResult::observe(
                    format!("{level:?}/{bits}/{op:?}"),
                    || {
                        let input = 0x7654;
                        let expected = final_value(op, old, input, bits);
                        let actual = QemuRiscv64Executor
                            .exec(&compiled, &[old, 0, input, old, cell(expected)])
                            .unwrap();
                        assert_eq!(actual, 1);
                        Outcome::Executed
                    },
                ));
            }
        }
    }
    let report = MatrixReport::new("atomic_cas_riscv64", results).unwrap();
    eprintln!("{}", report.event_line().unwrap());
    assert_eq!(report.counts().executed, 60, "{report:?}");
    assert_eq!(report.counts().failed, 0, "{report:?}");
}
