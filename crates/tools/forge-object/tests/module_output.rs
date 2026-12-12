//! 整模块对象的交付验证：读取对象身份，并用独立 LLVM 调用者执行最终链接结果。
use forge_codegen::{CompileOptions, CompileSession, CompiledModule, x86};
use forge_ir::{CallConvId, FuncRef};
use forge_object::target::{Architecture, BinaryFormat, Endianness};
use forge_object::{TargetConfig, compose_objects, write_module};
use object::{Object, ObjectSection, ObjectSymbol};

fn compile(source: &str, target: &TargetConfig) -> CompiledModule {
    let mut module = forge_ir_llvm::parse_module(source).unwrap();
    for function in module.iter_functions_mut() {
        function.calling_convention = CallConvId::named("win64");
    }
    CompileSession::new(x86::TargetMachine::new())
        .with_options(
            CompileOptions::off().with_object_target(Some(std::sync::Arc::new(target.clone()))),
        )
        .compile_module(&module)
        .unwrap()
}

fn source(entry: &str, value: i64) -> String {
    format!(
        r#"
        target datalayout = "e-p:64:64"
        @state = private global i64 {value}
        @cycle = private constant ptr @cycle
        @callback_{entry} = constant ptr @helper
        @external_data = external global i64
        declare i64 @external_call()
        define i64 @{entry}() {{
        entry:
            %a = call i64 @helper()
            %b = call i64 @external_call()
            %sum = add i64 %a, %b
            ret i64 %sum
        }}
        define internal i64 @helper() {{
        entry:
            %v = load i64, ptr @state
            ret i64 %v
        }}
    "#
    )
}

#[test]
fn empty_module_requires_and_preserves_captured_object_target() {
    let module = CompileSession::new(x86::TargetMachine::new())
        .compile_module(&forge_ir::Module::new())
        .unwrap();
    assert!(
        write_module(&module, &[])
            .unwrap_err()
            .to_string()
            .contains("no captured object target")
    );
    let target =
        TargetConfig::new(BinaryFormat::Elf, Architecture::Msp430, Endianness::Little).unwrap();
    let module = compile("target datalayout = \"e-p:16:16\"", &target);
    let bytes = write_module(&module, &[]).unwrap();
    let file = object::File::parse(bytes.as_slice()).unwrap();
    assert_eq!(file.architecture(), Architecture::Msp430);
    assert_eq!(file.format(), BinaryFormat::Elf);
}

#[test]
fn whole_module_keeps_sparse_ids_forward_functions_and_data_edges() {
    for format in [BinaryFormat::Coff, BinaryFormat::Elf, BinaryFormat::MachO] {
        let config = TargetConfig::new(format, Architecture::X86_64, Endianness::Little).unwrap();
        let module = compile(&source("first", 17), &config);
        assert_eq!(module.imports()[0].id, FuncRef::new(0));
        assert_eq!(module.unit("first").unwrap().id, FuncRef::new(1));
        let bytes = write_module(&module, &[]).unwrap();
        assert_eq!(bytes, write_module(&module, &[]).unwrap());
        let file = object::File::parse(bytes.as_slice()).unwrap();
        let symbols: Vec<_> = file
            .symbols()
            .filter(|s| s.name().is_ok_and(|s| !s.is_empty()))
            .collect();
        for name in [
            "first",
            "helper",
            "state",
            "cycle",
            "callback_first",
            "external_call",
            "external_data",
        ] {
            let matches: Vec<_> = symbols
                .iter()
                .filter(|s| s.name().unwrap().trim_start_matches('_') == name)
                .collect();
            assert_eq!(matches.len(), 1, "{format:?}: {name}");
            let symbol = matches[0];
            if name.starts_with("external_") {
                assert!(symbol.is_undefined());
            } else {
                assert!(symbol.is_definition());
                assert_eq!(
                    symbol.is_local(),
                    matches!(name, "helper" | "state" | "cycle")
                );
            }
        }
        let helper = symbols
            .iter()
            .find(|s| s.name().unwrap().trim_start_matches('_') == "helper")
            .unwrap();
        assert_eq!(
            helper.address()
                % u64::from(module.unit("helper").unwrap().artifact.function.alignment),
            0
        );
        assert!(
            file.sections()
                .map(|s| s.relocations().count())
                .sum::<usize>()
                >= 4
        );
        // 输入产物没有被改写成对象字段里的 addend 或全局符号名。
        assert!(
            module
                .unit("first")
                .unwrap()
                .artifact
                .function
                .relocations
                .iter()
                .any(|r| matches!(r.symbol, forge_codegen::SymbolRef::Function(_)))
        );
    }
}

