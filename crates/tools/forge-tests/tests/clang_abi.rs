//! Clang 与 Forge 的双向 C ABI 执行；不共享分类器或手写参数位置。
use code_forge::backend::{
    CompileOptions, CompileSession, CompiledFunction, TargetMachine, arm64, riscv64, x86,
};
use code_forge::prelude::*;
use forge_test_model::{CaseResult, MatrixReport, Outcome};
use std::collections::HashSet;
use std::sync::Arc;

#[path = "common/aapcs64_hva.rs"]
mod aapcs64_hva;
#[path = "common/aapcs64_hva_variadic.rs"]
mod aapcs64_hva_variadic;
#[path = "common/clang_variadic.rs"]
mod clang_variadic;
#[path = "common/darwin_packed.rs"]
mod darwin_packed;
#[path = "common/llvm_c_abi.rs"]
mod llvm_c_abi;

const C_TYPES: &str = "typedef long long I; typedef unsigned __int128 W; typedef struct { I a; double b; } Mixed; typedef struct { double a,b,c; } Hfa; typedef struct { I a,b,c; } Big;";

struct Case {
    name: &'static str,
    c_type: &'static str,
    c_args: &'static str,
    c_value: &'static str,
    c_expected: &'static str,
    ir_receiver: &'static str,
    ir_sender: &'static str,
}

const CASES: &[Case] = &[
    Case {
        name: "mixed_registers_and_stack",
        c_type: "I",
        c_args: "I a,double b,I c,double d,I e,double f,I g,double h,I i,double j",
        c_value: "1,2.,3,4.,5,6.,7,8.,9,10.",
        c_expected: "r==55",
        ir_receiver: "define i64 @forge(i64 %a,double %b,i64 %c,double %d,i64 %e,double %f,i64 %g,double %h,i64 %i,double %j) { entry: %x = fptosi double %b to i64 %y = fptosi double %d to i64 %z = fptosi double %f to i64 %u = fptosi double %h to i64 %v = fptosi double %j to i64 %p = add i64 %a,%c %q = add i64 %e,%g %s = add i64 %i,%x %t = add i64 %y,%z %w = add i64 %u,%v %pq = add i64 %p,%q %st = add i64 %s,%t %pw = add i64 %pq,%w %r = add i64 %pw,%st ret i64 %r }",
        ir_sender: "declare i64 @native(I_REPLACED) define i64 @forge() { entry: %r = call i64 @native(i64 1,double 2.0,i64 3,double 4.0,i64 5,double 6.0,i64 7,double 8.0,i64 9,double 10.0) ret i64 %r }",
    },
    Case {
        name: "mixed_aggregate",
        c_type: "Mixed",
        c_args: "Mixed v",
        c_value: "(Mixed){17,2.5}",
        c_expected: "r.a==17 && r.b==2.5",
        ir_receiver: "define { i64,double } @forge({ i64,double } %v) { entry: ret { i64,double } %v }",
        ir_sender: "declare { i64,double } @native({ i64,double }) define i64 @forge() { entry: %a = insertvalue { i64,double } undef,i64 17,0 %v = insertvalue { i64,double } %a,double 2.5,1 %r = call { i64,double } @native({ i64,double } %v) %x = extractvalue { i64,double } %r,0 %y = extractvalue { i64,double } %r,1 %z = fptosi double %y to i64 %sum = add i64 %x,%z ret i64 %sum }",
    },
    Case {
        name: "homogeneous_float_aggregate",
        c_type: "Hfa",
        c_args: "Hfa v",
        c_value: "(Hfa){1.25,2.5,4.75}",
        c_expected: "r.a==1.25 && r.b==2.5 && r.c==4.75",
        ir_receiver: "define { double,double,double } @forge({ double,double,double } %v) { entry: ret { double,double,double } %v }",
        ir_sender: "declare { double,double,double } @native({ double,double,double }) define i64 @forge() { entry: %a = insertvalue { double,double,double } undef,double 1.25,0 %b = insertvalue { double,double,double } %a,double 2.5,1 %v = insertvalue { double,double,double } %b,double 4.75,2 %r = call { double,double,double } @native({ double,double,double } %v) %x = extractvalue { double,double,double } %r,0 %y = extractvalue { double,double,double } %r,1 %z = extractvalue { double,double,double } %r,2 %xy = fadd double %x,%y %sum = fadd double %xy,%z %integer = fptosi double %sum to i64 ret i64 %integer }",
    },
    Case {
        name: "wide_integer",
        c_type: "W",
        c_args: "W v",
        c_value: "((W)13<<64)|7",
        c_expected: "r==(((W)13<<64)|7)",
        ir_receiver: "define i128 @forge(i128 %v) { entry: ret i128 %v }",
        ir_sender: "declare i128 @native(i128) define i64 @forge() { entry: %r = call i128 @native(i128 239807672958224171015) %shift = lshr i128 %r,64 %high = trunc i128 %shift to i64 %low = trunc i128 %r to i64 %r64 = add i64 %high,%low ret i64 %r64 }",
    },
    Case {
        name: "indirect_aggregate_and_sret",
        c_type: "Big",
        c_args: "Big v",
        c_value: "(Big){3,7,11}",
        c_expected: "r.a==3 && r.b==7 && r.c==11",
        ir_receiver: "define { i64,i64,i64 } @forge({ i64,i64,i64 } %v) { entry: ret { i64,i64,i64 } %v }",
        ir_sender: "declare { i64,i64,i64 } @native({ i64,i64,i64 }) define i64 @forge() { entry: %a = insertvalue { i64,i64,i64 } undef,i64 3,0 %b = insertvalue { i64,i64,i64 } %a,i64 7,1 %v = insertvalue { i64,i64,i64 } %b,i64 11,2 %r = call { i64,i64,i64 } @native({ i64,i64,i64 } %v) %x = extractvalue { i64,i64,i64 } %r,0 %y = extractvalue { i64,i64,i64 } %r,1 %z = extractvalue { i64,i64,i64 } %r,2 %xy = add i64 %x,%y %sum = add i64 %xy,%z ret i64 %sum }",
    },
];

