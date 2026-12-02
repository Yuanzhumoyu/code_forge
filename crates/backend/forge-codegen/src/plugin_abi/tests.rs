use super::*;
use crate::machine::cfi::{CfiOp, FunctionCfi};
use crate::{CompiledFunction, RelocKind, Relocation};
use std::sync::atomic::{AtomicUsize, Ordering};

#[test]
fn result_is_compiled_once_and_released_once() {
    let server = PluginServer::new();
    let calls = AtomicUsize::new(0);
    let handle = server.request(|| {
        calls.fetch_add(1, Ordering::SeqCst);
        Ok(PluginOutput::data(vec![1, 2, 3]))
    });
    let mut len = 0;
    let mut status = u32::MAX;
    for _ in 0..3 {
        assert_eq!(
            unsafe { server.read(handle, std::ptr::null_mut(), 0, &mut len, &mut status) },
            BUFFER_TOO_SMALL
        );
        assert_eq!((len, status), (3, STATUS_OK));
        let mut output = [9; 3];
        assert_eq!(
            unsafe { server.read(handle, output.as_mut_ptr(), 2, &mut len, &mut status) },
            BUFFER_TOO_SMALL
        );
        assert_eq!(output, [9; 3]);
        assert_eq!(
            unsafe { server.read(handle, output.as_mut_ptr(), 3, &mut len, &mut status) },
            TRANSPORT_OK
        );
        assert_eq!(output, [1, 2, 3]);
    }
    assert_eq!(calls.load(Ordering::SeqCst), 1);
    assert_eq!(server.release(handle), TRANSPORT_OK);
    assert_eq!(server.release(handle), INVALID_HANDLE);
    assert_eq!(
        unsafe { server.read(handle, std::ptr::null_mut(), 0, &mut len, &mut status) },
        INVALID_HANDLE
    );
    assert_ne!(
        server.request(|| Ok(PluginOutput::data(Vec::new()))),
        handle
    );
}

#[test]
fn errors_panics_and_result_budget_are_explicit() {
    let server = PluginServer::new();
    for (handle, expected) in [
        (server.request(|| Err("error".into())), STATUS_ERROR),
        (server.request(|| panic!("request panic")), STATUS_PANIC),
    ] {
        let mut len = 0;
        let mut status = 0;
        assert_eq!(
            unsafe { server.read(handle, std::ptr::null_mut(), 0, &mut len, &mut status) },
            BUFFER_TOO_SMALL
        );
        assert_eq!(status, expected);
        assert!(len > 0);
        server.release(handle);
    }
    let handles: Vec<_> = (0..MAX_LIVE_RESULTS)
        .map(|_| server.request(|| Ok(PluginOutput::data(Vec::new()))))
        .collect();
    assert!(handles.iter().all(|&h| h != 0));
    assert_eq!(server.request(|| unreachable!()), 0);
    for handle in handles {
        assert_eq!(server.release(handle), TRANSPORT_OK);
    }
    assert_ne!(server.request(|| Ok(PluginOutput::data(Vec::new()))), 0);
}

