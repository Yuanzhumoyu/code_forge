//! 任意两源混洗的实际字节对照；输入来自运行时形参，不能靠常量折叠通过。
#[cfg(target_arch = "x86_64")]
use code_forge::backend::x86;
use code_forge::backend::{CompileOptions, CompileSession, TargetMachine, arm64, riscv64};
use code_forge::ir::{Immediate, ValueDef};
use code_forge::prelude::*;
use forge_test_model::{CaseResult, MatrixReport, Outcome};
#[cfg(target_arch = "x86_64")]
use forge_tests::exec::executor::NativeExecutor;
use forge_tests::exec::executor::{Executor, QemuAarch64Executor, QemuRiscv64Executor};

struct Case {
    name: &'static str,
    element: TypeId,
    input_len: u32,
    mask: &'static [u32],
}

const CASES: &[Case] = &[
    Case {
        name: "single-lane",
        element: TypeId::F32,
        input_len: 4,
        mask: &[7],
    },
    Case {
        name: "reverse-a",
        element: TypeId::F32,
        input_len: 4,
        mask: &[3, 2, 1, 0],
    },
    Case {
        name: "reverse-b",
        element: TypeId::F32,
        input_len: 4,
        mask: &[7, 6, 5, 4],
    },
    Case {
        name: "mixed-sources",
        element: TypeId::F32,
        input_len: 4,
        mask: &[7, 0, 5, 2],
    },
    Case {
        name: "repeat-b",
        element: TypeId::F32,
        input_len: 4,
        mask: &[7, 7, 7, 7],
    },
    Case {
        name: "shorten",
        element: TypeId::F32,
        input_len: 4,
        mask: &[7, 0],
    },
    Case {
        name: "lengthen",
        element: TypeId::F32,
        input_len: 2,
        mask: &[3, 0, 2, 1],
    },
    Case {
        name: "integer32",
        element: TypeId::I32,
        input_len: 4,
        mask: &[7, 0, 5, 2],
    },
    Case {
        name: "integer64",
        element: TypeId::I64,
        input_len: 2,
        mask: &[3, 0],
    },
    Case {
        name: "float64",
        element: TypeId::F64,
        input_len: 2,
        mask: &[3, 0],
    },
    Case {
        name: "integer16",
        element: TypeId::I16,
        input_len: 8,
        mask: &[15, 0, 9, 6, 4, 11, 1, 14],
    },
    Case {
        name: "integer8",
        element: TypeId::I8,
        input_len: 16,
        mask: &[31, 0, 17, 14, 4, 27, 5, 22, 9, 18, 11, 20, 3, 30, 1, 16],
    },
];

const WIDE_CASES: &[Case] = &[
    Case {
        name: "lengthen-to-v256",
        element: TypeId::F32,
        input_len: 4,
        mask: &[7, 0, 5, 2, 1, 6, 3, 4],
    },
    Case {
        name: "cross-v256-halves",
        element: TypeId::F32,
        input_len: 8,
        mask: &[15, 4, 8, 7],
    },
];

fn at(b: &mut FunctionBuilder, base: Value, offset: usize) -> Value {
    let offset = b.const_int(offset as i64, TypeId::PTR);
    b.iadd(base, offset)
}

fn build(case: &Case, poison: bool) -> Function {
    let types = TypeContext::new();
    let input_ty = types.vector_ty(case.element, case.input_len);
    let input_size = types.layout(input_ty).unwrap().size as usize;
    let lane_size = types.layout(case.element).unwrap().size as usize;
    let output_size = lane_size * case.mask.len();
    let mut b = FunctionBuilder::new(
        case.name,
        types,
        FunctionSignature::new(&[(TypeId::I64, "seed")], &[TypeId::I64]),
    );
    let (_, args) = b.create_entry_block();
    let sources = [b.alloca(input_ty, 1), b.alloca(input_ty, 1)];
    // 包含 -0、不同 NaN 载荷及非浮点位模式；本测试始终按字节比较。
    let patterns = [
        [
            0x00u8, 0x00, 0x00, 0x80, 0x34, 0x12, 0xc0, 0x7f, 0x34, 0x12, 0x80, 0xff, 0x00, 0x00,
            0x80, 0x3f,
        ],
        [
            0x01u8, 0x00, 0x80, 0x7f, 0x01, 0x00, 0x00, 0x00, 0xef, 0xbe, 0xad, 0xde, 0x78, 0x56,
            0xc0, 0x7f,
        ],
    ];
    let input: Vec<Vec<u8>> = patterns
        .iter()
        .map(|pattern| pattern.iter().copied().cycle().take(input_size).collect())
        .collect();
    for (address, bytes) in sources.into_iter().zip(&input) {
        for (position, byte) in bytes.iter().enumerate() {
            let byte = b.constant(i64::from(*byte));
            let byte = b.bxor(byte, args[0]);
            let byte = b.ireduce(byte, TypeId::I8);
            let address = at(&mut b, address, position);
            b.store(byte, address);
        }
    }
    let a = b.load(sources[0], input_ty);
    let c = b.load(sources[1], input_ty);
    let shuffled = b.shuffle_vector(a, c, case.mask);
    let output = b.alloca(TypeId::I8, (output_size + 4) as u32);
    for position in 0..output_size + 4 {
        let address = at(&mut b, output, position);
        let marker = b.const_int(0xcc, TypeId::I8);
        b.store(marker, address);
    }
    b.store(shuffled, output);
    // 独立期望直接选择原输入字节切片，不调用生产掩码解码器或合法化器。
    let concatenated: Vec<u8> = input.into_iter().flatten().collect();
    let mut expected = Vec::new();
    for (position, index) in case.mask.iter().enumerate() {
        let start = *index as usize * lane_size;
        if poison && position == usize::from(case.mask.len() > 1) {
            expected.extend(std::iter::repeat_n(0, lane_size));
        } else {
            expected.extend_from_slice(&concatenated[start..start + lane_size]);
        }
    }
    expected.extend_from_slice(&[0xcc; 4]);
    let mut difference = b.constant(0i64);
    for (position, byte) in expected.iter().enumerate() {
        let address = at(&mut b, output, position);
        let actual = b.load(address, TypeId::I8);
        let actual = b.uextend(actual, TypeId::I64);
        let expected = b.constant(i64::from(*byte));
        let diff = b.bxor(actual, expected);
        difference = b.bor(difference, diff);
    }
    let zero = b.constant(0i64);
    let equal = b.icmp(IntCC::Eq, difference, zero);
    let result = b.uextend(equal, TypeId::I64);
    b.ret(&[result]);
    let mut function = b.finish().unwrap();
    if poison {
        // 机器层允许选择确定代表值；这里只核对本实现公开选择的零代表。
        // 原始 IR 的 poison 位置仍由独立的序列化回归负责保留。
        let ValueDef::Inst(inst, _) = *function.dfg.value_def(shuffled).unwrap() else {
            unreachable!()
        };
        function.dfg.inst_mut(inst).immediates[usize::from(case.mask.len() > 1)] =
            Immediate::Int(-1);
    }
    function
}