fn c_native(case: &Case) -> String {
    if case.name == "mixed_registers_and_stack" {
        "return a+(I)b+c+(I)d+e+(I)f+g+(I)h+i+(I)j;".into()
    } else {
        "return v;".into()
    }
}

type Execute = fn(&CompiledFunction, llvm_c_abi::Image) -> u64;

#[cfg(target_arch = "x86_64")]
fn execute_native(_: &CompiledFunction, image: llvm_c_abi::Image) -> u64 {
    let memory = code_forge::mem::ExecutableMemory::new(&image.bytes).unwrap();
    // SAFETY: ELF 同一映像已完成链接，entry 是无参数 SysV i64；映射覆盖全部调用。
    let entry: unsafe extern "sysv64" fn() -> i64 = unsafe { memory.get_fn(image.entry).unwrap() };
    (unsafe { entry() }) as u64
}

fn execute_aarch64(function: &CompiledFunction, image: llvm_c_abi::Image) -> u64 {
    forge_tests::exec::qemu_aarch64::exec_aarch64_code(
        &[(0, image.into_function(function))],
        0,
        &[],
    )
    .unwrap()
}

type HvaObserver = fn(&str, &CompiledFunction, llvm_c_abi::Image) -> Outcome;

fn execute_hva(name: &str, function: &CompiledFunction, image: llvm_c_abi::Image) -> Outcome {
    assert_eq!(
        execute_aarch64(function, image),
        1,
        "{name}: HVA 对象或哨兵不符"
    );
    Outcome::Executed
}

/// Linux 内核批量执行正式 ELF；这里只生成并交付两个对象，不能上报 Executed。
#[test]
#[ignore = "供 verification/hva_source_linux.py 交付明确目标的对象"]
fn export_aapcs64_linux_hva_objects() {
    fn export(name: &str, _: &CompiledFunction, image: llvm_c_abi::Image) -> Outcome {
        println!("FORGE-HVA-OBJECTS\t{name}\t{}", image.directory.display());
        Outcome::Compiled
    }
    let triple = std::env::var("FORGE_HVA_LINUX_TARGET").expect("必须显式指定 Linux 目标");
    let mut cases = aapcs64_hva::cases(&triple, export);
    cases.extend(aapcs64_hva_variadic::cases(&triple, export));
    let report = MatrixReport::new("export_aapcs64_linux_hva_objects", cases).unwrap();
    eprintln!("{}", report.event_line().unwrap());
    assert_eq!(report.counts().compiled, 60, "{report:?}");
}

