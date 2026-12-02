//! 通过运行时位模式供给输入，避免 O2 把待测运算折叠成常量。
//! 符号操作核对完整 NaN 载荷；数值运算按契约只要求结果仍为 NaN。
use code_forge::backend::{CompileOptions, CompileSession, TargetMachine};
use code_forge::prelude::*;
use forge_test_model::{CaseResult, MatrixReport, Outcome};
use forge_tests::exec::executor::Executor;

pub struct Case {
    pub args: [u64; 2],
    pub expected: u64,
    pub nan: bool,
}
pub type Group = (Opcode, TypeId, TypeId, Vec<Case>);

fn build(op: Opcode, source: TypeId, target: TypeId) -> Function {
    let types = TypeContext::new();
    let source_raw = types.int_ty(types.scalar_bits(source).unwrap());
    let target_raw = types.int_ty(types.scalar_bits(target).unwrap());
    let mut b = FunctionBuilder::new(
        "scalar_float",
        types,
        FunctionSignature::new(&[(TypeId::I64, "a"), (TypeId::I64, "b")], &[TypeId::I64]),
    );
    let (_, params) = b.create_entry_block();
    let mut values = Vec::new();
    for param in params {
        let slot = b.alloca(source, 1);
        let bits = if source_raw == TypeId::I64 {
            param
        } else {
            b.ireduce(param, source_raw)
        };
        b.store(bits, slot);
        values.push(b.fload(slot, source));
    }
    let a = values[0];
    let c = values[1];
    let value = match op {
        Opcode::Fneg => b.fneg(a),
        Opcode::Fabs => b.fabs(a),
        Opcode::Fcopysign => b.fcopysign(a, c),
        Opcode::Fmin => b.fmin(a, c),
        Opcode::Fmax => b.fmax(a, c),
        Opcode::Frem => b.frem(a, c),
        Opcode::Fsqrt => b.fsqrt(a),
        Opcode::Ffloor => b.ffloor(a),
        Opcode::Fceil => b.fceil(a),
        Opcode::Ftrunc => b.ftrunc(a),
        Opcode::Fround => b.fround(a),
        Opcode::Fpext => b.fpext(a, target),
        Opcode::Fptrunc => b.fptrunc(a, target),
        _ => unreachable!(),
    };
    let slot = b.alloca(target, 1);
    b.fstore(value, slot);
    let raw = b.load(slot, target_raw);
    let raw = if target_raw == TypeId::I64 {
        raw
    } else {
        b.uextend(raw, TypeId::I64)
    };
    b.ret(&[raw]);
    b.finish().unwrap()
}

pub fn run<M: TargetMachine>(
    name: &str,
    machine: fn() -> M,
    executor: &dyn Executor,
    cases: fn() -> Vec<Group>,
) {
    let mut results = Vec::new();
    for (level, options) in [
        ("off", CompileOptions::off()),
        ("O2", CompileOptions::speed(OptimizationLevel::O2)),
    ] {
        let session = CompileSession::new(machine()).with_options(options);
        for (op, source, target, inputs) in cases() {
            // 每种运算只编译一次，各组输入分别执行；外层测试通过不能代替执行记录。
            let compiled = session.compile(&build(op, source, target));
            for (
                index,
                Case {
                    args,
                    expected,
                    nan,
                },
            ) in inputs.into_iter().enumerate()
            {
                results.push(CaseResult::observe(
                    format!("{level}/{op:?}/{source:?}/{index}"),
                    || {
                        let compiled = compiled.as_ref().unwrap();
                        let actual = executor.exec(compiled, &args).unwrap();
                        if nan {
                            assert!(
                                if target == TypeId::F32 {
                                    f32::from_bits(actual as u32).is_nan()
                                } else {
                                    f64::from_bits(actual).is_nan()
                                },
                                "{name}/{op:?}: expected NaN, got {actual:#018x}"
                            );
                        } else {
                            assert_eq!(actual, expected, "{name}/{op:?}: {args:016x?}");
                        }
                        Outcome::Executed
                    },
                ));
            }
        }
    }
    let report = MatrixReport::new(name, results).unwrap();
    eprintln!("{}", report.event_line().unwrap());
    assert_eq!(report.counts().failed, 0, "{report:?}");
    assert_eq!(report.counts().executed, report.cases.len(), "{report:?}");
}
