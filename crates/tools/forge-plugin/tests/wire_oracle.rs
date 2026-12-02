//! 独立协议实现逐字段检查请求，不复用 forge 解码器，也不依赖动态库加载。
#[path = "fixtures/protocol_probe.rs"]
mod probe;

#[test]
fn independent_runtime_request_and_address_preserve_process_width() {
    use forge_codegen::plugin_abi::*;
    let mut request = b"FGRUN001".to_vec();
    request.extend_from_slice(&36u32.to_le_bytes());
    request.extend_from_slice(&0xfedc_ba98_7654_3210u64.to_le_bytes());
    request.extend_from_slice(&3u32.to_le_bytes());
    request.extend_from_slice(b"G0@");
    assert_eq!(
        encode_runtime_request(0xfedc_ba98_7654_3210, "G0@").unwrap(),
        request
    );
    for address in [1, 0xffff, u32::MAX as u64, 1u64 << 32, u64::MAX] {
        let mut response = b"FGADR001".to_vec();
        response.extend_from_slice(&36u32.to_le_bytes());
        response.extend_from_slice(&address.to_le_bytes());
        match usize::try_from(address) {
            Ok(expected) => assert_eq!(decode_runtime_address(&response).unwrap(), expected),
            Err(_) => assert!(decode_runtime_address(&response).is_err()),
        }
    }
}

#[test]
fn independent_field_frame_preserves_signed_value_width_and_endianness() {
    use forge_codegen::plugin_abi::encode_relocation_request;
    // 手写完整帧，独立核对偏移、i32 负修正、i128 极值和非指针宽度字段。
    let handle = 0xfedc_ba98_7654_3210u64;
    let field = [0x73; 24];
    let mut expected = b"FGREL001".to_vec();
    expected.extend_from_slice(&36u32.to_le_bytes());
    expected.extend_from_slice(&handle.to_le_bytes());
    for value in [1, 24, (-37i32) as u32, 1, 16] {
        expected.extend_from_slice(&value.to_le_bytes());
    }
    expected.extend_from_slice(&i128::MIN.to_le_bytes());
    expected.extend_from_slice(&4u32.to_le_bytes());
    expected.extend_from_slice(b"bits");
    expected.extend_from_slice(&24u32.to_le_bytes());
    expected.extend_from_slice(&field);
    assert_eq!(
        encode_relocation_request(
            handle,
            &field,
            forge_codegen::RelocKind::relative(24, -37),
            "bits",
            i128::MIN,
            forge_codegen::ir::Endianness::Big
        )
        .unwrap(),
        expected
    );
}

#[test]
fn independent_got_field_tag_is_distinct_from_direct_relative() {
    let frame = forge_codegen::plugin_abi::encode_relocation_request(
        9,
        &[0; 3],
        forge_codegen::RelocKind::got_relative(3, -3),
        "got",
        -13,
        forge_codegen::ir::Endianness::Big,
    )
    .unwrap();
    // 手工核对固定偏移，避免把 GOT 标签静默编码为普通相对引用。
    assert_eq!(&frame[20..24], &0x102u32.to_le_bytes());
    assert_eq!(&frame[24..28], &3u32.to_le_bytes());
    assert_eq!(&frame[28..32], &(-3i32).to_le_bytes());
}

#[test]
fn independent_got_address_frames_keep_absolute_slot_and_page_difference_distinct() {
    use forge_codegen::{AddressBase, RelocKind, RelocationTarget, ir::Endianness};
    for (base, tag, adjustment) in [
        (AddressBase::Absolute, 2u32, 0),
        (
            AddressBase::Relative {
                adjustment: -4,
                page_bits: 12,
            },
            0xc0102,
            -4,
        ),
    ] {
        let frame = forge_codegen::plugin_abi::encode_relocation_request(
            9,
            &[0; 4],
            RelocKind::address(4, RelocationTarget::Got, base),
            "field",
            0x1000,
            Endianness::Little,
        )
        .unwrap();
        // 按公开字段布局手写位掩码；GOT身份不能因非PC页内字段变成直接符号。
        assert_eq!(&frame[8..12], &36u32.to_le_bytes());
        assert_eq!(&frame[20..24], &tag.to_le_bytes());
        assert_eq!(&frame[28..32], &i32::to_le_bytes(adjustment));
    }
}