#[test]
fn compiled_roundtrip_preserves_debug_and_relocation_data() {
    let cf = CompiledFunction {
        target: std::sync::Arc::new(
            crate::TargetSpec::new(
                "wire-fixture".into(),
                None,
                forge_ir::DataLayout::x86_32_linux(),
                vec![8, 32],
                crate::TargetFeatures::new(),
            )
            .unwrap(),
        ),
        alignment: 13,
        code: vec![0; 8],
        code_size: 8,
        relocations: vec![Relocation {
            endian: forge_ir::Endianness::Big,
            offset: 4,
            kind: RelocKind::relative(4, -4),
            addend: -19,
            reloc: "call32".into(),
            symbol: crate::SymbolRef::named("callee"),
        }],
        line_entries: vec![
            (
                0,
                forge_ir::SourceLocation {
                    scope: Some(70001),
                    ..forge_ir::SourceLocation::new("first.rs", 7, 2)
                },
            ),
            (2, forge_ir::SourceLocation::new("second.rs", 7, 2)),
            (
                4,
                forge_ir::SourceLocation {
                    scope: Some(0),
                    ..forge_ir::SourceLocation::line_only(9)
                },
            ),
            (6, forge_ir::SourceLocation::default()),
        ],
        stack_objects: vec![crate::StackObjectLocation {
            id: 19,
            offset: -237,
            align: 64,
        }],
        cfi: Some(FunctionCfi {
            entry: crate::CfiEntry {
                stack_register: 700,
                frame_register: Some(901),
                return_register: 1000,
                cfa_offset: 3,
                return_offset: Some(-3),
                return_bytes: 2,
            },
            rows: vec![
                (
                    1,
                    vec![
                        CfiOp::DefCfa {
                            register: 700,
                            offset: -13,
                        },
                        CfiOp::SaveReg {
                            register: 901,
                            offset: -19,
                            bytes: 2,
                            register_bytes: 4,
                        },
                    ],
                ),
                (
                    4,
                    vec![
                        CfiOp::RememberState,
                        CfiOp::DefCfa {
                            register: 901,
                            offset: 13,
                        },
                    ],
                ),
                (
                    5,
                    vec![
                        CfiOp::SameValue(901),
                        CfiOp::Undefined(1001),
                        CfiOp::RestoreState,
                    ],
                ),
            ],
        }),
    };
    let bytes = encode_code(&cf).unwrap();
    let decoded = decode_code(&bytes).unwrap();
    assert_eq!(decoded.code, cf.code);
    assert_eq!(decoded.target, cf.target);
    assert_eq!(decoded.alignment, 13);
    let mut invalid_alignment = bytes.clone();
    invalid_alignment[12..16].copy_from_slice(&0u32.to_le_bytes());
    assert!(decode_code(&invalid_alignment).is_err());
    let mut invalid = cf.clone();
    invalid.alignment = 0;
    assert!(encode_code(&invalid).is_err());
    assert_eq!(decoded.relocations[0].addend, -19);
    assert_eq!(decoded.relocations[0].kind, cf.relocations[0].kind);
    assert_eq!(decoded.relocations[0].endian, forge_ir::Endianness::Big);
    assert_eq!(decoded.relocations[0].symbol, cf.relocations[0].symbol);
    assert_eq!(decoded.line_entries, cf.line_entries);
    assert_eq!(decoded.cfi, cf.cfi);
    assert_eq!(decoded.stack_objects, cf.stack_objects);
    // 栈对象后面还有目标记录；按唯一的完整栈记录定位字段，不依赖帧尾位置。
    let object = &cf.stack_objects[0];
    let record = [
        object.id.to_le_bytes(),
        object.offset.to_le_bytes(),
        object.align.to_le_bytes(),
    ]
    .concat();
    let positions: Vec<_> = bytes
        .windows(record.len())
        .enumerate()
        .filter_map(|(offset, chunk)| (chunk == record).then_some(offset))
        .collect();
    assert_eq!(positions.len(), 1);
    let align_offset = positions[0] + 8;
    for align in [0, 3] {
        let mut invalid = cf.clone();
        invalid.stack_objects[0].align = align;
        assert!(encode_code(&invalid).is_err());
        let mut invalid = bytes.clone();
        invalid[align_offset..align_offset + 4].copy_from_slice(&align.to_le_bytes());
        assert!(decode_code(&invalid).is_err());
    }
    let mut duplicate = cf.clone();
    duplicate.stack_objects.push(duplicate.stack_objects[0]);
    assert!(encode_code(&duplicate).is_err());
    for n in 0..bytes.len() {
        assert!(decode_code(&bytes[..n]).is_err(), "truncated {n}");
    }
    let mut trailing = bytes.clone();
    trailing.push(0);
    assert!(decode_code(&trailing).is_err());
    let mut oversized_count = bytes;
    oversized_count[28..32].copy_from_slice(&u32::MAX.to_le_bytes());
    assert!(decode_code(&oversized_count).is_err());
}

