//! 重定位模式贯通请求、ISA 选择、插件响应和 JIT 地址槽。
use forge_codegen::{
    CompileInput, CompileOptions, CompileResources, CompileSession, ErasedCompiler,
    FunctionRequest, MachineCompiler, RelocKind, RelocationModel,
    object::{Architecture, BinaryFormat, Endianness, TargetConfig},
    plugin_abi, x86,
};
#[path = "relocation_model/macho_imports/mod.rs"]
mod macho_imports;

use forge_ir::FuncRef;
use std::sync::Arc;

fn options(model: RelocationModel, format: BinaryFormat) -> CompileOptions {
    CompileOptions::off()
        .with_relocation_model(model)
        .with_object_target(Some(Arc::new(
            TargetConfig::new(format, Architecture::X86_64, Endianness::Little).unwrap(),
        )))
}

fn source() -> forge_ir::Module {
    forge_ir_llvm_parser::parse_module(
        "@value = external global i64 define win64 ptr @address() { entry: ret ptr @value }",
    )
    .unwrap()
}

#[test]
fn fixed_address_fields_preserve_register_extension_and_displacement() {
    use forge_ir::{PhysReg, RegClass};
    for (register, expected) in [
        (0, [0x48, 0x8b, 0x05, 0xfc, 0xff, 0xff, 0xff]),
        (13, [0x4c, 0x8b, 0x2d, 0xfc, 0xff, 0xff, 0xff]),
    ] {
        let instruction = x86::Inst::MovGotAddr {
            dst: x86::Reg::from_index(register, RegClass::GPR(64)),
            disp: -4,
        };
        assert_eq!(x86::encode(&instruction).unwrap(), expected);
        let (decoded, length) = x86::decode(&expected).unwrap();
        assert_eq!(length, expected.len());
        assert_eq!(x86::encode(&decoded).unwrap(), expected);
    }
}

#[test]
fn requested_mode_selects_real_elf_got_or_static_address() {
    let module = source();
    for (model, kind) in [
        (RelocationModel::Static, RelocKind::absolute(8)),
        (RelocationModel::Pic, RelocKind::got_relative(4, -4)),
    ] {
        let compiled = CompileSession::new(x86::TargetMachine::new())
            .with_options(options(model, BinaryFormat::Elf))
            .compile_module(&module)
            .unwrap();
        let function = &compiled.iter_units().next().unwrap().artifact.function;
        assert_eq!(function.target.relocation_model(), model);
        assert_eq!(function.relocations.len(), 1);
        assert_eq!(function.relocations[0].kind, kind);
        let relocation = &function.relocations[0];
        let prefix = &function.code[..relocation.offset];
        if model == RelocationModel::Pic {
            // 分配器可选任意目标寄存器；固定寻址位和操作码必须保持 GOT 读取形态。
            let bytes = &prefix[prefix.len() - 3..];
            assert_eq!(bytes[0] & !4, 0x48);
            assert_eq!(bytes[1], 0x8b);
            assert_eq!(bytes[2] & 0xc7, 0x05);
        } else {
            let bytes = &prefix[prefix.len() - 2..];
            assert_eq!(bytes[0] & !1, 0x48);
            assert_eq!(bytes[1] & 0xf8, 0xb8);
        }
    }
}

#[test]
fn aarch64_pic_preserves_slot_and_page_base_through_plugin_and_object() {
    use forge_codegen::{AddressBase, RelocationTarget, arm64};
    use object::{Object, ObjectSection};
    let module = forge_ir_llvm_parser::parse_module(
        "@value = external global i64 define aapcs64 ptr @address() { entry: ret ptr @value }",
    )
    .unwrap();
    let target =
        TargetConfig::new(BinaryFormat::Elf, Architecture::Aarch64, Endianness::Little).unwrap();
    let options = CompileOptions::off()
        .with_relocation_model(RelocationModel::Pic)
        .with_object_target(Some(Arc::new(target)));
    let compiled = CompileSession::new(arm64::TargetMachine::new())
        .with_options(options.clone())
        .compile_module(&module)
        .unwrap();
    let body = &compiled.iter_units().next().unwrap().artifact.function;
    assert_eq!(body.relocations.len(), 2);
    let expected = [
        RelocKind::address(
            4,
            RelocationTarget::Got,
            AddressBase::Relative {
                adjustment: 0,
                page_bits: 12,
            },
        ),
        RelocKind::address(4, RelocationTarget::Got, AddressBase::Absolute),
    ];
    // ADRP与LDR引用同一符号身份，只有计算基准不同；不能在插件传输中丢掉页粒度。
    assert_eq!(
        body.relocations.iter().map(|r| r.kind).collect::<Vec<_>>(),
        expected
    );
    assert_eq!(body.relocations[0].symbol, body.relocations[1].symbol);
    let request = plugin_abi::encode_request(
        &module,
        FuncRef::new(0),
        &options,
        &forge_abi::builtin::registry().unwrap(),
    )
    .unwrap();
    let response = plugin_abi::compile(
        arm64::TargetMachine::new(),
        &request,
        forge_codegen::CancellationToken::new(),
    )
    .unwrap();
    let decoded = plugin_abi::decode_compiled(response.bytes()).unwrap();
    assert_eq!(
        decoded
            .function
            .relocations
            .iter()
            .map(|r| r.kind)
            .collect::<Vec<_>>(),
        expected
    );
    let bytes = forge_object::write_module(&compiled, &[]).unwrap();
    let object = object::File::parse(bytes.as_slice()).unwrap();
    let relocations: Vec<_> = object
        .sections()
        .flat_map(|s| s.relocations().map(|(_, r)| r.flags()).collect::<Vec<_>>())
        .collect();
    // 编号取自AAELF64公开表；对象层只消费目标链接声明，不按架构名选择。
    assert!(relocations.contains(&object::RelocationFlags::Elf {
        r_type: object::elf::RelocationType(311)
    }));
    assert!(relocations.contains(&object::RelocationFlags::Elf {
        r_type: object::elf::RelocationType(312)
    }));
}

