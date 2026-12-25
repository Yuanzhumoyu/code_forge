//! 外部函数地址必须在执行地址空间中产生；完整模块与独立 LLVM 提供者分别验收。
use code_forge::backend::{
    CompileOptions, CompileSession, CompiledFunction, TargetMachine, arm64, riscv64,
};
use code_forge::ir::Endianness;
use code_forge::prelude::*;
use forge_test_model::{CaseResult, MatrixReport, Outcome};
use forge_tests::exec::image::ImageFunction;
use forge_tests::jit_matrix::{CASES, Execution, Runner, run_case};
use object::{Object, ObjectSection, ObjectSegment, ObjectSymbol};
use std::path::Path;
use std::process::Command;

fn report(name: &str, cases: Vec<CaseResult>) {
    let report = MatrixReport::new(name, cases).unwrap();
    eprintln!("{}", report.event_line().unwrap());
    assert_eq!(report.counts().executed, report.cases.len(), "{report:?}");
}

fn module_callback<M: TargetMachine>(machine: fn() -> M, execution: fn() -> Execution, name: &str) {
    let case = CASES
        .iter()
        .find(|c| c.name == "call_indirect_external")
        .unwrap();
    let cases = [
        CompileOptions::off(),
        CompileOptions::speed(OptimizationLevel::O2),
    ]
    .into_iter()
    .enumerate()
    .map(|(level, options)| {
        let runner = Runner {
            machine,
            options,
            execution: execution(),
        };
        CaseResult {
            name: format!("level{level}/external_callback"),
            outcome: run_case(&runner, case),
        }
    })
    .collect();
    report(name, cases);
}

#[test]
fn aarch64_complete_modules_deliver_external_callback_addresses() {
    forge_tests::exec::qemu_aarch64::qemu_aarch64_path().expect("外部回调验收需要 AArch64 QEMU");
    module_callback(
        arm64::TargetMachine::new,
        || Execution::External(Box::new(forge_tests::exec::executor::QemuAarch64Executor)),
        "aarch64_module_callbacks",
    );
}

#[test]
fn riscv64_complete_modules_deliver_external_callback_addresses() {
    forge_tests::exec::qemu::qemu_riscv64_path().expect("外部回调验收需要 RISC-V QEMU");
    module_callback(
        riscv64::TargetMachine::new,
        || Execution::External(Box::new(forge_tests::exec::executor::QemuRiscv64Executor)),
        "riscv64_module_callbacks",
    );
}

#[cfg(all(windows, target_arch = "x86_64"))]
#[test]
fn native_complete_modules_deliver_external_callback_addresses() {
    module_callback(
        code_forge::backend::x86::TargetMachine::new,
        || Execution::Native,
        "native_module_callbacks",
    );
}

#[cfg(all(windows, target_arch = "x86_64"))]
extern "C" fn llvm_add42(value: i64) -> i64 {
    value + 42
}

#[cfg(all(windows, target_arch = "x86_64"))]
#[test]
fn native_llvm_callback_keeps_the_host_address_space_requirement() {
    use forge_tests::jit_matrix::{Case, CaseKind, Requirement};
    let case = Case {
        name: "host_llvm_callback",
        requirements: &[Requirement::HostAddressSpace],
        kind: CaseKind::Module(
            |module, _providers| {
                // 该函数由测试工具链的 LLVM 后端编译；仅匹配本机调用域才能执行其地址。
                let mut b = FunctionBuilder::new(
                    "entry",
                    TypeContext::new(),
                    FunctionSignature::new(&[], &[TypeId::I64]),
                );
                b.create_entry_block();
                let pointer = b.constant(llvm_add42 as *const () as usize as u64);
                let pointer = b.inttoptr(pointer, TypeId::PTR);
                let value = b.constant(20i64);
                let result = b.call_indirect(pointer, &[value], &[TypeId::I64]);
                b.ret(&result);
                module.add_function(b.finish().unwrap())
            },
            62,
        ),
    };
    let mut cases = Vec::new();
    for (level, options) in [
        CompileOptions::off(),
        CompileOptions::speed(OptimizationLevel::O2),
    ]
    .into_iter()
    .enumerate()
    {
        let runner = Runner {
            machine: code_forge::backend::x86::TargetMachine::new,
            options,
            execution: Execution::Native,
        };
        cases.push(CaseResult {
            name: format!("level{level}/host_llvm"),
            outcome: run_case(&runner, &case),
        });
    }
    report("native_llvm_callback", cases);
    // 同一真实宿主指针夹具移交客体时必须先拒绝，不能因新增模块集合而丢掉边界。
    let runner = Runner {
        machine: riscv64::TargetMachine::new,
        options: CompileOptions::off(),
        execution: Execution::External(Box::new(forge_tests::exec::executor::QemuRiscv64Executor)),
    };
    assert!(
        matches!(run_case(&runner, &case), Outcome::Unsupported { reason }
        if reason.contains("宿主地址空间"))
    );
}