#[test]
fn relocation_symbol_identity_uses_tags_not_name_prefixes() {
    use crate::SymbolRef;
    use forge_ir::{FuncRef, GlobalId};
    let cases = [
        (0u32, b"G0".to_vec(), SymbolRef::named("G0")),
        (4, b"G0".to_vec(), SymbolRef::Runtime("G0".into())),
        (0, b"@0".to_vec(), SymbolRef::named("@0")),
        (
            1,
            0u32.to_le_bytes().to_vec(),
            SymbolRef::Function(FuncRef::new(0)),
        ),
        (
            2,
            u32::MAX.to_le_bytes().to_vec(),
            SymbolRef::Global(GlobalId::new(u32::MAX)),
        ),
        (3, 1u64.to_le_bytes().to_vec(), SymbolRef::CodeOffset(1)),
    ];
    for width in [1u32, 2, 4, 8, 16] {
        for (tag, payload, expected) in &cases {
            for (endian_tag, endian) in [
                (0u32, forge_ir::Endianness::Little),
                (1, forge_ir::Endianness::Big),
            ] {
                // 独立按公开协议构造，避免编码与解码共享同一个错误。
                // 线格式与宿主 usize、目标指针宽度和端序无关。
                let mut bytes = b"FGCODE21".to_vec();
                bytes.extend_from_slice(&36u32.to_le_bytes());
                // 独立非二次幂入口对齐，不能由宿主指针宽度或页大小代替。
                bytes.extend_from_slice(&13u32.to_le_bytes());
                bytes.extend_from_slice(&width.to_le_bytes());
                bytes.extend(vec![0; width as usize]);
                bytes.extend_from_slice(&1u32.to_le_bytes());
                bytes.extend_from_slice(&0u64.to_le_bytes()); // offset
                bytes.extend_from_slice(&0u32.to_le_bytes()); // absolute
                bytes.extend_from_slice(&width.to_le_bytes());
                bytes.extend_from_slice(&0u32.to_le_bytes()); // adjustment
                bytes.extend_from_slice(&0u64.to_le_bytes()); // addend
                let endian_offset = bytes.len();
                bytes.extend_from_slice(&endian_tag.to_le_bytes());
                bytes.extend_from_slice(&0u32.to_le_bytes()); // empty semantic name
                let tag_offset = bytes.len();
                bytes.extend_from_slice(&tag.to_le_bytes());
                if matches!(*tag, 0 | 4) {
                    bytes.extend_from_slice(&(payload.len() as u32).to_le_bytes());
                }
                bytes.extend_from_slice(payload);
                bytes.extend_from_slice(&[0; 12]); // no source rows, CFI or stack objects
                // 最小 32 位目标；手工布局不引入 DataLayout 默认的额外对齐表。
                bytes.extend_from_slice(&6u32.to_le_bytes());
                bytes.extend_from_slice(b"wire32");
                for n in [
                    0u32, // 无 triple。
                    0,    // 目标数据小端。
                    0,    // ELF 名字修饰。
                    1,    // 一个指针地址空间。
                    0,    // 地址空间编号。
                    4,    // 指针大小（字节）。
                    4,    // 指针对齐（字节）。
                    0,    // 无整数对齐条目。
                    0,    // 无浮点对齐条目。
                    0,    // 无向量对齐条目。
                    0,    // 无额外聚合对齐。
                    0,    // 无原生整数宽度条目。
                    0,    // 无额外栈对齐。
                    1,    // 一个计算整数宽度。
                    32,   // 计算整数为 32 位。
                    0,    // 无额外目标特性。
                    0,    // static 重定位模式。
                    0,    // 显式不提供对象目标。
                ] {
                    bytes.extend_from_slice(&n.to_le_bytes());
                }
                let decoded = decode_code(&bytes).unwrap();
                assert_eq!(decoded.relocations[0].endian, endian);
                assert_eq!(&decoded.relocations[0].symbol, expected);
                assert_eq!(encode_code(&decoded).unwrap(), bytes);
                for unknown in [2u32, u32::MAX] {
                    let mut invalid = bytes.clone();
                    invalid[endian_offset..endian_offset + 4]
                        .copy_from_slice(&unknown.to_le_bytes());
                    assert!(decode_code(&invalid).unwrap_err().contains("endianness"));
                }
                for unknown in [5u32, u32::MAX] {
                    let mut invalid = bytes.clone();
                    invalid[tag_offset..tag_offset + 4].copy_from_slice(&unknown.to_le_bytes());
                    assert!(
                        decode_code(&invalid)
                            .unwrap_err()
                            .contains("symbol identity")
                    );
                }
                for n in 0..bytes.len() {
                    assert!(
                        decode_code(&bytes[..n]).is_err(),
                        "width={width}, tag={tag}, len={n}"
                    );
                }
            }
        }
    }
}