#[test]
fn independent_tls_field_tags_preserve_semantics_and_instruction_base() {
    use forge_codegen::{
        RelocKind,
        ir::{Endianness, TlsRelocationKind as T},
    };
    for (kind, tag, can_use_pc) in [
        (T::ThreadOffset, 3u32, false),
        (T::ModuleOffset, 4, false),
        (T::GotThreadOffset, 5, true),
        (T::GotDynamicIndex, 6, true),
        (T::GotModuleIndex, 7, true),
        (T::GotDescriptor, 8, true),
        (T::DescriptorCall, 9, false),
    ] {
        for relative in [false, true] {
            let adjustment = if relative { -3 } else { 0 };
            let encoded = forge_codegen::plugin_abi::encode_relocation_request(
                9,
                &[0xa5; 3],
                RelocKind::Tls {
                    width: 3,
                    kind,
                    relative,
                    adjustment,
                },
                "tls",
                -13,
                Endianness::Big,
            );
            if relative && !can_use_pc {
                assert!(encoded.is_err());
                continue;
            }
            let frame = encoded.unwrap();
            // 固定偏移和编号独立来自协议表，不调用被测目录生成期望值。
            assert_eq!(&frame[8..12], &36u32.to_le_bytes());
            assert_eq!(
                &frame[20..24],
                &(tag | if relative { 0x100 } else { 0 }).to_le_bytes()
            );
            assert_eq!(&frame[24..28], &3u32.to_le_bytes());
            assert_eq!(&frame[28..32], &i32::from(adjustment).to_le_bytes());
        }
    }
}

