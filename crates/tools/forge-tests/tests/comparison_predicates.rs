//! 文本比较必须能真实消费 i1：逻辑组合、select、分支和符号／零扩展。
#[cfg(target_arch = "x86_64")]
use code_forge::backend::x86;
use code_forge::backend::{CompileOptions, CompileSession, TargetMachine, arm64, riscv64};
use code_forge::prelude::*;
#[cfg(target_arch = "x86_64")]
use forge_tests::exec::executor::NativeExecutor;
use forge_tests::exec::executor::{Executor, QemuAarch64Executor, QemuRiscv64Executor};

fn integer_function(bits: u32) -> Function {
    let source = format!(
        r#"define i64 @compare(i64 %x, i64 %y) {{
entry:
    %a = trunc i64 %x to i{bits}
    %b = trunc i64 %y to i{bits}
    %s = icmp slt i{bits} %a, %b
    %u = icmp ult i{bits} %a, %b
    %eq = icmp eq i{bits} %a, %b
    %different = xor i1 %s, %u
    %both = and i1 %s, %u
    %either = or i1 %different, %both
    %z = zext i1 %either to i64
    %neg = sext i1 %s to i64
    %picked = select i1 %u, i64 8, i64 16
    br i1 %eq, label %equal, label %unequal
equal:
    ret i64 73
unequal:
    %one = and i64 %neg, 4
    %two = shl i64 %z, 1
    %first = or i64 %one, %two
    %result = or i64 %first, %picked
    ret i64 %result
}}"#
    );
    forge_ir_llvm_parser::parse_module(&source)
        .unwrap()
        .iter_functions()
        .next()
        .unwrap()
        .clone()
}

fn floating_function(single: bool) -> Function {
    // 使用目标栈内存传入位模式，独立检验 fcmp；标量 Bitcast 尚无发行谱规则。
    let (float, integer, inputs) = if single {
        (
            "float",
            "i32",
            "%ix = trunc i64 %x to i32\n    %iy = trunc i64 %y to i32",
        )
    } else {
        (
            "double",
            "i64",
            "%ix = add i64 %x, 0\n    %iy = add i64 %y, 0",
        )
    };
    forge_ir_llvm_parser::parse_module(&format!(
        r#"define i64 @compare_float(i64 %x, i64 %y) {{
entry:
    {inputs}
    %px = alloca {integer}, align 8
    %py = alloca {integer}, align 8
    %copy = alloca {float}, align 8
    store {integer} %ix, ptr %px
    store {integer} %iy, ptr %py
    %loaded = load {float}, ptr %px
    store volatile {float} %loaded, ptr %copy, align 8
    %a = load volatile {float}, ptr %copy, align 8
    %b = load {float}, ptr %py
    %lt = fcmp olt {float} %a, %b
    %unordered = fcmp uno {float} %a, %b
    %equal = fcmp oeq {float} %a, %b
    %l = select i1 %lt, i64 1, i64 0
    %u = select i1 %unordered, i64 2, i64 0
    %e = select i1 %equal, i64 4, i64 0
    %lu = or i64 %l, %u
    %result = or i64 %lu, %e
    ret i64 %result
}}"#,
    ))
    .unwrap()
    .iter_functions()
    .next()
    .unwrap()
    .clone()
}

fn run<M: TargetMachine>(machine: impl Fn() -> M, executor: &dyn Executor) {
    for options in [
        CompileOptions::off(),
        CompileOptions::speed(OptimizationLevel::O2),
    ] {
        let session = CompileSession::new(machine()).with_options(options);
        for bits in [1, 3, 7, 8, 15, 16, 31, 32, 63] {
            let mask = (1u64 << bits) - 1;
            let sign = 1u64 << (bits - 1);
            let compiled = session.compile(&integer_function(bits)).unwrap();
            for a in [0, 1, sign, mask] {
                for b in [0, 1, sign, mask] {
                    let signed = (a ^ sign) < (b ^ sign);
                    let unsigned = a < b;
                    let expected = if a == b {
                        73
                    } else {
                        // 取 sext 的第 2 位，使错误的零扩展无法通过；每个结果占独立位。
                        (u64::from(signed) << 2)
                            | (u64::from(signed || unsigned) << 1)
                            | if unsigned { 8 } else { 16 }
                    };
                    assert_eq!(
                        executor
                            .exec(&compiled, &[a | (!mask & 0xa5a5_a5a5_a5a5_a5a5), b | !mask])
                            .unwrap(),
                        expected,
                        "i{bits} {a:x} {b:x}"
                    );
                }
            }
        }
        for single in [false, true] {
            let compiled = session.compile(&floating_function(single)).unwrap();
            for (a, b) in [
                (1.0f64, 2.0f64),
                (2.0, 1.0),
                (0.0, -0.0),
                (f64::NAN, 1.0),
                (1.0, f64::NAN),
                (f64::NEG_INFINITY, f64::INFINITY),
            ] {
                let expected = u64::from(a < b)
                    | (u64::from(a.is_nan() || b.is_nan()) << 1)
                    | (u64::from(a == b) << 2);
                assert_eq!(
                    executor
                        .exec(
                            &compiled,
                            &if single {
                                [
                                    u64::from((a as f32).to_bits()),
                                    u64::from((b as f32).to_bits()),
                                ]
                            } else {
                                [a.to_bits(), b.to_bits()]
                            }
                        )
                        .unwrap(),
                    expected,
                    "single={single}: {a} {b}"
                );
            }
        }
    }
}

#[test]
#[cfg(target_arch = "x86_64")]
fn native_comparison_predicates() {
    run(x86::TargetMachine::new, &NativeExecutor);
}
#[test]
fn aarch64_comparison_predicates() {
    run(arm64::TargetMachine::new, &QemuAarch64Executor);
}
#[test]
fn riscv64_comparison_predicates() {
    run(riscv64::TargetMachine::new, &QemuRiscv64Executor);
}
