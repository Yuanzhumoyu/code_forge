//! 人工损坏编译产物，验证链接错误发生在发布点之前。
#![cfg(target_arch = "x86_64")]
use super::*;
use crate::{CompileOptions, CompileSession, RelocKind, Relocation, x86};

fn unit(name: &str) -> crate::CompiledUnit {
    unit_with_layout(name, None)
}

fn unit_with_layout(name: &str, layout: Option<forge_ir::DataLayout>) -> crate::CompiledUnit {
    let mut source =
        forge_ir_llvm_parser::parse_module(&format!("define i64 @{name}() {{ entry: ret i64 7 }}"))
            .unwrap();
    // 非宿主布局也必须在编译请求中交付，不能事后只改签名目标破坏精确契约。
    if let Some(layout) = layout {
        source.types.borrow_mut().data_layout = layout;
    }
    source.get_function_mut(FuncRef::new(0)).calling_convention =
        forge_ir::CallConvId::named(if cfg!(windows) { "win64" } else { "sysv64" });
    CompileSession::new(x86::TargetMachine::new())
        .with_options(CompileOptions::off())
        .compile_module(&source)
        .unwrap()
        .into_parts()
        .functions
        .pop()
        .unwrap()
}

#[test]
fn compiled_entry_alignment_controls_final_addresses_and_rejects_zero() {
    let mut jit = JitLoader::new(x86::TargetMachine::new());
    let mut invalid = unit("aligned");
    invalid.artifact.function.alignment = 0;
    assert!(jit.install(CompiledModule::single(invalid)).is_err());
    assert!(jit.modules.is_empty());
    // 同一映射有不同入口要求，也包括非二次幂；不能只对齐映射基址。
    let mut transaction = jit.link_session();
    for (name, alignment) in [("aligned", 256), ("odd", 13), ("large", 8192)] {
        let mut function = unit(name);
        function.artifact.function.alignment = alignment;
        transaction.add(CompiledModule::single(function)).unwrap();
    }
    transaction.finish().unwrap();
    for (name, alignment) in [("aligned", 256), ("odd", 13), ("large", 8192)] {
        assert_eq!(jit.get_ptr(name).unwrap() as usize % alignment, 0);
        let function = jit.bind::<extern "C" fn() -> i64>(name).unwrap();
        // SAFETY: 夹具只有已验证本机 ABI 的常量返回，代码与装载器仍存活。
        assert_eq!(unsafe { function.call() }, 7);
    }
}

#[test]
fn invalid_local_references_never_fall_back_to_external_names() {
    for reference in [
        SymbolRef::Function(FuncRef::new(99)),
        SymbolRef::Global(forge_ir::GlobalId::new(0)),
    ] {
        let mut function = unit("invalid");
        function.artifact.function.relocations.push(Relocation {
            endian: forge_ir::Endianness::Little,
            offset: 0,
            kind: RelocKind::absolute(1),
            symbol: reference,
            reloc: Default::default(),
            addend: 0,
        });
        let mut jit = JitLoader::new(x86::TargetMachine::new());
        jit.set_symbol_resolver(|_| panic!("module identity must never reach name resolver"));
        let err = jit.install(CompiledModule::single(function)).unwrap_err();
        assert!(
            err.to_string().contains("unresolved JIT reference"),
            "{err}"
        );
        assert!(jit.modules.is_empty());
        assert!(jit.compiled.is_empty());
    }
}

#[test]
fn tls_relocations_fail_before_external_resolution_or_publication() {
    use forge_ir::TlsRelocationKind as T;
    for kind in [
        T::ThreadOffset,
        T::ModuleOffset,
        T::GotThreadOffset,
        T::GotDynamicIndex,
        T::GotModuleIndex,
        T::GotDescriptor,
        T::DescriptorCall,
    ] {
        let mut function = unit("tls_unavailable");
        function.artifact.function.relocations.push(Relocation {
            offset: 0,
            kind: RelocKind::Tls {
                width: 1,
                kind,
                relative: false,
                adjustment: 0,
            },
            endian: forge_ir::Endianness::Little,
            symbol: SymbolRef::named("missing_tls"),
            reloc: "tls".into(),
            addend: 0,
        });
        let mut jit = JitLoader::new(x86::TargetMachine::new());
        // 缺失名字也必须先报告 TLS 能力；普通解析器绝不能观察这一请求。
        jit.set_symbol_resolver(|_| panic!("TLS 不进入普通地址解析器"));
        let error = jit.install(CompiledModule::single(function)).unwrap_err();
        assert!(error.to_string().contains("[cap:TLS]"), "{error}");
        assert!(jit.modules.is_empty());
        assert!(jit.compiled.is_empty());
        assert!(jit.get_ptr("tls_unavailable").is_none());
    }
}