#[test]
fn private_names_and_zero_local_ids_stay_separate_across_objects() {
    let config =
        TargetConfig::new(BinaryFormat::Elf, Architecture::X86_64, Endianness::Little).unwrap();
    let a = write_module(&compile(&source("first", 17), &config), &[]).unwrap();
    let b = write_module(&compile(&source("second", 39), &config), &[]).unwrap();
    let bytes = compose_objects(&config, &[&a, &b]).unwrap();
    let file = object::File::parse(bytes.as_slice()).unwrap();
    for name in ["helper", "state", "cycle"] {
        let matches: Vec<_> = file.symbols().filter(|s| s.name() == Ok(name)).collect();
        assert_eq!(matches.len(), 2);
        assert!(matches.iter().all(|s| s.is_local()));
        assert_ne!(matches[0].section_index(), matches[1].section_index());
    }
}

#[test]
fn data_only_modules_support_narrow_and_big_endian_targets() {
    for (arch, bits, endian) in [
        (Architecture::Msp430, 16u32, Endianness::Little),
        (Architecture::I386, 32u32, Endianness::Little),
        (Architecture::PowerPc, 32u32, Endianness::Big),
    ] {
        let order = if endian == Endianness::Little {
            "e"
        } else {
            "E"
        };
        let target = TargetConfig::new(BinaryFormat::Elf, arch, endian).unwrap();
        let module = compile(
            &format!(
                r#"target datalayout = "{order}-p:{bits}:{bits}" @a = private constant ptr @b @b = private constant ptr @a"#
            ),
            &target,
        );
        let bytes = write_module(&module, &[]).unwrap();
        let file = object::File::parse(bytes.as_slice()).unwrap();
        assert_eq!(file.architecture(), arch);
        assert_eq!(file.endianness(), endian);
        let section = file.section_by_name(".data.rel.ro").unwrap();
        assert_eq!(section.size(), u64::from(bits / 8 * 2));
        assert_eq!(section.relocations().count(), 2);
    }
}

#[test]
fn named_instruction_fields_require_explicit_tables_and_failed_exports_can_retry() {
    use forge_abi_model::LinkFormat;
    let mut ir = forge_ir_llvm::parse_module(
        r#"target datalayout = "e-p:64:64"
        declare i64 @external_call()
        define i64 @caller() { entry: %v = call i64 @external_call() ret i64 %v }"#,
    )
    .unwrap();
    for function in ir.iter_functions_mut() {
        function.calling_convention = CallConvId::named("aapcs64");
    }
    let session = CompileSession::new(forge_codegen::arm64::TargetMachine::new())
        .with_options(CompileOptions::off());
    let compile = |target: &TargetConfig, format: LinkFormat, encoding| {
        let mut abi = (**session.context().abi_registry()).clone();
        let mut binding = abi.binding("arm64", "aapcs64").unwrap().clone();
        binding.link.clear();
        if let Some(encoding) = encoding {
            binding
                .link
                .insert(format.as_str().into(), [("call26".into(), encoding)].into());
        }
        abi.insert_binding(binding).unwrap();
        let context = (**session.context())
            .clone()
            .with_abi_registry(std::sync::Arc::new(abi));
        CompileSession::from_context(std::sync::Arc::new(context))
            .with_options(
                CompileOptions::off().with_object_target(Some(std::sync::Arc::new(target.clone()))),
            )
            .compile_module(&ir)
            .unwrap()
    };
    for (format, link_format, rtype) in [
        (
            BinaryFormat::Elf,
            LinkFormat::Elf,
            object::elf::R_AARCH64_CALL26.0,
        ),
        (
            BinaryFormat::Coff,
            LinkFormat::Coff,
            u32::from(object::pe::IMAGE_REL_ARM64_BRANCH26.0),
        ),
    ] {
        let target = TargetConfig::new(format, Architecture::Aarch64, Endianness::Little).unwrap();
        let module = compile(&target, link_format, None);
        let missing = write_module(&module, &[]).unwrap_err();
        assert!(missing.to_string().contains("call26"), "{missing}");
        let module = compile(
            &target,
            link_format,
            Some(forge_abi_model::LinkEncoding::Native {
                rtype,
                clear_bits: vec![forge_abi_model::LinkBitRange {
                    start: 0,
                    width: 26,
                }],
            }),
        );
        let unit = module.unit("caller").unwrap();
        // arm64 谱在 `[machine.text].function_align` 声明 16B：对象/JIT 布局按
        // lcm(编码宽度 4, 函数对齐 16) = 16 落实（此前缺省 1 ⇒ 与编码宽度同为 4）。
        assert_eq!(unit.artifact.function.alignment, 16);
        assert!(std::sync::Arc::ptr_eq(
            &unit.artifact.object_link,
            module.object_link()
        ));
        let before = unit.artifact.function.code.clone();
        if format == BinaryFormat::Coff {
            // 名字已解析、定义与布局均已完成，最终应用记录时才发现格式载体越界。
            let bad = compile(
                &target,
                link_format,
                Some(forge_abi_model::LinkEncoding::Native {
                    rtype: u32::MAX,
                    clear_bits: vec![],
                }),
            );
            assert!(
                write_module(&bad, &[])
                    .unwrap_err()
                    .to_string()
                    .contains("u16")
            );
        }
        let bytes = write_module(&module, &[]).unwrap();
        assert_eq!(bytes, write_module(&module, &[]).unwrap());
        let file = object::File::parse(bytes.as_slice()).unwrap();
        let text = file.section_by_name(".text").unwrap();
        assert!(text.align() >= 4);
        let (offset, reloc) = text.relocations().next().unwrap();
        let word = u32::from_le_bytes(
            text.data().unwrap()[offset as usize..offset as usize + 4]
                .try_into()
                .unwrap(),
        );
        assert_eq!(word, 0x9400_0000, "清空立即数位域时必须保留 BL opcode");
        assert_eq!(
            reloc.flags(),
            match format {
                BinaryFormat::Elf => object::RelocationFlags::Elf {
                    r_type: object::elf::R_AARCH64_CALL26
                },
                _ => object::RelocationFlags::Coff {
                    typ: object::pe::IMAGE_REL_ARM64_BRANCH26
                },
            }
        );
        assert_eq!(unit.artifact.function.code, before);
    }
}

