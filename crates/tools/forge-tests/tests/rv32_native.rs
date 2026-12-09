//! 真正的 RV32 编译、正式 ELF32 对象出口、LLVM 链接与系统客体执行。
//! C 侧独立选择 ILP32D 参数／返回位置；O0/O2 和两个调用方向都必须执行。
use code_forge::backend::{CompileOptions, CompileSession, riscv32};
use code_forge::prelude::*;
use forge_test_model::{CaseResult, MatrixReport, Outcome};

#[path = "common/llvm_c_abi.rs"]
mod llvm_c_abi;

#[path = "common/rv32_variadic.rs"]
mod rv32_variadic;

fn check_frame(function: &code_forge::backend::CompiledFunction) {
    let cfi = function
        .cfi
        .as_ref()
        .expect("RV32 编译产物必须携带实际帧展开事件");
    cfi.validate(function.code.len() as u64)
        .expect("CFI 必须覆盖本次发射的合法 PC 范围");
    assert_eq!(
        (
            cfi.entry.stack_register,
            cfi.entry.return_register,
            cfi.entry.return_bytes
        ),
        (2, 1, 4)
    );
    for operation in cfi.rows.iter().flat_map(|(_, operations)| operations) {
        if let code_forge::backend::CfiOp::SaveReg {
            register,
            bytes,
            register_bytes,
            ..
        } = operation
        {
            // psABI 的整数列只有 XLEN 位；D 浮点列保留完整 64 位，不能与 GPR 保存槽混用。
            let expected = if *register < 32 { 4 } else { 8 };
            assert_eq!((*bytes, *register_bytes), (expected, expected));
        }
    }
}

struct Case {
    name: &'static str,
    c_type: &'static str,
    c_args: &'static str,
    c_value: &'static str,
    check: &'static str,
    native_body: &'static str,
    receiver: &'static str,
    sender: &'static str,
    expected: u64,
}

const CASES: &[Case] = &[
    Case {
        name: "integer_registers_and_stack",
        c_type: "int",
        c_args: "int a,int b,int c,int d,int e,int f,int g,int h,int i",
        c_value: "1,2,3,4,5,6,7,8,9",
        check: "r==45",
        native_body: "return a+b+c+d+e+f+g+h+i;",
        receiver: "define i32 @forge(i32 %a,i32 %b,i32 %c,i32 %d,i32 %e,i32 %f,i32 %g,i32 %h,i32 %i) { entry: %ab=add i32 %a,%b %abc=add i32 %ab,%c %abcd=add i32 %abc,%d %abcde=add i32 %abcd,%e %abcdef=add i32 %abcde,%f %abcdefg=add i32 %abcdef,%g %abcdefgh=add i32 %abcdefg,%h %r=add i32 %abcdefgh,%i ret i32 %r }",
        sender: "declare i32 @native(i32,i32,i32,i32,i32,i32,i32,i32,i32) define i64 @forge() { entry: %r=call i32 @native(i32 1,i32 2,i32 3,i32 4,i32 5,i32 6,i32 7,i32 8,i32 9) %wide=zext i32 %r to i64 ret i64 %wide }",
        expected: 45,
    },
    Case {
        name: "two_word_integer",
        c_type: "U",
        c_args: "U v",
        c_value: "0x1122334455667788ULL",
        check: "r==0x1122334455667788ULL",
        native_body: "return v;",
        receiver: "define i64 @forge(i64 %v) { entry: ret i64 %v }",
        sender: "declare i64 @native(i64) define i64 @forge() { entry: %r=call i64 @native(i64 1234605616436508552) ret i64 %r }",
        expected: 0x1122_3344_5566_7788,
    },
    Case {
        name: "double_integer_fields",
        c_type: "Mixed",
        c_args: "Mixed v",
        c_value: "(Mixed){7.0,11}",
        check: "r.f==7.0 && r.i==11",
        native_body: "return v;",
        receiver: "define { double,i32 } @forge({ double,i32 } %v) { entry: ret { double,i32 } %v }",
        sender: "declare { double,i32 } @native({ double,i32 }) define i64 @forge() { entry: %f=sitofp i32 7 to double %a=insertvalue { double,i32 } undef,double %f,0 %v=insertvalue { double,i32 } %a,i32 11,1 %r=call { double,i32 } @native({ double,i32 } %v) %rf=extractvalue { double,i32 } %r,0 %ri=extractvalue { double,i32 } %r,1 %fi=fptosi double %rf to i32 %sum=add i32 %fi,%ri %wide=zext i32 %sum to i64 ret i64 %wide }",
        expected: 18,
    },
    Case {
        name: "indirect_aggregate",
        c_type: "Big",
        c_args: "Big v",
        c_value: "(Big){3,7,11}",
        check: "r.a==3 && r.b==7 && r.c==11",
        native_body: "return v;",
        receiver: "define { i32,i32,i32 } @forge({ i32,i32,i32 } %v) { entry: ret { i32,i32,i32 } %v }",
        sender: "declare { i32,i32,i32 } @native({ i32,i32,i32 }) define i64 @forge() { entry: %a=insertvalue { i32,i32,i32 } undef,i32 3,0 %b=insertvalue { i32,i32,i32 } %a,i32 7,1 %v=insertvalue { i32,i32,i32 } %b,i32 11,2 %r=call { i32,i32,i32 } @native({ i32,i32,i32 } %v) %x=extractvalue { i32,i32,i32 } %r,0 %y=extractvalue { i32,i32,i32 } %r,1 %z=extractvalue { i32,i32,i32 } %r,2 %xy=add i32 %x,%y %sum=add i32 %xy,%z %wide=zext i32 %sum to i64 ret i64 %wide }",
        expected: 21,
    },
];