#[test]
fn code_relocation_uses_external_resolver_and_failed_fields_never_publish() {
    // 夹具使用 x86 mov rax, imm64; ret，把解析结果作为整数返回，绝不解引用。
    for invalid_offset in [false, true] {
        let mut function = unit("address");
        function.artifact.function.code = vec![0x48, 0xb8, 0, 0, 0, 0, 0, 0, 0, 0, 0xc3];
        function.artifact.function.code_size = function.artifact.function.code.len();
        function.artifact.function.relocations = vec![Relocation {
            endian: forge_ir::Endianness::Little,
            offset: if invalid_offset { usize::MAX } else { 2 },
            kind: RelocKind::absolute(8),
            symbol: SymbolRef::named("opaque"),
            reloc: Default::default(),
            addend: 0,
        }];
        let mut jit = JitLoader::new(x86::TargetMachine::new());
        jit.set_symbol_resolver(|name| (name == "opaque").then_some(0x1234_5678));
        let result = jit.install(CompiledModule::single(function));
        if invalid_offset {
            assert!(
                result
                    .unwrap_err()
                    .to_string()
                    .contains("exceeds function code")
            );
            assert!(jit.get_ptr("address").is_none());
            assert!(jit.modules.is_empty());
        } else {
            result.unwrap();
            let function = jit.bind::<extern "C" fn() -> i64>("address").unwrap();
            // SAFETY: 此夹具只返回常量，不读写外部内存，遵守本机无参数整数返回 ABI。
            assert_eq!(unsafe { function.call() }, 0x1234_5678);
        }
    }
}

#[test]
fn local_absolute_address_uses_each_installation_base() {
    let mut addresses = Vec::new();
    let mut jit = JitLoader::new(x86::TargetMachine::new());
    jit.set_symbol_resolver(|_| panic!("local code must not reach external resolver"));
    for name in ["local_first", "local_second"] {
        let mut function = unit(name);
        function.artifact.function.code = vec![0x48, 0xb8, 0, 0, 0, 0, 0, 0, 0, 0, 0xc3];
        function.artifact.function.code_size = function.artifact.function.code.len();
        function.artifact.function.relocations = vec![Relocation {
            endian: forge_ir::Endianness::Little,
            offset: 2,
            kind: RelocKind::ABS8,
            symbol: SymbolRef::CodeOffset(10),
            reloc: Default::default(),
            addend: 1,
        }];
        jit.install(CompiledModule::single(function)).unwrap();
        let expected = jit.get_ptr(name).unwrap() as u64 + 11;
        let bound = jit.bind::<extern "C" fn() -> i64>(name).unwrap();
        // SAFETY: mov/ret 只返回本函数地址加偏移，不解引用，也不依赖其他模块。
        assert_eq!(unsafe { bound.call() } as u64, expected);
        addresses.push(expected);
    }
    assert_ne!(addresses[0], addresses[1]);
    let mut invalid = unit("local_invalid");
    invalid.artifact.function.relocations = vec![Relocation {
        endian: forge_ir::Endianness::Little,
        offset: 0,
        kind: RelocKind::ABS8,
        symbol: SymbolRef::CodeOffset(u64::MAX),
        reloc: Default::default(),
        addend: 0,
    }];
    assert!(jit.install(CompiledModule::single(invalid)).is_err());
    assert!(jit.get_ptr("local_invalid").is_none());
}

#[test]
fn got_slots_use_target_pointer_bytes_endian_and_fail_before_publication() {
    for width in [1u32, 2, 3, 4, 8] {
        for endian in [forge_ir::Endianness::Little, forge_ir::Endianness::Big] {
            let mut layout = forge_ir::DataLayout::default();
            layout.pointer_layout.insert(0, (width, 1));
            layout.endianness = endian;
            let mut function = unit_with_layout("got", Some(layout));
            // 指令字段仍是小端，GOT 内容使用独立的目标数据端序；本测试只读取
            // 已链接字节，不执行这些异构布局下的机器码。
            function.artifact.function.code = vec![0x48, 0x8b, 0x05, 0, 0, 0, 0, 0xc3];
            function.artifact.function.code_size = 8;
            function.artifact.function.relocations = vec![Relocation {
                offset: 3,
                kind: RelocKind::got_relative(4, -4),
                endian: forge_ir::Endianness::Little,
                reloc: "got_pc32".into(),
                symbol: SymbolRef::named("external"),
                addend: 0,
            }];
            function.artifact.relocations = crate::RelocationCapability::Integer;
            let mut jit = JitLoader::new(x86::TargetMachine::new());
            jit.register_external("external", 0x73).unwrap();
            jit.install(CompiledModule::single(function)).unwrap();
            let code = &jit.function("got").unwrap().code;
            let displacement = i32::from_le_bytes(code[3..7].try_into().unwrap());
            let slot = (jit.get_ptr("got").unwrap() as usize as i128 + 7 + i128::from(displacement))
                as usize;
            // 安全性：GOT 槽位于本测试安装并保活的映射内，指针字段宽度已验证。
            let bytes = unsafe { std::slice::from_raw_parts(slot as *const u8, width as usize) };
            let mut expected = vec![0; width as usize];
            expected[if endian == forge_ir::Endianness::Little {
                0
            } else {
                width as usize - 1
            }] = 0x73;
            assert_eq!(bytes, expected);
        }
    }
    let mut layout = forge_ir::DataLayout::default();
    layout.pointer_layout.insert(0, (1, 1));
    let mut function = unit_with_layout("overflow", Some(layout));
    function.artifact.function.relocations = vec![Relocation {
        offset: 0,
        kind: RelocKind::got_relative(1, 0),
        endian: forge_ir::Endianness::Little,
        reloc: "".into(),
        symbol: SymbolRef::named("external"),
        addend: 0,
    }];
    function.artifact.relocations = crate::RelocationCapability::Integer;
    let mut jit = JitLoader::new(x86::TargetMachine::new());
    jit.register_external("external", 256).unwrap();
    assert!(jit.install(CompiledModule::single(function)).is_err());
    assert!(jit.modules.is_empty());
    assert!(jit.get_ptr("overflow").is_none());
}