#[test]
fn tls_response_and_field_request_keep_positions_without_address_resolution() {
    use forge_ir::{Endianness, TlsRelocationKind as T};
    for kind in [
        T::ThreadOffset,
        T::ModuleOffset,
        T::GotThreadOffset,
        T::GotDynamicIndex,
        T::GotModuleIndex,
        T::GotDescriptor,
        T::DescriptorCall,
    ] {
        let relocation_kind = crate::RelocKind::Tls {
            width: 3,
            kind,
            relative: false,
            adjustment: 0,
        };
        let function = crate::CompiledFunction {
            target: std::sync::Arc::new(
                crate::TargetSpec::new(
                    "tls-wire".into(),
                    None,
                    forge_ir::DataLayout::default(),
                    vec![32],
                    crate::TargetFeatures::new(),
                )
                .unwrap(),
            ),
            alignment: 1,
            code: vec![0xa5; 3],
            code_size: 3,
            relocations: vec![crate::Relocation {
                offset: 0,
                kind: relocation_kind,
                endian: Endianness::Big,
                reloc: "tls".into(),
                symbol: crate::SymbolRef::Global(forge_ir::GlobalId::new(7)),
                addend: -19,
            }],
            line_entries: vec![],
            cfi: None,
            stack_objects: vec![],
        };
        let bytes = encode_code(&function).unwrap();
        let decoded = decode_code(&bytes).unwrap();
        assert_eq!(decoded.relocations[0].kind, relocation_kind);
        assert_eq!(
            decoded.relocations[0].symbol,
            function.relocations[0].symbol
        );
        assert_eq!(decoded.relocations[0].addend, -19);
        let request =
            encode_relocation_request(7, &[0xa5; 3], relocation_kind, "tls", -19, Endianness::Big)
                .unwrap();
        let decoded = super::relocation::decode(&request).unwrap();
        assert_eq!(decoded.kind, relocation_kind);
        assert_eq!(decoded.field, &[0xa5; 3]);
        assert_eq!(decoded.semantic, "tls");
        assert_eq!(decoded.value, -19);
        assert_eq!(decoded.endian, Endianness::Big);
        // 旧握手、未知标签和无 PC 基准的非零修正都在调用实例编码器前失败。
        for (start, value) in [(8, 27u32), (20, u32::MAX), (28, 1)] {
            let mut invalid = request.clone();
            invalid[start..start + 4].copy_from_slice(&value.to_le_bytes());
            assert!(super::relocation::decode(&invalid).is_err());
        }
    }
}