#[test]
fn riscv_calls_keep_native_instruction_relocations_and_require_explicit_tables() {
    check_riscv_calls(
        forge_codegen::riscv64::TargetMachine::new(),
        "riscv64",
        "lp64d",
        64,
        Architecture::Riscv64,
    );
    check_riscv_calls(
        forge_codegen::riscv32::TargetMachine::new(),
        "riscv32",
        "ilp32d",
        32,
        Architecture::Riscv32,
    );
}

fn check_riscv_calls<M: forge_codegen::TargetMachine>(
    machine: M,
    isa: &str,
    conv: &str,
    bits: u16,
    arch: Architecture,
) {
    let source = format!(
        r#"target datalayout = "e-p:{bits}:{bits}"
        declare i{bits} @external_call()
        define i{bits} @caller() {{ entry: %v = call i{bits} @external_call() ret i{bits} %v }}"#
    );
    let mut ir = forge_ir_llvm::parse_module(&source).unwrap();
    for function in ir.iter_functions_mut() {
        function.calling_convention = CallConvId::named(conv);
    }
    let session = CompileSession::new(machine);
    for missing in [false, true] {
        let target = TargetConfig::new(BinaryFormat::Elf, arch, Endianness::Little).unwrap();
        let mut abi = (**session.context().abi_registry()).clone();
        if missing {
            let mut binding = abi.binding(isa, conv).unwrap().clone();
            binding.link.clear();
            abi.insert_binding(binding).unwrap();
        }
        let context = (**session.context())
            .clone()
            .with_abi_registry(std::sync::Arc::new(abi));
        let module = CompileSession::from_context(std::sync::Arc::new(context))
            .with_options(
                CompileOptions::off().with_object_target(Some(std::sync::Arc::new(target))),
            )
            .compile_module(&ir)
            .unwrap();
        let function = module.function("caller").unwrap();
        assert_eq!(function.relocations.len(), 2);
        let [high, low] = function.relocations.as_slice() else {
            unreachable!()
        };
        assert_eq!(high.reloc.as_str(), "pcrel_hi");
        assert_eq!(low.reloc.as_str(), "pcrel_lo");
        assert_eq!(low.offset, high.offset + 4, "分配后两条调用指令仍须连续");
        assert_eq!(high.symbol, low.symbol);
        assert!(matches!(high.symbol, forge_codegen::SymbolRef::Function(_)));
        let before = function.code.clone();
        if missing {
            // 同一有效目标缺少链接声明必须在出口拒绝，不能退回会覆盖 opcode 的整数。
            let error = write_module(&module, &[]).unwrap_err();
            assert!(error.to_string().contains("pcrel_hi"), "{error}");
            continue;
        }
        let bytes = write_module(&module, &[]).unwrap();
        let file = object::File::parse(bytes.as_slice()).unwrap();
        let text = file.section_by_name(".text").unwrap();
        let relocations: Vec<_> = text.relocations().collect();
        assert_eq!(relocations.len(), 2);
        let (offset, relocation) = &relocations[0];
        assert_eq!(
            relocation.flags(),
            object::RelocationFlags::Elf {
                r_type: object::elf::R_RISCV_PCREL_HI20
            }
        );
        let offset = usize::try_from(*offset).unwrap();
        let word = u32::from_le_bytes(text.data().unwrap()[offset..offset + 4].try_into().unwrap());
        assert_eq!(word, 0x0000_0097, "AUIPC ra 必须保留 opcode 和 rd");
        let word = u32::from_le_bytes(
            text.data().unwrap()[offset + 4..offset + 8]
                .try_into()
                .unwrap(),
        );
        assert_eq!(word, 0x0000_80e7, "JALR ra,ra 必须保留 opcode、rd 和 rs1");
        assert_eq!(relocation.addend(), 0);
        assert_eq!(relocations[1].0, relocations[0].0 + 4);
        assert_eq!(
            relocations[1].1.flags(),
            object::RelocationFlags::Elf {
                r_type: object::elf::R_RISCV_PCREL_LO12_I
            }
        );
        assert_eq!(
            relocations[1].1.addend(),
            0,
            "低位 addend 由 AUIPC 锚点恢复，不能重复补偿 PC"
        );
        assert_eq!(function.code, before, "导出不得改写编译产物");
    }
}

