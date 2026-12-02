//! 机器码自身携带目标；线格式完整保留每个布局字段，不能依赖请求补齐响应。
use forge_codegen::{CompiledFunction, TargetFeatures, TargetSpec, plugin_abi};
use forge_ir::ir::data_layout::Mangling;
use forge_ir::{DataLayout, Endianness, TargetTriple};
use std::sync::Arc;

fn body(target: TargetSpec) -> CompiledFunction {
    CompiledFunction {
        target: Arc::new(target),
        alignment: 1,
        code: vec![0],
        code_size: 1,
        relocations: vec![],
        line_entries: vec![],
        cfi: None,
        stack_objects: vec![],
    }
}

#[test]
fn serialized_artifact_retains_all_target_fields_without_layout_defaults() {
    for bytes in [1, 2, 3, 4, 8, 16, 32] {
        for endian in [Endianness::Little, Endianness::Big] {
            for populated in [false, true] {
                let mut layout = DataLayout {
                    endianness: endian,
                    mangling: Mangling::MachO,
                    pointer_layout: [(0, (bytes, 1))].into(),
                    integer_alignments: Default::default(),
                    float_alignments: Default::default(),
                    vector_alignments: Default::default(),
                    aggregate_align: 0,
                    native_integer_widths: vec![],
                    stack_align: 0,
                };
                if populated {
                    layout.pointer_layout.insert(37, (3, 2));
                    layout.integer_alignments.insert(257, 32);
                    layout.float_alignments.insert(19, 8);
                    layout.vector_alignments.insert(768, 128);
                    layout.aggregate_align = 64;
                    layout.native_integer_widths = vec![7, 19, 257];
                    layout.stack_align = 256;
                }
                let triple = populated.then(|| TargetTriple {
                    arch: "".into(),
                    vendor: "vendor-with-dash".into(),
                    os: "system".into(),
                    environment: "revision-extra".into(),
                });
                let compiled = body(
                    TargetSpec::new(
                        "arbitrary-machine".into(),
                        triple,
                        layout,
                        vec![8, 24],
                        TargetFeatures::from_names(["extension24", "custom8"]).unwrap(),
                    )
                    .unwrap(),
                );
                let frame = plugin_abi::encode_code(&compiled).unwrap();
                let decoded = plugin_abi::decode_code(&frame).unwrap();
                assert_eq!(decoded.target, compiled.target);
                assert!(!Arc::ptr_eq(&decoded.target, &compiled.target));
                assert_eq!(decoded.target.pointer_bits(), bytes * 8);
                assert_eq!(plugin_abi::encode_code(&decoded).unwrap(), frame);
            }
        }
    }
}

#[test]
fn truncated_or_old_artifact_cannot_recover_target_from_defaults() {
    let compiled = body(
        TargetSpec::new(
            "independent32".into(),
            None,
            DataLayout::x86_32_linux(),
            vec![32],
            TargetFeatures::new(),
        )
        .unwrap(),
    );
    let frame = plugin_abi::encode_code(&compiled).unwrap();
    for len in 0..frame.len() {
        assert!(plugin_abi::decode_code(&frame[..len]).is_err());
    }
    let mut old = frame.clone();
    old[8..12].copy_from_slice(&14u32.to_le_bytes());
    assert!(plugin_abi::decode_code(&old).is_err());
    let mut trailing = frame;
    trailing.push(0);
    assert!(plugin_abi::decode_code(&trailing).is_err());
}

#[test]
fn invalid_target_records_are_rejected_before_an_artifact_is_returned() {
    // 独立手写整个产物及目标，offset 由写入位置记录，避免依赖编码器布局。
    fn word(bytes: &mut Vec<u8>, value: u32) {
        bytes.extend_from_slice(&value.to_le_bytes());
    }
    let mut frame = b"FGCODE21".to_vec();
    // 此处检验目标字段，协议号沿用现行协定；旧版本拒绝由独立负例覆盖。
    for n in [forge_codegen::PLUGIN_ABI_VERSION, 1, 1] {
        word(&mut frame, n);
    }
    frame.push(0);
    for n in [0, 0, 0, 0, 6] {
        word(&mut frame, n);
    }
    frame.extend_from_slice(b"tiny24");
    word(&mut frame, 0); // no triple
    let endian = frame.len();
    word(&mut frame, 1);
    let mangling = frame.len();
    word(&mut frame, 0);
    word(&mut frame, 2); // two pointer address spaces
    word(&mut frame, 0);
    let pointer = frame.len();
    word(&mut frame, 3);
    word(&mut frame, 1);
    let space = frame.len();
    word(&mut frame, 1);
    word(&mut frame, 5);
    word(&mut frame, 1);
    for n in [0, 0, 0, 0, 0, 0, 2, 8] {
        word(&mut frame, n);
    }
    let computation = frame.len();
    word(&mut frame, 24);
    word(&mut frame, 0);
    word(&mut frame, 0); // 明确使用 static 重定位模型。
    word(&mut frame, 0); // 不提供对象目标。
    let decoded = plugin_abi::decode_code(&frame).unwrap();
    assert_eq!(decoded.target.pointer_bits(), 24);
    assert_eq!(decoded.target.endian(), Endianness::Big);
    assert_eq!(decoded.target.int_widths(), &[8, 24]);
    for (offset, invalid) in [
        (endian, 2),
        (mangling, 3),
        (pointer, 0),
        (pointer, u32::MAX),
        (space, 0),
        (computation, 8),
        (computation, 65536),
    ] {
        let mut bad = frame.clone();
        bad[offset..offset + 4].copy_from_slice(&invalid.to_le_bytes());
        assert!(
            plugin_abi::decode_code(&bad).is_err(),
            "offset={offset}, value={invalid}"
        );
    }
}