fn execute_riscv64(function: &CompiledFunction, image: llvm_c_abi::Image) -> u64 {
    forge_tests::exec::qemu::exec_riscv64_code(&[(0, image.into_function(function))], 0, &[])
        .unwrap()
}

/// 外部依赖按模块身份比较；同一调用可以由单字段或成对重定位编码。
/// 局部代码引用保留给链接器，独立 LLVM 构建仍逐字节核对全部非重定位区域。
fn assert_external_dependencies(function: &CompiledFunction, expected: Option<FuncRef>) {
    let actual: HashSet<_> = function
        .relocations
        .iter()
        .filter_map(|relocation| {
            (!matches!(relocation.symbol, code_forge::SymbolRef::CodeOffset(_)))
                .then_some(relocation.symbol.clone())
        })
        .collect();
    let expected: HashSet<_> = expected
        .into_iter()
        .map(code_forge::SymbolRef::Function)
        .collect();
    assert_eq!(actual, expected, "外部符号依赖必须完整且没有额外引用");
}

fn verify<M: TargetMachine + Clone>(
    machine: M,
    triple: &str,
    abi: &str,
    execute: Execute,
    matrix: &str,
) {
    let mut outcomes = Vec::new();
    for (level, options) in [
        ("O0", CompileOptions::off()),
        ("O2", CompileOptions::speed(OptimizationLevel::O2)),
    ] {
        for case in CASES {
            for direction in ["clang_calls_forge", "forge_calls_clang"] {
                let name = format!("{level}/{}/{direction}", case.name);
                outcomes.push(CaseResult::observe(name.clone(), || {
                    let receiver = direction == "clang_calls_forge";
                    let mut source = if receiver { case.ir_receiver.to_owned() } else { case.ir_sender.to_owned() };
                    // 两端显式使用相同目标约定；替换只处理此夹具唯一的抽象函数声明。
                    source = source.replace("I_REPLACED", "i64,double,i64,double,i64,double,i64,double,i64,double");
                    source = source.replace("define ", &format!("define {abi} "));
                    source = source.replace("declare ", &format!("declare {abi} "));
                    source = source.replace("call ", &format!("call {abi} "));
                    let module = forge_ir_llvm_parser::parse_module(&source).unwrap();
                    let external = module.find_function("native");
                    let api = if abi == "win64" { "#define API __attribute__((ms_abi))\n" } else { "#define API\n" };
                    let c = if receiver {
                        format!("{C_TYPES}\n{api}extern API {} forge({}); I entry(void) {{ {} r=forge({}); return {}; }}", case.c_type, case.c_args, case.c_type, case.c_value, case.c_expected)
                    } else {
                        format!("{C_TYPES}\n{api}API {} native({}) {{ {} }} extern API I forge(void); I entry(void) {{ return forge(); }}", case.c_type, case.c_args, c_native(case))
                    };
                    let (function, image) = llvm_c_abi::build(&name.replace('/', "-"), triple, ("native.c", &c), &[], |target, layout| {
                        let mut module = module;
                        module.set_data_layout(layout);
                        CompileSession::for_module(machine.clone(), &module).unwrap()
                            .with_options(options.clone().with_object_target(Some(Arc::new(target))))
                            .compile_module(&module).unwrap()
                    });
                    assert_external_dependencies(&function, external);
                    let expected = if receiver { 1 } else { match case.name { "mixed_registers_and_stack" => 55, "mixed_aggregate" => 19, "homogeneous_float_aggregate" => 8, "wide_integer" => 20, _ => 21 } };
                    let result = execute(&function, image);
                    assert_eq!(result, expected, "{name}");
                    Outcome::Executed
                }));
            }
        }
    }
    let report = MatrixReport::new(matrix, outcomes).unwrap();
    eprintln!("{}", report.event_line().unwrap());
    assert_eq!(report.counts().executed, CASES.len() * 4, "{report:?}");
}