#[test]
fn late_failure_does_not_modify_compiled_input_or_later_exports() {
    let target =
        TargetConfig::new(BinaryFormat::Coff, Architecture::X86_64, Endianness::Little).unwrap();
    let module = compile(&source("first", 17), &target);
    let before = write_module(&module, &[]).unwrap();
    let invalid = forge_object::DebugSection {
        name: ".debug_info".into(),
        data: vec![0; 8],
        relocations: vec![forge_object::DebugRelocation::address(0, 8, "absent", 0)],
    };
    assert!(write_module(&module, &[invalid]).is_err());
    assert_eq!(write_module(&module, &[]).unwrap(), before);
    let good = forge_object::DebugSection {
        name: ".debug_info".into(),
        data: vec![0; 8],
        relocations: vec![forge_object::DebugRelocation::address(0, 8, "first", 0)],
    };
    let bytes = write_module(&module, &[good]).unwrap();
    let file = object::File::parse(bytes.as_slice()).unwrap();
    assert_eq!(
        file.section_by_name(".debug_info")
            .unwrap()
            .relocations()
            .count(),
        1
    );
}

#[test]
#[cfg(all(windows, target_arch = "x86_64"))]
fn independent_caller_executes_two_modules_with_private_names_and_callbacks() {
    use std::process::Command;
    let target =
        TargetConfig::new(BinaryFormat::Coff, Architecture::X86_64, Endianness::Little).unwrap();
    let a = write_module(&compile(&source("first", 17), &target), &[]).unwrap();
    let b = write_module(&compile(&source("second", 39), &target), &[]).unwrap();
    let bytes = compose_objects(&target, &[&a, &b]).unwrap();
    let dir =
        std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../../target/tmp/module-objects");
    std::fs::create_dir_all(&dir).unwrap();
    let dir = dir.canonicalize().unwrap();
    let object = dir.join("module.obj");
    std::fs::write(&object, bytes).unwrap();
    let caller = dir.join("caller.rs");
    std::fs::write(
        &caller,
        r#"
        #[unsafe(no_mangle)] pub extern "C" fn external_call() -> i64 { 5 }
        #[unsafe(no_mangle)] pub static external_data: i64 = 7;
        unsafe extern "C" {
            fn first() -> i64;
            fn second() -> i64;
            static callback_first: unsafe extern "C" fn() -> i64;
            static callback_second: unsafe extern "C" fn() -> i64;
        }
        fn main() { unsafe {
            assert_eq!(first(), 22); assert_eq!(second(), 44);
            assert_eq!(callback_first(), 17); assert_eq!(callback_second(), 39);
        }}
    "#,
    )
    .unwrap();
    let exe = dir.join("caller.exe");
    let out = Command::new("rustc")
        .current_dir(&dir)
        .arg(caller)
        .args(["--edition=2024", "-C", "panic=abort", "-C"])
        .arg(format!("link-arg={}", object.display()))
        .arg("-o")
        .arg(&exe)
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "independent rustc failed ({}): stdout={} stderr={}",
        out.status,
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
    let out = Command::new(exe).output().unwrap();
    assert!(
        out.status.success(),
        "independent caller failed ({}): stdout={} stderr={}",
        out.status,
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
}
