//! 从运行时位模式构造三个输入，验证 FMA 只在最终结果舍入一次。
//! 期望由宿主标准库 mul_add 独立计算；客体不嵌入宿主函数地址。
use code_forge::backend::{self, CompileOptions, CompileSession, TargetMachine};
use code_forge::ir::Verifier;
use code_forge::prelude::*;
use forge_test_model::{CaseResult, MatrixReport, Outcome};
use forge_tests::exec::executor::{Executor, QemuAarch64Executor, QemuRiscv64Executor};

fn inputs(ty: TypeId) -> Vec<[u64; 3]> {
    let fmt = ty.try_float_format().unwrap();
    let bias = (1u64 << (fmt.exp_bits - 1)) - 1;
    let m = fmt.sig_bits;
    let one = bias << m;
    let half = (bias - 1) << m;
    let two = (bias + 1) << m;
    let sign = 1u64 << (fmt.total_bits() - 1);
    let inf = ((1u64 << fmt.exp_bits) - 1) << m;
    let max = inf - 1;
    let normal = 1u64 << m;
    let nan = inf | (1 << (m - 1)) | 19;
    let tiny = (bias - (2 * u64::from(m) + 7)) << m;
    // 乘积的最低位恰好落在目标格式的半 ULP，再加入更低的正位。
    // 对 f32，直接用 f64 中间值也会把这一位丢掉而双重舍入。
    let midpoint = one + (1 << ((m - 1) / 2));
    vec![
        [one + 1, one - 2, one | sign],
        [one + 1, one + 1, (one + 2) | sign],
        [midpoint, midpoint, tiny],
        [midpoint, midpoint, tiny | sign],
        [max, two, max | sign],
        [max | sign, two, max],
        [normal, half, 1],
        [normal, half, (normal >> 1) | sign],
        [1, half, 1],
        [1, half, 1 | sign],
        [1, half, 0],
        [1 | sign, half, sign],
        [normal - 1, one + 1, normal | sign],
        [one, one, one | sign],
        [sign, one, sign],
        [sign, one, 0],
        [0, one | sign, sign],
        [0, inf, one],
        [inf, 0, one],
        [inf, one, inf | sign],
        [inf | sign, one, inf | sign],
        [one, one, inf],
        [nan, one, one],
        [one, nan, one],
        [one, one, nan],
        [inf | 1, one, one],
    ]
}

fn build(ty: TypeId) -> Function {
    let raw = if ty == TypeId::F32 {
        TypeId::I32
    } else {
        TypeId::I64
    };
    let mut b = FunctionBuilder::new(
        "float_fma",
        TypeContext::new(),
        FunctionSignature::new(
            &[(TypeId::I64, "x"), (TypeId::I64, "y"), (TypeId::I64, "z")],
            &[TypeId::I64],
        ),
    );
    let (_, params) = b.create_entry_block();
    let values: Vec<_> = params
        .into_iter()
        .map(|param| {
            let bits = if raw == TypeId::I64 {
                param
            } else {
                b.ireduce(param, raw)
            };
            let slot = b.alloca(ty, 1);
            b.store(bits, slot);
            b.load(slot, ty)
        })
        .collect();
    let result = b.fma(values[0], values[1], values[2]);
    let slot = b.alloca(ty, 1);
    b.store(result, slot);
    let bits = b.load(slot, raw);
    let bits = if raw == TypeId::I64 {
        bits
    } else {
        b.uextend(bits, TypeId::I64)
    };
    b.ret(&[bits]);
    b.finish().unwrap()
}

fn expected(ty: TypeId, args: [u64; 3]) -> (u64, bool) {
    if ty == TypeId::F32 {
        let [x, y, z] = args.map(|bits| f32::from_bits(bits as u32));
        let result = x.mul_add(y, z);
        (u64::from(result.to_bits()), result.is_nan())
    } else {
        let [x, y, z] = args.map(f64::from_bits);
        let result = x.mul_add(y, z);
        (result.to_bits(), result.is_nan())
    }
}

fn run<M: TargetMachine>(
    name: &str,
    machine: fn() -> M,
    executor: &dyn Executor,
    features: backend::TargetFeatures,
) {
    let mut results = Vec::new();
    for (level, options) in [
        ("off", CompileOptions::off()),
        ("O2", CompileOptions::speed(OptimizationLevel::O2)),
    ] {
        let session = CompileSession::new(machine())
            .with_options(options.with_target_features(features.clone()));
        for ty in [TypeId::F32, TypeId::F64] {
            let function = build(ty);
            Verifier::with_ctx(function.types.clone())
                .verify(&function)
                .unwrap();
            let compiled = session.compile(&function);
            for (i, args) in inputs(ty).into_iter().enumerate() {
                results.push(CaseResult::observe(format!("{level}/{ty:?}/{i}"), || {
                    let compiled = compiled.as_ref().unwrap();
                    if i == 0 && features.contains("fma") {
                        // 原生矩阵要求最终代码实际包含 VEX 融合乘加指令。
                        assert!(
                            compiled
                                .function
                                .code
                                .windows(4)
                                .any(|w| w[0] == 0xc4 && w[1] & 0x1f == 2 && w[3] == 0xa9)
                        );
                    }
                    let actual = executor.exec(compiled, &args).unwrap();
                    let (wanted, nan) = expected(ty, args);
                    if nan {
                        let actual_nan = if ty == TypeId::F32 {
                            f32::from_bits(actual as u32).is_nan()
                        } else {
                            f64::from_bits(actual).is_nan()
                        };
                        assert!(actual_nan, "{name}/{level}/{ty:?}/{args:x?}: {actual:x}");
                    } else {
                        assert_eq!(actual, wanted, "{name}/{level}/{ty:?}/{args:x?}");
                    }
                    Outcome::Executed
                }));
            }
        }
    }
    let report = MatrixReport::new(name, results).unwrap();
    eprintln!("{}", report.event_line().unwrap());
    assert_eq!(report.counts().executed, 104, "{report:?}");
    assert_eq!(report.counts().failed, 0, "{report:?}");
}

#[cfg(all(windows, target_arch = "x86_64"))]
#[test]
fn float_fma_native() {
    run(
        "float_fma_native",
        backend::x86::TargetMachine::new,
        &forge_tests::exec::executor::NativeExecutor,
        Default::default(),
    );
}

#[cfg(all(windows, target_arch = "x86_64"))]
#[test]
fn float_fma_native_fused() {
    let features = backend::TargetFeatures::from_names(["avx", "fma"]).unwrap();
    // 宿主能力独立于编译请求；缺少硬件不能计为执行通过。
    assert!(
        backend::x86::TargetMachine::new()
            .host_abi()
            .unwrap()
            .supports_features(&features),
        "native fused FMA requires AVX/FMA hardware"
    );
    run(
        "float_fma_native_fused",
        backend::x86::TargetMachine::new,
        &forge_tests::exec::executor::NativeExecutor,
        features,
    );
}

#[test]
fn float_fma_guest_arm64() {
    run(
        "float_fma_guest_arm64",
        backend::arm64::TargetMachine::new,
        &QemuAarch64Executor,
        Default::default(),
    );
}

#[test]
fn float_fma_guest_riscv64() {
    run(
        "float_fma_guest_riscv64",
        backend::riscv64::TargetMachine::new,
        &QemuRiscv64Executor,
        Default::default(),
    );
}