#[test]
fn aarch64_got_fields_encode_cross_page_borrow_and_slot_offset() {
    use forge_codegen::{AddressBase, Relocation, RelocationTarget, SymbolRef, arm64};
    use forge_isa_runtime::relocation::apply;
    for (target, site, adrp) in [
        (0x2ab0, 0x1ffc, 0xb0000000u32),
        (0x1ab0, 0x2ffc, 0xf0ffffe0),
    ] {
        let mut code = [0x90000000u32.to_le_bytes(), 0xf9400000u32.to_le_bytes()].concat();
        for (offset, base, name) in [
            (
                0,
                AddressBase::Relative {
                    adjustment: 0,
                    page_bits: 12,
                },
                "got_page21",
            ),
            (4, AddressBase::Absolute, "got_lo12"),
        ] {
            let record = Relocation {
                offset,
                kind: RelocKind::address(4, RelocationTarget::Got, base),
                endian: forge_ir::Endianness::Little,
                reloc: name.into(),
                symbol: SymbolRef::named("value"),
                addend: 0,
            };
            apply(
                &mut code,
                &record,
                target,
                site,
                Some(&arm64::RelocPatcherImpl),
            )
            .unwrap();
        }
        // 独立A64编码结果：ADRP为正/负一页，LDR页内0xab0按8字节槽缩放。
        assert_eq!(
            code,
            [adrp.to_le_bytes(), 0xf9455800u32.to_le_bytes()].concat()
        );
    }
}

#[test]
fn plugin_roundtrip_keeps_mode_and_rejects_a_response_for_another_request() {
    let module = source();
    let compiler = MachineCompiler::new(Arc::new(x86::TargetMachine::new()));
    let abi = forge_abi::builtin::registry().unwrap();
    let link = abi.link_tables(compiler.isa()).unwrap();
    let resources = CompileResources::default();
    for model in [RelocationModel::Static, RelocationModel::Pic] {
        let config = options(model, BinaryFormat::Elf);
        let frame = plugin_abi::encode_request(&module, FuncRef::new(0), &config, &abi).unwrap();
        assert_eq!(
            plugin_abi::decode_request(&frame)
                .unwrap()
                .options
                .relocation_model(),
            model
        );
        let output = plugin_abi::compile(
            x86::TargetMachine::new(),
            &frame,
            forge_codegen::CancellationToken::new(),
        )
        .unwrap();
        let artifact = plugin_abi::decode_compiled(output.bytes()).unwrap();
        let request = FunctionRequest {
            input: CompileInput::Module {
                module: &module,
                entry: FuncRef::new(0),
            },
            options: &config,
            abi: &abi,
            resources: &resources,
        };
        request
            .validate_artifact(compiler.isa(), &link, &artifact)
            .unwrap();
        let wrong = config
            .clone()
            .with_relocation_model(if model == RelocationModel::Pic {
                RelocationModel::Static
            } else {
                RelocationModel::Pic
            });
        assert!(
            FunctionRequest {
                options: &wrong,
                ..request
            }
            .validate_artifact(compiler.isa(), &link, &artifact)
            .is_err()
        );
    }
}

#[test]
fn unsupported_pic_format_does_not_fall_back_to_absolute_code() {
    assert!(
        CompileSession::new(x86::TargetMachine::new())
            .with_options(options(RelocationModel::Pic, BinaryFormat::MachO))
            .compile_module(&source())
            .is_err()
    );
    let compiled = CompileSession::new(x86::TargetMachine::new())
        .with_options(options(RelocationModel::Pic, BinaryFormat::Coff))
        .compile_module(&source())
        .unwrap();
    assert_eq!(
        compiled
            .iter_units()
            .next()
            .unwrap()
            .artifact
            .function
            .relocations[0]
            .kind,
        RelocKind::absolute(8)
    );
}

#[cfg(all(feature = "jit", target_arch = "x86_64", target_os = "windows"))]
#[test]
fn elf_pic_jit_loads_slot_contents_and_keeps_each_module_private_identity() {
    use forge_codegen::CompileContext;
    use forge_codegen::jit::JitLoader;
    let context = Arc::new(CompileContext::new(
        Arc::new(x86::TargetMachine::new()),
        CompileOptions::off().with_relocation_model(RelocationModel::Pic),
    ));
    let mut jit = JitLoader::from_context(context.clone());
    let mut transaction = jit.link_session();
    for (name, value) in [("first", 17), ("second", 39)] {
        let module = forge_ir_llvm_parser::parse_module(&format!(
            "@value = internal global i64 {value} define win64 i64 @{name}() {{ entry: %v = load i64, ptr @value ret i64 %v }}"
        )).unwrap();
        transaction
            .add(
                CompileSession::from_context(context.clone())
                    .compile_module(&module)
                    .unwrap(),
            )
            .unwrap();
    }
    transaction.finish().unwrap();
    for (name, value) in [("first", 17), ("second", 39)] {
        let function = jit.bind::<extern "C" fn() -> i64>(name).unwrap();
        // 安全性：本机 win64 契约已校验，代码和私有数据由装载器保活。
        assert_eq!(unsafe { function.call() }, value);
    }
}
