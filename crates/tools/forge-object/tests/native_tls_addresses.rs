//! Forge 取址代码由独立汇编器、ELF 解析器和系统链接器核对；执行证据另行记录。
use forge_codegen::{CompileOptions, CompileSession, CompiledModule, arm64, x86};
use forge_object::target::{Architecture, BinaryFormat, Endianness};
use forge_object::{TargetConfig, write_module};
use forge_test_model::tools::llvm as tool;
use object::{Object, ObjectSection, ObjectSymbol};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::Arc;

const MODELS: [&str; 4] = [
    "general_dynamic",
    "local_dynamic",
    "initial_exec",
    "local_exec",
];

#[derive(Clone, Copy)]
enum TestTarget {
    X86_64,
    Aarch64,
}

fn compile(target: TestTarget, models: &[&str], shared: bool) -> CompiledModule {
    // LD 所需的本模块绑定在定义中明确声明；四个函数仍引用同一个 TLS 身份。
    // protected 允许外部 LLVM 消费者解析同一符号，同时保持 LD 对定义模块的绑定。
    let visibility = if shared { "protected" } else { "hidden" };
    let convention = match target {
        TestTarget::X86_64 => "sysv64",
        TestTarget::Aarch64 => "aapcs64",
    };
    // 初始化的前置 TLS 数据让 DTPREL/TPREL 超过一页；只测偏移零会漏掉 HI12 移位错误。
    // 长转义初值直接经过公共解析入口，不再由测试事后替换结构初值绕过词法器。
    let mut source = format!(
        "@forge_tls_padding = thread_local hidden global [8192 x i8] c\"{}\"\n\
         @forge_tls_state = thread_local {visibility} global i64 17\n",
        "\\01".repeat(8192),
    );
    for model in models {
        source.push_str(&format!(
            "define {convention} ptr @forge_tls_{model}() {{ entry: %p = tls_addr ptr @forge_tls_state, {model}\n ret ptr %p\n }}\n"
        ));
    }
    if matches!(target, TestTarget::X86_64) && (models == MODELS.as_slice() || shared) {
        // 额外入口用 Win64 保存义务，内部解析器仍须按 SysV64 调用；Linux 驱动也执行它。
        source.push_str(
            "define win64 ptr @forge_tls_win64_dynamic() { entry: ret ptr @forge_tls_state\n }\n",
        );
    }
    let module = forge_ir_llvm_parser::parse_module(&source).unwrap();
    compile_module(target, &module)
}

fn compile_module(target: TestTarget, module: &forge_ir::Module) -> CompiledModule {
    let architecture = match target {
        TestTarget::X86_64 => Architecture::X86_64,
        TestTarget::Aarch64 => Architecture::Aarch64,
    };
    let object_target =
        TargetConfig::new(BinaryFormat::Elf, architecture, Endianness::Little).unwrap();
    let options = CompileOptions::off().with_object_target(Some(Arc::new(object_target)));
    match target {
        TestTarget::X86_64 => CompileSession::new(x86::TargetMachine::new())
            .with_options(options)
            .compile_module(module)
            .unwrap(),
        TestTarget::Aarch64 => CompileSession::new(arm64::TargetMachine::new())
            .with_options(options)
            .compile_module(module)
            .unwrap(),
    }
}

#[test]
fn backend_objects_keep_tls_symbol_native_types_and_resolver_identity() {
    check_native_records(
        TestTarget::X86_64,
        [vec![19, 4], vec![20, 4, 21], vec![22], vec![23]],
    );
}

#[test]
fn aarch64_objects_keep_page_low_fields_and_local_dynamic_module_identity() {
    // 同一位置语义可占据不同指令位段，独立 ABI 类型号必须逐件保留。
    check_native_records(
        TestTarget::Aarch64,
        [
            vec![562, 563, 564, 569],
            vec![562, 563, 564, 569, 528, 530],
            vec![541, 542],
            vec![549, 551],
        ],
    );
}