type MixedExecutor = fn(&[ImageFunction<'_>], u32, &[u64]) -> Result<u64, String>;

struct LlvmProfile {
    name: &'static str,
    triple: &'static str,
    architecture: object::Architecture,
    execute: MixedExecutor,
}

fn llvm(directory: &Path, label: &str, tool: &str, args: &[&str]) -> String {
    let command = forge_test_model::tools::llvm(tool);
    let output = Command::new(&command)
        .args(args)
        .current_dir(directory)
        .output()
        .unwrap();
    std::fs::write(
        directory.join(format!("{label}.log")),
        format!(
            "{command:?} {args:?}\n{}\n{}\n{}",
            output.status,
            String::from_utf8_lossy(&output.stdout),
            String::from_utf8_lossy(&output.stderr)
        ),
    )
    .unwrap();
    assert!(
        output.status.success(),
        "{label}: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    String::from_utf8(output.stdout).unwrap()
}

fn llvm_callback(
    profile: &LlvmProfile,
    level: &str,
    caller: &CompiledFunction,
) -> CompiledFunction {
    let nonce = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_nanos();
    let directory = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../../target/tmp/external-callbacks")
        .join(format!(
            "{}-{nonce}-{}-{level}",
            std::process::id(),
            profile.name
        ));
    std::fs::create_dir_all(&directory).unwrap();
    let directory = directory.canonicalize().unwrap();
    std::fs::write(
        directory.join("callback.c"),
        "typedef long long I; typedef I (*Callback)(I);\n\
         static I add42(I value) { return value + 42; }\n\
         Callback callback_address(void) { return add42; }\n",
    )
    .unwrap();
    // 独立链接器先解析提供者内部地址；禁止遗漏的数据/GOT，使整个载荷可一起重定位。
    std::fs::write(
        directory.join("callback.ld"),
        "SECTIONS { . = 0; .text : { *(.text.callback_address) *(.text*) *(.rodata*) }\n\
         .unmapped : { *(.got*) *(.data*) *(.bss*) }\n\
         ASSERT(SIZEOF(.unmapped) == 0, \"callback requires additional storage\")\n\
         /DISCARD/ : { *(.eh_frame*) *(.comment*) *(.note*) } }\n",
    )
    .unwrap();
    llvm(&directory, "identity", "clang", &["--version"]);
    llvm(
        &directory,
        "compile",
        "clang",
        &[
            "-target",
            profile.triple,
            level,
            "-ffreestanding",
            "-fno-stack-protector",
            "-fno-unwind-tables",
            "-fno-asynchronous-unwind-tables",
            "-fno-addrsig",
            "-ffunction-sections",
            "-fPIC",
            "-c",
            "callback.c",
            "-o",
            "callback.o",
        ],
    );
    llvm(
        &directory,
        "link",
        "ld.lld",
        &[
            "-T",
            "callback.ld",
            "-e",
            "callback_address",
            "--no-relax",
            "callback.o",
            "-o",
            "callback.elf",
        ],
    );
    llvm(
        &directory,
        "disassembly",
        "llvm-objdump",
        &["-d", "callback.elf"],
    );
    let bytes = std::fs::read(directory.join("callback.elf")).unwrap();
    let object = object::File::parse(bytes.as_slice()).unwrap();
    assert_eq!(object.architecture(), profile.architecture);
    assert_eq!(
        if object.is_64() { 64 } else { 32 },
        caller.target.pointer_bits()
    );
    assert_eq!(
        object.is_little_endian(),
        caller.target.endian() == Endianness::Little
    );
    let section = object.section_by_name(".text").unwrap();
    let entry = object
        .symbols()
        .find(|s| s.name().ok() == Some("callback_address"))
        .unwrap();
    assert_eq!(entry.address(), section.address());
    let code = section.data().unwrap().to_vec();
    assert!(!code.is_empty());
    // 使用 ELF 实际装载对齐，保持 ADRP 等页相对地址的关系；不按宿主指针宽度猜布局。
    let alignment = object
        .segments()
        .map(|segment| segment.align())
        .max()
        .unwrap();
    let alignment = u32::try_from(alignment.max(section.align())).unwrap();
    assert!(alignment.is_power_of_two());
    CompiledFunction {
        code_size: code.len(),
        code,
        alignment,
        relocations: vec![],
        line_entries: vec![],
        cfi: None,
        stack_objects: vec![],
        target: caller.target.clone(),
    }
}

fn foreign_callback<M: TargetMachine>(machine: fn() -> M, profile: LlvmProfile) {
    let source = "declare ptr @callback_address()\n\
        define i64 @entry(i64 %input) { entry:\n\
            %callback = call ptr @callback_address()\n\
            %result = call i64 %callback(i64 %input)\n\
            ret i64 %result\n\
        }";
    let mut cases = Vec::new();
    for (level, options) in [
        ("-O0", CompileOptions::off()),
        ("-O2", CompileOptions::speed(OptimizationLevel::O2)),
    ] {
        let module = forge_ir_llvm::parse_module(source).unwrap();
        let import = module.find_function("callback_address").unwrap();
        let entry = module.find_function("entry").unwrap();
        let compiled = CompileSession::new(machine())
            .with_options(options)
            .compile_module(&module)
            .unwrap();
        let caller = &compiled.unit("entry").unwrap().artifact;
        assert!(
            caller
                .function
                .relocations
                .iter()
                .any(|r| r.symbol == code_forge::SymbolRef::Function(import))
        );
        let provider = llvm_callback(&profile, level, &caller.function);
        let functions = [
            ImageFunction::Compiled {
                id: entry.index(),
                artifact: caller,
            },
            ImageFunction::Code {
                id: import.index(),
                code: &provider,
                patcher: None,
            },
        ];
        for input in [20i64, -42, 0x1234_5678_9000_0000, -0x0123_4567_8900_0000] {
            let result = (profile.execute)(&functions, entry.index(), &[input as u64]);
            let outcome = match result {
                Ok(value) if value == input.wrapping_add(42) as u64 => Outcome::Executed,
                Ok(value) => Outcome::Failed {
                    reason: format!("input={input}, result={value:#x}"),
                },
                Err(reason) => Outcome::Failed { reason },
            };
            cases.push(CaseResult {
                name: format!("{level}/{input}"),
                outcome,
            });
        }
    }
    report(profile.name, cases);
}

#[test]
fn aarch64_indirect_callbacks_execute_independent_llvm_code() {
    forge_tests::exec::qemu_aarch64::qemu_aarch64_path()
        .expect("LLVM 外部回调验收需要 AArch64 QEMU");
    foreign_callback(
        arm64::TargetMachine::new,
        LlvmProfile {
            name: "aarch64_llvm_callbacks",
            triple: "aarch64-unknown-linux-gnu",
            architecture: object::Architecture::Aarch64,
            execute: forge_tests::exec::qemu_aarch64::exec_aarch64_mixed,
        },
    );
}

#[test]
fn riscv64_indirect_callbacks_execute_independent_llvm_code() {
    forge_tests::exec::qemu::qemu_riscv64_path().expect("LLVM 外部回调验收需要 RISC-V QEMU");
    foreign_callback(
        riscv64::TargetMachine::new,
        LlvmProfile {
            name: "riscv64_llvm_callbacks",
            triple: "riscv64-unknown-linux-gnu",
            architecture: object::Architecture::Riscv64,
            execute: forge_tests::exec::qemu::exec_riscv64_mixed,
        },
    );
}