fn run<M: TargetMachine>(name: &str, machine: fn() -> M, executor: &dyn Executor, cases: &[Case]) {
    let mut results = Vec::new();
    for (level, options) in [
        ("off", CompileOptions::off()),
        ("O2", CompileOptions::speed(OptimizationLevel::O2)),
    ] {
        let session = CompileSession::new(machine()).with_options(options);
        for case in cases {
            for poison in [false, true] {
                results.push(CaseResult::observe(
                    format!("{level}/{}/poison={poison}", case.name),
                    || {
                        let compiled = session.compile(&build(case, poison)).unwrap();
                        assert_eq!(
                            executor.exec(&compiled, &[0]).unwrap(),
                            1,
                            "{name}/{level}/{}",
                            case.name
                        );
                        Outcome::Executed
                    },
                ));
            }
        }
    }
    let report = MatrixReport::new(name, results).unwrap();
    eprintln!("{}", report.event_line().unwrap());
    assert_eq!(report.counts().executed, report.cases.len(), "{report:?}");
}

#[test]
#[cfg(target_arch = "x86_64")]
fn native_vector_shuffle() {
    run(
        "native_vector_shuffle",
        x86::TargetMachine::new,
        &NativeExecutor,
        CASES,
    );
}

#[test]
fn aarch64_vector_shuffle() {
    forge_tests::exec::qemu_aarch64::qemu_aarch64_path().expect("混洗验收需要 qemu-system-aarch64");
    run(
        "aarch64_vector_shuffle",
        arm64::TargetMachine::new,
        &QemuAarch64Executor,
        CASES,
    );
}

#[test]
#[cfg(target_arch = "x86_64")]
fn native_wide_vector_shuffle() {
    assert!(
        std::is_x86_feature_detected!("avx"),
        "V256 混洗验收需要 AVX 执行能力"
    );
    run(
        "native_wide_vector_shuffle",
        x86::TargetMachine::new,
        &NativeExecutor,
        WIDE_CASES,
    );
}

#[test]
fn aarch64_wide_vector_shuffle() {
    forge_tests::exec::qemu_aarch64::qemu_aarch64_path()
        .expect("宽混洗验收需要 qemu-system-aarch64");
    run(
        "aarch64_wide_vector_shuffle",
        arm64::TargetMachine::new,
        &QemuAarch64Executor,
        WIDE_CASES,
    );
}

#[test]
fn riscv64_vector_shuffle() {
    forge_tests::exec::qemu::qemu_riscv64_path().expect("混洗验收需要 qemu-system-riscv64");
    run(
        "riscv64_vector_shuffle",
        riscv64::TargetMachine::new,
        &QemuRiscv64Executor,
        CASES,
    );
}

#[test]
fn riscv64_wide_vector_shuffle() {
    forge_tests::exec::qemu::qemu_riscv64_path().expect("宽混洗验收需要 qemu-system-riscv64");
    run(
        "riscv64_wide_vector_shuffle",
        riscv64::TargetMachine::new,
        &QemuRiscv64Executor,
        WIDE_CASES,
    );
}

#[test]
fn malformed_shuffle_is_rejected_before_optimization() {
    let mut b = FunctionBuilder::new(
        "dead_bad_shuffle",
        TypeContext::new(),
        FunctionSignature::new(&[], &[TypeId::I64]),
    );
    b.create_entry_block();
    let a = b.const_vector(vec![1.0f32, 2.0, 3.0, 4.0]);
    let c = b.const_vector(vec![5.0f32, 6.0, 7.0, 8.0]);
    b.shuffle_vector(a, c, &[8, 0, 5, 2]);
    let zero = b.constant(0i64);
    b.ret(&[zero]);
    let bad = b.finish().unwrap();
    for options in [
        CompileOptions::off(),
        CompileOptions::speed(OptimizationLevel::O2),
    ] {
        let error = CompileSession::new(arm64::TargetMachine::new())
            .with_options(options)
            .compile(&bad)
            .unwrap_err();
        assert!(error.to_string().contains("shuffle mask"), "{error}");
    }
}