fn check_native_records(target: TestTarget, expected_types: [Vec<u32>; 4]) {
    for (model, expected) in MODELS.into_iter().zip(expected_types) {
        let bytes = write_module(&compile(target, &[model], false), &[]).unwrap();
        let file = object::File::parse(bytes.as_slice()).unwrap();
        let tls = file
            .symbols()
            .find(|s| s.name() == Ok("forge_tls_state"))
            .unwrap();
        assert_eq!(tls.kind(), object::SymbolKind::Tls);
        let text = file.section_by_name(".text").unwrap();
        let records: Vec<_> = text.relocations().collect();
        let types: Vec<_> = records
            .iter()
            .map(|(_, r)| match r.flags() {
                object::RelocationFlags::Elf { r_type } => r_type.0,
                _ => panic!("需要 ELF 原生类型号"),
            })
            .collect();
        assert_eq!(types, expected, "{model}");
        for (_, record) in records {
            let object::RelocationTarget::Symbol(index) = record.target() else {
                panic!("符号身份")
            };
            let symbol = file.symbol_by_index(index).unwrap();
            if symbol.name() == Ok("__tls_get_addr") {
                assert!(symbol.is_undefined());
                assert_ne!(symbol.kind(), object::SymbolKind::Tls);
            } else if symbol.name() == Ok("_TLS_MODULE_BASE_") {
                assert!(symbol.is_undefined());
                assert_eq!(symbol.kind(), object::SymbolKind::Tls);
            } else {
                assert_eq!(symbol.name(), Ok("forge_tls_state"));
                assert_eq!(symbol.kind(), object::SymbolKind::Tls);
            }
        }
    }
}

fn run(directory: &Path, name: &str, args: &[&str], label: &str, success: bool) {
    run_tool(directory, &tool(name), args, label, success);
}

fn run_tool(directory: &Path, program: &Path, args: &[&str], label: &str, success: bool) {
    let result = Command::new(program)
        .args(args)
        .current_dir(directory)
        .output()
        .unwrap();
    std::fs::write(directory.join(format!("{label}.stdout")), &result.stdout).unwrap();
    std::fs::write(directory.join(format!("{label}.stderr")), &result.stderr).unwrap();
    assert_eq!(
        result.status.success(),
        success,
        "{label}: {}",
        String::from_utf8_lossy(&result.stderr)
    );
}

fn oracle_directory() -> PathBuf {
    let nonce = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_nanos();
    let directory = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../../../target/forge-native-tls-oracle")
        .join(format!("{}-{nonce}", std::process::id()));
    std::fs::create_dir_all(&directory).unwrap();
    directory
}

fn compare_reference(
    folder: &Path,
    compiled: &CompiledModule,
    start: usize,
    end: usize,
    model: &str,
) {
    let bytes = std::fs::read(folder.join("reference.o")).unwrap();
    let reference = object::File::parse(bytes.as_slice()).unwrap();
    let text = reference.section_by_name(".text").unwrap();
    let body = &compiled.iter_units().next().unwrap().artifact.function;
    assert_eq!(
        &body.code[start..end],
        text.data().unwrap(),
        "{model} 指令字节"
    );
    // 同时比较原生类型和 addend，避免仅编码相同占位零值就宣称链接语义一致。
    let generated = std::fs::read(folder.join("forge.o")).unwrap();
    let generated = object::File::parse(generated.as_slice()).unwrap();
    let records = |section: object::Section<'_, '_>| {
        section
            .relocations()
            .map(|(offset, r)| (offset, r.flags(), r.addend()))
            .collect::<Vec<_>>()
    };
    let actual: Vec<_> = records(generated.section_by_name(".text").unwrap())
        .into_iter()
        .map(|(offset, flags, addend)| (offset - start as u64, flags, addend))
        .collect();
    assert_eq!(actual, records(text), "{model} 重定位");
}

#[test]
fn llvm_assembler_and_linker_confirm_distinct_model_sequences() {
    let directory = oracle_directory();
    for (model, assembly, prefix) in [
        (
            "general_dynamic",
            ".byte 0x66\nleaq forge_tls_state@TLSGD(%rip), %rdi\n.word 0x6666\nrex64\ncallq __tls_get_addr@PLT\n",
            4,
        ),
        (
            "local_dynamic",
            "leaq forge_tls_state@TLSLD(%rip), %rdi\ncallq __tls_get_addr@PLT\nleaq forge_tls_state@DTPOFF(%rax), %rax\n",
            3,
        ),
        (
            "initial_exec",
            "movabsq %fs:0, %rax\naddq forge_tls_state@GOTTPOFF(%rip), %rax\n",
            14,
        ),
        (
            "local_exec",
            "movabsq %fs:0, %rax\nleaq forge_tls_state@TPOFF(%rax), %rax\n",
            14,
        ),
    ] {
        let folder = directory.join(model);
        std::fs::create_dir(&folder).unwrap();
        let compiled = compile(TestTarget::X86_64, &[model], false);
        let body = &compiled.iter_units().next().unwrap().artifact.function;
        let start = body.relocations[0].offset - prefix;
        let end = body.relocations.last().unwrap().offset + 4;
        std::fs::write(
            folder.join("forge.o"),
            write_module(&compiled, &[]).unwrap(),
        )
        .unwrap();
        std::fs::write(folder.join("reference.s"), format!(".text\n{assembly}.section .tdata,\"awT\",@progbits\n.globl forge_tls_state\n.hidden forge_tls_state\n.type forge_tls_state,@object\nforge_tls_state: .quad 17\n")).unwrap();
        run(
            &folder,
            "clang",
            &[
                "--target=x86_64-unknown-linux-gnu",
                "-c",
                "reference.s",
                "-o",
                "reference.o",
            ],
            "assemble",
            true,
        );
        compare_reference(&folder, &compiled, start, end, model);
        let shared = model != "local_exec";
        run(
            &folder,
            "ld.lld",
            &["-shared", "--no-relax", "forge.o", "-o", "library.so"],
            "shared-link",
            shared,
        );
        if !shared {
            let error = std::fs::read_to_string(folder.join("shared-link.stderr")).unwrap();
            assert!(error.contains("R_X86_64_TPOFF32"), "{error}");
        }
    }
}