#[test]
fn requests_preserve_options_and_type_context() {
    use crate::pipeline::options::{CompileOptions, VerifyLevel};
    use forge_ir::{FunctionBuilder, FunctionSignature, TypeId};
    let mut module = forge_ir::Module::new();
    let mut builder = FunctionBuilder::new(
        "answer",
        module.types.clone(),
        FunctionSignature::new(&[], &[TypeId::I64]),
    );
    let entry = builder.create_block();
    builder.switch_to_block(entry);
    let v = builder.const_int(42i64, TypeId::I64);
    builder.ret(&[v]);
    let function = module.add_function(builder.finish().unwrap());
    let optimizer = crate::OptimizerOptions::new()
        .with_disabled_passes(["licm".into(), "const-fold".into()])
        .with_verify(crate::PassVerify::Error)
        .with_dump_each(true)
        .with_dump_on_error(true);
    let options = CompileOptions::speed(forge_opt::OptimizationLevel::O2)
        .with_verify(VerifyLevel::On)
        .with_optimizer(optimizer.clone())
        .with_target_features(
            crate::TargetFeatures::from_names(["lse", "custom32.atomic"]).unwrap(),
        )
        .with_diagnostics(
            crate::DiagnosticOptions::new()
                .with_traces([crate::Trace::Ir, crate::Trace::CodeHex])
                .with_function_filter(Some("answer".into()))
                .with_event_path(Some("events.jsonl".into()))
                .with_verify_fields(VerifyLevel::Off)
                .with_verify_registers(VerifyLevel::On)
                .with_verify_spill_init(true),
        );
    let abi = forge_abi::AbiRegistry::new();
    let bytes = encode_request(&module, function, &options, &abi).unwrap();
    let request = decode_request(&bytes).unwrap();
    assert!(request.module_signatures);
    assert_eq!(request.options.opt_level(), options.opt_level());
    assert_eq!(request.options.verify(), VerifyLevel::On);
    assert_eq!(request.options.optimizer(), &optimizer);
    assert_eq!(request.options.diagnostics(), options.diagnostics());
    assert_eq!(request.options.target_features(), options.target_features());
    assert_eq!(
        request.module.get_function(request.function).name.as_str(),
        "answer"
    );
    let standalone = encode_function_request(
        module.get_function(function),
        module.target_triple.as_ref(),
        &options,
        &abi,
    )
    .unwrap();
    assert!(!decode_request(&standalone).unwrap().module_signatures);
    for n in 0..bytes.len() {
        assert!(decode_request(&bytes[..n]).is_err());
    }
    for offset in [32, 36, 40, 44] {
        let mut malformed = bytes.clone();
        malformed[offset..offset + 4].copy_from_slice(&u32::MAX.to_le_bytes());
        assert!(
            decode_request(&malformed).is_err(),
            "invalid optimizer field {offset}"
        );
    }
    let mut old = bytes;
    // 即使其余载荷有效，也必须按外层版本拒绝，不能依赖请求解码碰巧失败。
    for version in [13u32, 35] {
        old[8..12].copy_from_slice(&version.to_le_bytes());
        assert_eq!(
            decode_request(&old).err().as_deref(),
            Some("插件帧版本不匹配")
        );
    }
}

#[test]
fn metadata_versions_and_binding_identity_are_checked() {
    let metadata = PluginMetadata {
        name: "test".into(),
        isa: "test_isa".into(),
        targets: vec!["test64".into()],
        rules: String::new(),
        binding: String::new(),
    };
    let bytes = encode_metadata(&metadata).unwrap();
    assert_eq!(decode_metadata(&bytes).unwrap(), metadata);
    for offset in [8, 12] {
        let mut bad = bytes.clone();
        bad[offset..offset + 4].copy_from_slice(&u32::MAX.to_le_bytes());
        assert!(decode_metadata(&bad).is_err());
    }
    for size in 0..bytes.len() {
        assert!(decode_metadata(&bytes[..size]).is_err());
    }
    let mut wrong = metadata;
    wrong.binding = "isa = \"other_isa\"\nconv = \"c\"\n[pools]\n".into();
    assert!(
        decode_metadata(&encode_metadata(&wrong).unwrap())
            .unwrap_err()
            .contains("不匹配")
    );
}

#[test]
fn invalid_raw_buffers_do_not_execute_request() {
    let owner = RequestCancellation::new(&crate::CancellationToken::new());
    let signal = owner.as_raw();
    let server = PluginServer::new();
    assert_eq!(
        unsafe { server.request_raw(std::ptr::null(), 1, &signal, |_, _| unreachable!()) },
        0
    );
    assert_eq!(
        unsafe {
            server.request_raw(
                std::ptr::null(),
                MAX_REQUEST_BYTES + 1,
                &signal,
                |_, _| unreachable!(),
            )
        },
        0
    );
    let empty = unsafe {
        server.request_raw(std::ptr::null(), 0, &signal, |bytes, _| {
            assert!(bytes.is_empty());
            Ok(PluginOutput::data(Vec::new()))
        })
    };
    let mut len = 123;
    let mut status = 123;
    assert_eq!(
        unsafe { server.read(empty, std::ptr::null_mut(), 0, &mut len, &mut status) },
        TRANSPORT_OK
    );
    assert_eq!((len, status), (0, STATUS_OK));
    assert_eq!(
        unsafe { server.read(empty, std::ptr::null_mut(), 1, &mut len, &mut status) },
        INVALID_BUFFER
    );
    assert_eq!(server.release(empty), TRANSPORT_OK);
}