fn verify_variadic<M: TargetMachine + Clone>(
    machine: M,
    triple: &str,
    abi: &str,
    execute: Execute,
) {
    let mut outcomes = Vec::new();
    for (level, options) in [
        ("O0", CompileOptions::off()),
        ("O2", CompileOptions::speed(OptimizationLevel::O2)),
    ] {
        for (gp, fp) in [
            (1, 0),
            (5, 5),
            (5, 6),
            (5, 7),
            (7, 5),
            (7, 6),
            (7, 7),
            (9, 9),
        ] {
            for objects in [false, true] {
                for receiver in [true, false] {
                    let direction = if receiver {
                        "clang_calls_forge"
                    } else {
                        "forge_calls_clang"
                    };
                    let name = format!(
                        "{level}/gp{gp}-fp{fp}/{}/{direction}",
                        if objects { "objects" } else { "scalars" }
                    );
                    outcomes.push(CaseResult::observe(name.clone(), || {
                        let (module, c, expected) =
                            clang_variadic::fixture(gp, fp, objects, receiver, abi);
                        let external = module.find_function("native");
                        let (function, image) = llvm_c_abi::build(
                            &format!("{abi}-{}", name.replace('/', "-")),
                            triple,
                            ("native.c", &c),
                            &[],
                            |target, layout| {
                                let mut module = module;
                                module.set_data_layout(layout);
                                CompileSession::for_module(machine.clone(), &module)
                                    .unwrap()
                                    .with_options(
                                        options.clone().with_object_target(Some(Arc::new(target))),
                                    )
                                    .compile_module(&module)
                                    .unwrap()
                            },
                        );
                        assert_external_dependencies(&function, external);
                        assert_eq!(execute(&function, image), expected, "{name}");
                        Outcome::Executed
                    }));
                }
            }
        }
    }
    let report = MatrixReport::new(format!("clang_{abi}_variadic"), outcomes).unwrap();
    eprintln!("{}", report.event_line().unwrap());
    assert_eq!(report.counts().executed, 64, "{report:?}");
}

#[test]
fn clang_aapcs64_bidirectional() {
    forge_tests::exec::qemu_aarch64::qemu_aarch64_path().expect("独立 Clang AAPCS64 验收需要 QEMU");
    verify(
        arm64::TargetMachine::new(),
        "aarch64-none-elf",
        "aapcs64",
        execute_aarch64,
        "clang_aapcs64_bidirectional",
    );
}

#[cfg(all(any(windows, target_os = "linux"), target_arch = "x86_64"))]
#[test]
fn clang_sysv64_bidirectional() {
    verify(
        x86::TargetMachine::new(),
        "x86_64-unknown-linux-gnu",
        "sysv64",
        execute_native,
        "clang_sysv64_bidirectional",
    );
}

#[cfg(all(any(windows, target_os = "linux"), target_arch = "x86_64"))]
#[test]
fn clang_win64_bidirectional() {
    verify(
        x86::TargetMachine::new(),
        "x86_64-unknown-linux-gnu",
        "win64",
        execute_native,
        "clang_win64_bidirectional",
    );
}

#[test]
fn clang_aapcs64_variadic() {
    forge_tests::exec::qemu_aarch64::qemu_aarch64_path().expect("独立 Clang AAPCS64 验收需要 QEMU");
    verify_variadic(
        arm64::TargetMachine::new(),
        "aarch64-none-elf",
        "aapcs64",
        execute_aarch64,
    );
}

#[cfg(all(any(windows, target_os = "linux"), target_arch = "x86_64"))]
#[test]
fn clang_sysv64_variadic() {
    verify_variadic(
        x86::TargetMachine::new(),
        "x86_64-unknown-linux-gnu",
        "sysv64",
        execute_native,
    );
}

#[cfg(all(any(windows, target_os = "linux"), target_arch = "x86_64"))]
#[test]
fn clang_win64_variadic() {
    verify_variadic(
        x86::TargetMachine::new(),
        "x86_64-unknown-linux-gnu",
        "win64",
        execute_native,
    );
}

/// LP64D 的未命名浮点与聚合使用整数约定；独立 Clang 两侧不能共享 Forge 分类错误。
#[test]
fn clang_lp64d_bidirectional() {
    forge_tests::exec::qemu::qemu_riscv64_path().expect("独立 Clang LP64D 验收需要 QEMU");
    verify(
        riscv64::TargetMachine::new(),
        "riscv64-unknown-linux-gnu",
        "lp64d",
        execute_riscv64,
        "clang_lp64d_bidirectional",
    );
}

#[test]
fn clang_lp64d_variadic() {
    forge_tests::exec::qemu::qemu_riscv64_path().expect("独立 Clang LP64D 变参验收需要 QEMU");
    verify_variadic(
        riscv64::TargetMachine::new(),
        "riscv64-unknown-linux-gnu",
        "lp64d",
        execute_riscv64,
    );
}