fn gnu_aarch64_tool(name: &str) -> PathBuf {
    // 模块基址 TLSDESC 加 DTPREL 需要 GNU 链接器支持；工具目录由调用方配置。
    let filename = format!("aarch64-linux-gnu-{name}{}", std::env::consts::EXE_SUFFIX);
    std::env::var_os("FORGE_AARCH64_GNU_BIN").map_or_else(
        || filename.clone().into(),
        |dir| {
            let directory = PathBuf::from(dir);
            let linux = directory.join(&filename);
            if linux.is_file() {
                linux
            } else {
                directory.join(format!(
                    "aarch64-none-elf-{name}{}",
                    std::env::consts::EXE_SUFFIX
                ))
            }
        },
    )
}

#[test]
fn gnu_aarch64_assembler_and_linker_confirm_four_distinct_models() {
    let directory = oracle_directory();
    for (model, assembly, prefix) in [
        (
            "general_dynamic",
            "adrp x0, :tlsdesc:forge_tls_state\nldr x1, [x0, :tlsdesc_lo12:forge_tls_state]\nadd x0, x0, :tlsdesc_lo12:forge_tls_state\n.tlsdesccall forge_tls_state\nblr x1\nmrs x1, tpidr_el0\nadd x0, x0, x1\n",
            0,
        ),
        // LD 描述符解析的是模块起点；独立 DTPREL 保留变量的模块内偏移。
        (
            "local_dynamic",
            "adrp x0, :tlsdesc:_TLS_MODULE_BASE_\nldr x1, [x0, :tlsdesc_lo12:_TLS_MODULE_BASE_]\nadd x0, x0, :tlsdesc_lo12:_TLS_MODULE_BASE_\n.tlsdesccall _TLS_MODULE_BASE_\nblr x1\nmrs x1, tpidr_el0\nadd x0, x0, x1\nadd x0, x0, :dtprel_hi12:forge_tls_state, lsl #12\nadd x0, x0, :dtprel_lo12_nc:forge_tls_state\n",
            0,
        ),
        // IE 对照索引取址；后续线程指针读取及地址相加由后端回归和 Linux 执行另验。
        (
            "initial_exec",
            "adrp x0, :gottprel:forge_tls_state\nldr x0, [x0, :gottprel_lo12:forge_tls_state]\n",
            0,
        ),
        (
            "local_exec",
            "mrs x0, tpidr_el0\nadd x0, x0, :tprel_hi12:forge_tls_state, lsl #12\nadd x0, x0, :tprel_lo12_nc:forge_tls_state\n",
            4,
        ),
    ] {
        let folder = directory.join(model);
        std::fs::create_dir(&folder).unwrap();
        let compiled = compile(TestTarget::Aarch64, &[model], false);
        let body = &compiled.iter_units().next().unwrap().artifact.function;
        let start = body.relocations[0].offset - prefix;
        let end = body.relocations.last().unwrap().offset
            + if model == "general_dynamic" { 12 } else { 4 };
        std::fs::write(
            folder.join("forge.o"),
            write_module(&compiled, &[]).unwrap(),
        )
        .unwrap();
        std::fs::write(folder.join("reference.s"), format!(".text\n{assembly}.section .tdata,\"awT\",@progbits\n.globl forge_tls_state\n.hidden forge_tls_state\n.type forge_tls_state,@object\nforge_tls_state: .quad 17\n")).unwrap();
        run_tool(
            &folder,
            &gnu_aarch64_tool("as"),
            &["reference.s", "-o", "reference.o"],
            "assemble",
            true,
        );
        compare_reference(&folder, &compiled, start, end, model);
        if model != "local_exec" {
            run_tool(
                &folder,
                &gnu_aarch64_tool("ld"),
                &["-shared", "forge.o", "-o", "library.so"],
                "shared-link",
                true,
            );
        } else {
            // LE 属于主程序；GNU 接受 LE 共享对象不能作为运行时有效性证明。
            run(
                &folder,
                "ld.lld",
                &["-shared", "forge.o", "-o", "invalid-library.so"],
                "shared-link",
                false,
            );
            let error = std::fs::read_to_string(folder.join("shared-link.stderr")).unwrap();
            assert!(error.contains("R_AARCH64_TLSLE"), "{error}");
            run_tool(
                &folder,
                &gnu_aarch64_tool("ld"),
                &["-e", "forge_tls_local_exec", "forge.o", "-o", "executable"],
                "executable-link",
                true,
            );
        }
    }
}