#[test]
fn page_and_absolute_got_fields_share_one_slot_in_the_final_mapping() {
    use crate::{AddressBase, RelocationTarget};
    let mut function = unit_with_layout("got_page", None);
    // 不执行占位机器码；足够长的代码让槽跨过至少一页，独立核对实际装载地址。
    function.artifact.function.code = vec![0; 4096];
    function.artifact.function.code_size = 4096;
    function.artifact.function.relocations = [
        AddressBase::Relative {
            adjustment: 0,
            page_bits: 12,
        },
        AddressBase::Absolute,
    ]
    .into_iter()
    .enumerate()
    .map(|(index, base)| Relocation {
        offset: index * 8,
        kind: RelocKind::address(8, RelocationTarget::Got, base),
        endian: forge_ir::Endianness::Little,
        reloc: "".into(),
        symbol: SymbolRef::named("external"),
        addend: 0,
    })
    .collect();
    function.artifact.relocations = crate::RelocationCapability::Integer;
    let mut jit = JitLoader::new(x86::TargetMachine::new());
    jit.register_external("external", 0x73).unwrap();
    jit.install(CompiledModule::single(function)).unwrap();
    let entry = jit.get_ptr("got_page").unwrap() as usize as u64;
    let code = &jit.function("got_page").unwrap().code;
    let difference = i64::from_le_bytes(code[..8].try_into().unwrap());
    let slot = u64::from_le_bytes(code[8..16].try_into().unwrap());
    assert_eq!(
        i128::from(difference),
        i128::from(slot & !0xfff) - i128::from(entry & !0xfff)
    );
    assert!(difference >= 4096);
    // 安全性：同一已发布映像拥有槽，完整目标指针宽度及字段范围在装载时已验证。
    assert_eq!(
        unsafe { std::ptr::read_unaligned(slot as usize as *const u64) },
        0x73
    );
}

#[test]
fn relocation_encoding_is_independent_of_ir_data_endianness_and_pointer_width() {
    use forge_ir::Endianness::{Big, Little};
    for pointer_bytes in [2, 4, 8] {
        for endian in [Little, Big] {
            let mut jit = JitLoader::new(x86::TargetMachine::new());
            jit.register_external("value", 0x12_3456).unwrap();
            let mut layout = forge_ir::DataLayout {
                endianness: if endian == Little { Big } else { Little },
                ..Default::default()
            };
            layout
                .pointer_layout
                .insert(0, (pointer_bytes, pointer_bytes));
            let mut function = unit_with_layout("encoded", Some(layout));
            let mut sink = crate::CodeSink::new(endian);
            // 模拟编译产物的三个连续字段，包含非标准字节数；只是检查链接字节。
            // 数据布局故意相反，不能执行这些非指令字节或据此声称支持窄指针机器。
            for width in [3, 8, 13] {
                let offset = sink.offset();
                sink.put_bytes(&vec![0xa5; width]);
                sink.add_reloc(
                    offset,
                    RelocKind::absolute(width as u32),
                    SymbolRef::named("value"),
                    1,
                );
            }
            let (code, relocations) = sink.finish().unwrap();
            function.artifact.function.code_size = code.len();
            function.artifact.function.code = code;
            function.artifact.function.relocations = relocations;
            jit.install(CompiledModule::single(function)).unwrap();
            let mut expected = Vec::new();
            for width in [3, 8, 13] {
                let mut field = vec![0; width];
                field[..3].copy_from_slice(&[0x57, 0x34, 0x12]);
                if endian == Big {
                    field.reverse();
                }
                expected.extend(field);
            }
            assert_eq!(jit.function("encoded").unwrap().code, expected);
        }
    }
}