#[test]
fn clang_ilp32d_bidirectional_executes_in_rv32_system() {
    forge_tests::exec::qemu_riscv32::qemu_riscv32_path().expect("RV32 验收需要 QEMU_RISCV32／PATH");
    let mut outcomes = Vec::new();
    for (level, options) in [
        ("O0", CompileOptions::off()),
        ("O2", CompileOptions::speed(OptimizationLevel::O2)),
    ] {
        for case in CASES {
            for receiver in [true, false] {
                let name = format!(
                    "{level}/{}/{}",
                    case.name,
                    if receiver {
                        "clang_calls_forge"
                    } else {
                        "forge_calls_clang"
                    }
                );
                outcomes.push(CaseResult::observe(name.clone(), || {
                    let source = format!("target triple = \"riscv32gc-unknown-none-elf\"\n{}", if receiver { case.receiver } else { case.sender })
                        .replace("define ", "define ilp32d ").replace("declare ", "declare ilp32d ").replace("call ", "call ilp32d ");
                    let module = forge_ir_llvm_parser::parse_module(&source).unwrap();
                    let c = if receiver {
                        format!("typedef unsigned long long U; typedef struct {{ double f; int i; }} Mixed; typedef struct {{ int a,b,c; }} Big; extern {ty} forge({args}); __attribute__((section(\".text.entry\"))) U entry(void) {{ {ty} r=forge({value}); return {check}; }}", ty=case.c_type,args=case.c_args,value=case.c_value,check=case.check)
                    } else {
                        format!("typedef unsigned long long U; typedef struct {{ double f; int i; }} Mixed; typedef struct {{ int a,b,c; }} Big; {ty} native({args}) {{ {body} }} extern U forge(void); __attribute__((section(\".text.entry\"))) U entry(void) {{ return forge(); }}",ty=case.c_type,args=case.c_args,body=case.native_body)
                    };
                    let (function, image) = llvm_c_abi::build(&name.replace('/', "-"), "riscv32-unknown-none-elf", ("entry.c", &c), &["-march=rv32imafd", "-mabi=ilp32d"], |target, layout| {
                        let mut module = module;
                        module.set_data_layout(layout);
                        CompileSession::for_module(riscv32::TargetMachine::new(), &module).unwrap()
                            .with_options(options.clone().with_object_target(Some(std::sync::Arc::new(target)))).compile_module(&module).unwrap()
                    });
                    check_frame(&function);
                    image.verify_frame(&function);
                    let elf = image.rv32_elf();
                    assert_eq!(elf[4], 1, "不能以 ELF64 替代 32 位执行");
                    let actual = forge_tests::exec::qemu_riscv32::exec_elf(&elf).unwrap();
                    assert_eq!(actual, if receiver { 1 } else { case.expected }, "{name}");
                    Outcome::Executed
                }));
            }
        }
    }
    let report = MatrixReport::new("clang-ilp32d", outcomes).unwrap();
    eprintln!("{}", report.event_line().unwrap());
    assert_eq!(report.counts().executed, CASES.len() * 4, "{report:?}");
}

#[test]
fn clang_ilp32d_variadic_executes_in_rv32_system() {
    forge_tests::exec::qemu_riscv32::qemu_riscv32_path()
        .expect("RV32 变参验收需要 QEMU_RISCV32／PATH");
    let mut outcomes = Vec::new();
    for (level, options) in [
        ("O0", CompileOptions::off()),
        ("O2", CompileOptions::speed(OptimizationLevel::O2)),
    ] {
        // 1/5 个固定参数制造偶数寄存器对齐空洞；7 个触发小对象的寄存器／栈拆分；
        // 9 个使固定前缀也进入栈。随后参数不得重新回到已经耗尽的寄存器池。
        for gp in [1, 5, 7, 9] {
            for receiver in [true, false] {
                let name = format!(
                    "{level}/gp{gp}/{}",
                    if receiver {
                        "clang_calls_forge"
                    } else {
                        "forge_calls_clang"
                    }
                );
                outcomes.push(CaseResult::observe(name.clone(), || {
                    let (module, c, expected) = rv32_variadic::fixture(gp, receiver);
                    let (function, image) = llvm_c_abi::build(
                        &format!("variadic-{}", name.replace('/', "-")),
                        "riscv32-unknown-none-elf",
                        ("entry.c", &c),
                        &["-march=rv32imafd", "-mabi=ilp32d"],
                        |target, layout| {
                            let mut module = module;
                            module.set_data_layout(layout);
                            CompileSession::for_module(riscv32::TargetMachine::new(), &module)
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
                    check_frame(&function);
                    image.verify_frame(&function);
                    assert_eq!(
                        forge_tests::exec::qemu_riscv32::exec_elf(&image.rv32_elf()).unwrap(),
                        expected,
                        "{name}"
                    );
                    Outcome::Executed
                }));
            }
        }
    }
    let report = MatrixReport::new("clang-ilp32d-variadic", outcomes).unwrap();
    eprintln!("{}", report.event_line().unwrap());
    assert_eq!(report.counts().executed, 16, "{report:?}");
}