#[test]
fn executable_fixture_exports_all_four_forge_address_functions() {
    export_fixture(
        TestTarget::X86_64,
        "FORGE_NATIVE_TLS_ADDRESS_OUTPUT",
        "FORGE_NATIVE_TLS_SHARED_OUTPUT",
    );
}

#[test]
fn aarch64_fixture_exports_four_executable_models_and_three_shared_models() {
    export_fixture(
        TestTarget::Aarch64,
        "FORGE_NATIVE_TLS_AARCH64_ADDRESS_OUTPUT",
        "FORGE_NATIVE_TLS_AARCH64_SHARED_OUTPUT",
    );
}

fn export_fixture(target: TestTarget, executable_env: &str, shared_env: &str) {
    // 可选出口供独立 Linux 驱动消费；本测试本身只验收对象交付，不算机器执行。
    let bytes = write_module(&compile(target, &MODELS, false), &[]).unwrap();
    let file = object::File::parse(bytes.as_slice()).unwrap();
    let state = file
        .symbols()
        .find(|s| s.name() == Ok("forge_tls_state"))
        .unwrap();
    assert!(state.address() >= 8192, "必须实际覆盖高12位线程偏移");
    for model in MODELS {
        let name = format!("forge_tls_{model}");
        assert!(
            file.symbols()
                .any(|s| s.name() == Ok(name.as_str()) && !s.is_undefined())
        );
    }
    if let Some(output) = std::env::var_os(executable_env) {
        let path = PathBuf::from(output);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, bytes).unwrap();
    }
    // LE 只能属于主程序；共享库交付 GD/LD/IE 及跨约定入口，动态调用不得被主程序松弛。
    // GNU 在同一链接单元看到 IE 会把 GD 松弛为 IE；AArch64 把 IE 消费者独立交付，
    // 仍引用同一 TLS 符号，使共享库的 GD/LD 解析器调用能被真实执行验收。
    let models = if matches!(target, TestTarget::Aarch64) {
        &MODELS[..2]
    } else {
        &MODELS[..3]
    };
    let shared = write_module(&compile(target, models, true), &[]).unwrap();
    let file = object::File::parse(shared.as_slice()).unwrap();
    let symbol = file
        .symbols()
        .find(|s| s.name() == Ok("forge_tls_state"))
        .unwrap();
    assert!(
        matches!(symbol.flags(), object::SymbolFlags::Elf { st_other, .. }
        if st_other == object::elf::STV_PROTECTED.into())
    );
    if let Some(output) = std::env::var_os(shared_env) {
        let path = PathBuf::from(output);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, shared).unwrap();
    }
    if matches!(target, TestTarget::Aarch64) {
        let module = forge_ir_llvm_parser::parse_module(
            "@forge_tls_state = external thread_local global i64\n\
             define aapcs64 ptr @forge_tls_initial_exec() { entry: %p = tls_addr ptr @forge_tls_state, initial_exec\n ret ptr %p\n }"
        ).unwrap();
        let bytes = write_module(&compile_module(target, &module), &[]).unwrap();
        let file = object::File::parse(bytes.as_slice()).unwrap();
        let state = file
            .symbols()
            .find(|s| s.name() == Ok("forge_tls_state"))
            .unwrap();
        assert!(state.is_undefined());
        assert_eq!(state.kind(), object::SymbolKind::Tls);
        if let Some(output) = std::env::var_os("FORGE_NATIVE_TLS_AARCH64_IE_OUTPUT") {
            std::fs::write(output, bytes).unwrap();
        }
    }
}