#[test]
fn independent_response_carries_full_signature_and_rejects_code_only_frame() {
    let owner = forge_codegen::plugin_abi::RequestCancellation::new(
        &forge_codegen::CancellationToken::new(),
    );
    let signal = owner.as_raw();
    use forge_codegen::plugin_abi::*;
    let handle = unsafe {
        probe::__forge_plugin_request(
            OP_COMPILE,
            std::ptr::null(),
            0,
            std::ptr::from_ref(&signal).cast(),
        )
    };
    assert_ne!(handle, 0);
    let mut len = 0;
    let mut status = 0;
    assert_eq!(
        unsafe {
            probe::__forge_plugin_read(handle, std::ptr::null_mut(), 0, &mut len, &mut status)
        },
        BUFFER_TOO_SMALL
    );
    let mut bytes = vec![0; len];
    assert_eq!(
        unsafe {
            probe::__forge_plugin_read(
                handle,
                bytes.as_mut_ptr(),
                bytes.len(),
                &mut len,
                &mut status,
            )
        },
        TRANSPORT_OK
    );
    let field = encode_relocation_request(
        handle,
        &[0; 3],
        forge_codegen::RelocKind::relative(3, -37),
        "",
        -2,
        forge_codegen::ir::Endianness::Big,
    )
    .unwrap();
    let encoded = unsafe {
        probe::__forge_plugin_request(
            OP_ENCODE_RELOCATION,
            field.as_ptr(),
            field.len(),
            std::ptr::from_ref(&signal).cast(),
        )
    };
    let mut output = [0; 3];
    assert_eq!(
        unsafe {
            probe::__forge_plugin_read(
                encoded,
                output.as_mut_ptr(),
                output.len(),
                &mut len,
                &mut status,
            )
        },
        TRANSPORT_OK
    );
    assert_eq!((status, output), (STATUS_OK, [0xff, 0xff, 0xfe]));
    assert_eq!(probe::__forge_plugin_release(encoded), TRANSPORT_OK);
    let runtime = encode_runtime_request(handle, "probe_runtime").unwrap();
    let runtime_handle = unsafe {
        probe::__forge_plugin_request(
            OP_RESOLVE_RUNTIME,
            runtime.as_ptr(),
            runtime.len(),
            std::ptr::from_ref(&signal).cast(),
        )
    };
    let mut address = [0; 20];
    assert_eq!(
        unsafe {
            probe::__forge_plugin_read(
                runtime_handle,
                address.as_mut_ptr(),
                address.len(),
                &mut len,
                &mut status,
            )
        },
        TRANSPORT_OK
    );
    assert_eq!(status, STATUS_OK);
    let address = decode_runtime_address(&address).unwrap();
    // SAFETY: 独立探针持有静态 u32，本进程内 C 协议查询返回它的地址。
    assert_eq!(unsafe { *(address as *const u32) }, 73);
    assert_eq!(probe::__forge_plugin_release(runtime_handle), TRANSPORT_OK);
    assert_eq!(probe::__forge_plugin_release(handle), TRANSPORT_OK);
    let stale = unsafe {
        probe::__forge_plugin_request(
            OP_ENCODE_RELOCATION,
            field.as_ptr(),
            field.len(),
            std::ptr::from_ref(&signal).cast(),
        )
    };
    unsafe {
        probe::__forge_plugin_read(stale, std::ptr::null_mut(), 0, &mut len, &mut status);
    }
    assert_eq!(status, STATUS_ERROR);
    assert_eq!(probe::__forge_plugin_release(stale), TRANSPORT_OK);
    let artifact = decode_compiled(&bytes).unwrap();
    assert!(artifact.signature.source.params.is_empty());
    assert!(artifact.signature.source.returns.is_empty());
    assert_eq!(artifact.signature.original_entry_plan.conv, "c");
    assert_eq!(artifact.function.target, artifact.signature.target);
    assert_eq!(encode_compiled(&artifact).unwrap(), bytes);
    assert!(decode_compiled(&encode_code(&artifact.function).unwrap()).is_err());
}

#[test]
fn independent_parser_accepts_current_request_and_rejects_missing_abi() {
    use forge_codegen::{
        CompileOptions, DiagnosticOptions, OptimizerOptions, PassVerify, TargetFeatures, Trace,
        VerifyLevel,
    };
    let source =
        forge_codegen::ir::text::parse_module("define void @probe() { entry: ret void }").unwrap();
    let options = CompileOptions::speed(forge_opt::OptimizationLevel::O2)
        .with_verify(VerifyLevel::On)
        .with_target_features(TargetFeatures::from_names(["lse", "custom32.atomic"]).unwrap())
        .with_optimizer(
            OptimizerOptions::new()
                .with_verify(PassVerify::Warn)
                .with_dump_each(true)
                .with_dump_on_error(true)
                .with_disabled_passes(["licm".into(), "const-fold".into()]),
        )
        .with_diagnostics(
            DiagnosticOptions::new()
                .with_traces([Trace::Live, Trace::Timing])
                .with_verify_registers(VerifyLevel::Off)
                .with_verify_fields(VerifyLevel::On)
                .with_verify_spill_init(true)
                .with_function_filter(Some("probe".into()))
                .with_event_path(Some("probe.jsonl".into())),
        );
    let abi = forge_abi::AbiRegistry::new();
    let frame = forge_codegen::plugin_abi::encode_function_request(
        source.get_function(forge_codegen::ir::FuncRef::new(0)),
        None,
        &options,
        &abi,
    )
    .unwrap();
    assert!(probe::options_match(&frame).is_some());
    let payload = abi.encode_snapshot().unwrap();
    let start = frame
        .windows(payload.len())
        .position(|bytes| bytes == payload.as_bytes())
        .unwrap();
    let mut missing = frame;
    missing.drain(start - 4..start + payload.len());
    assert!(probe::options_match(&missing).is_none());
}
