//! 独立 Clang 在真实 RV32/RV64 中比较全部浮点谓词；参数经调用边界动态传入 Forge。
//! 每份映像覆盖完整输入笛卡尔积，不以非 NaN 输入或比较往返掩盖有序／无序错误。
use code_forge::backend::{CompileOptions, CompileSession, CompiledFunction, TargetMachine};
use code_forge::prelude::*;
use forge_test_model::{CaseResult, MatrixReport, Outcome};

#[path = "common/llvm_c_abi.rs"]
mod llvm_c_abi;

const PREDICATES: &[&str] = &[
    "ord", "uno", "oeq", "one", "olt", "ole", "ogt", "oge", "false", "true", "ueq", "ugt", "uge",
    "ult", "ule", "une",
];

fn fixture(single: bool, convention: &str) -> (Module, String) {
    let (float, c_float, c_bits, patterns): (_, _, _, &[u64]) = if single {
        (
            "float",
            "float",
            "unsigned int",
            &[
                0, 0x80000000, 0x3f800000, 0x40000000, 0x7f800000, 0xff800000, 0x7fc12345,
                0xffc54321, 1, 0x7f812345,
            ],
        )
    } else {
        (
            "double",
            "double",
            "unsigned long long",
            &[
                0,
                0x8000000000000000,
                0x3ff0000000000000,
                0x4000000000000000,
                0x7ff0000000000000,
                0xfff0000000000000,
                0x7ff8123456789abc,
                0xfff854321abcdef0,
                1,
                0x7ff0123456789abc,
            ],
        )
    };
    let mut ir = format!("define {convention} i32 @forge({float} %a, {float} %b) {{ entry:\n");
    for (index, predicate) in PREDICATES.iter().enumerate() {
        ir.push_str(&format!(
            "%p{index} = fcmp {predicate} {float} %a, %b\n%v{index} = zext i1 %p{index} to i32\n%w{index} = shl i32 %v{index}, {index}\n"
        ));
        if index != 0 {
            let previous = if index == 1 {
                "w0".into()
            } else {
                format!("r{}", index - 1)
            };
            ir.push_str(&format!("%r{index} = or i32 %{previous}, %w{index}\n"));
        }
    }
    ir.push_str("ret i32 %r15 }");
    let entries = patterns
        .iter()
        .map(|bits| format!("{{.bits=0x{bits:x}ULL}}"))
        .collect::<Vec<_>>()
        .join(",");
    // C 运算符直接给独立预期；显式排除 NaN 的有序谓词与包含 NaN 的无序谓词分别验证。
    let c = format!(
        r#"
typedef unsigned long long U;
typedef {c_float} F;
union Bits {{ {c_bits} bits; F value; }};
static const union Bits inputs[] = {{ {entries} }};
extern unsigned forge(F,F);
static unsigned oracle(F a,F b) {{
    unsigned nan=(a!=a)||(b!=b);
    return (!nan<<0)|(nan<<1)|((a==b)<<2)|((!nan && a!=b)<<3)
        |((a<b)<<4)|((a<=b)<<5)|((a>b)<<6)|((a>=b)<<7)|(1u<<9)
        |((nan || a==b)<<10)|((nan || a>b)<<11)|((nan || a>=b)<<12)
        |((nan || a<b)<<13)|((nan || a<=b)<<14)|((a!=b)<<15);
}}
__attribute__((section(".text.entry"))) U entry(void) {{
    for(unsigned i=0;i<10;i++) for(unsigned j=0;j<10;j++) {{
        volatile F a=inputs[i].value,b=inputs[j].value;
        unsigned actual=forge(a,b),expected=oracle(a,b);
        if(actual!=expected) return ((U)(i*10+j+1)<<16)|(actual^expected);
    }}
    return 0;
}}
"#
    );
    (forge_ir_llvm_parser::parse_module(&ir).unwrap(), c)
}

fn run<M: TargetMachine>(
    name: &str,
    machine: fn() -> M,
    triple: &str,
    convention: &str,
    flags: &[&str],
    execute: fn(&CompiledFunction, llvm_c_abi::Image) -> u64,
) {
    let mut cases = Vec::new();
    for (level, options) in [
        ("O0", CompileOptions::off()),
        ("O2", CompileOptions::speed(OptimizationLevel::O2)),
    ] {
        for single in [true, false] {
            let label = format!(
                "{level}/f{}/100_pairs_16_predicates",
                if single { 32 } else { 64 }
            );
            cases.push(CaseResult::observe(label.clone(), || {
                let (module, c) = fixture(single, convention);
                let (function, image) = llvm_c_abi::build(
                    &format!("{name}-{}", label.replace('/', "-")),
                    triple,
                    ("entry.c", &c),
                    flags,
                    |target, layout| {
                        let mut module = module;
                        module.set_data_layout(layout);
                        CompileSession::for_module(machine(), &module)
                            .unwrap()
                            .with_options(
                                options
                                    .clone()
                                    .with_object_target(Some(std::sync::Arc::new(target))),
                            )
                            .compile_module(&module)
                            .unwrap()
                    },
                );
                assert_eq!(
                    execute(&function, image),
                    0,
                    "{label}: pair and predicate mismatch mask"
                );
                Outcome::Executed
            }));
        }
    }
    let report = MatrixReport::new(name, cases).unwrap();
    eprintln!("{}", report.event_line().unwrap());
    assert_eq!(report.counts().executed, 4, "{report:?}");
}

#[test]
fn all_predicates_rv32() {
    run(
        "float-predicates-rv32",
        code_forge::backend::riscv32::TargetMachine::new,
        "riscv32-unknown-none-elf",
        "ilp32d",
        &["-march=rv32imafd", "-mabi=ilp32d"],
        |_, image| forge_tests::exec::qemu_riscv32::exec_elf(&image.rv32_elf()).unwrap(),
    );
}

#[test]
fn all_predicates_rv64() {
    run(
        "float-predicates-rv64",
        code_forge::backend::riscv64::TargetMachine::new,
        "riscv64-unknown-none-elf",
        "lp64d",
        &["-march=rv64imafd", "-mabi=lp64d"],
        |function, image| {
            forge_tests::exec::qemu::exec_riscv64_code(
                &[(0, image.into_function(function))],
                0,
                &[],
            )
            .unwrap()
        },
    );
}
