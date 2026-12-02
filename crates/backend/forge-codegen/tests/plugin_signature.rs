//! 实际服务端响应保存源属性、目标布局与入口计划；接收方不需要后端目录。
use forge_codegen::pipeline::signature::JitType;
use forge_codegen::plugin_abi::*;
use forge_codegen::{CancellationToken, CompileOptions, CompileSession, CompiledArtifact, x86};
use forge_ir::{
    CallConvId, Endianness, FunctionBuilder, FunctionSignature, ParamAttributes, TypeContext,
    TypeId,
};

fn function(pointer: u32, endian: Endianness, sret: bool) -> forge_ir::Function {
    let types = TypeContext::new();
    let object = {
        let mut store = types.borrow_mut();
        store
            .data_layout
            .pointer_layout
            .insert(0, (pointer, pointer.next_power_of_two()));
        store.data_layout.endianness = endian;
        let array = store.array_ty(TypeId::I16, 3);
        store.struct_anon(vec![TypeId::I8, array, TypeId::PTR], false)
    };
    let mut b = FunctionBuilder::new(
        "output",
        types,
        FunctionSignature::new(&[(TypeId::PTR, "out")], &[])
            .with_calling_convention(CallConvId::named("win64")),
    );
    b.create_entry_block();
    b.ret(&[]);
    let mut function = b.finish().unwrap();
    if sret {
        function.param_attrs = vec![ParamAttributes {
            sret: Some(object),
            ..Default::default()
        }];
    }
    function
}

fn local(function: &forge_ir::Function) -> CompiledArtifact {
    CompileSession::new(x86::TargetMachine::new())
        .compile(function)
        .unwrap()
}

#[test]
fn consecutive_contract_survives_plugin_frames_and_rejects_v21() {
    for endian in [Endianness::Little, Endianness::Big] {
        let mut f = function(4, endian, false);
        f.param_attrs = vec![ParamAttributes {
            consecutive: true,
            ..Default::default()
        }];
        let artifact = local(&f);
        let bytes = encode_compiled(&artifact).unwrap();
        let decoded = decode_compiled(&bytes).unwrap();
        decoded.signature.validate_source(&f).unwrap();
        f.param_attrs[0].consecutive = false;
        assert!(decoded.signature.validate_source(&f).is_err());
        let mut old = encode_signature(&decoded.signature).unwrap();
        old[8..12].copy_from_slice(&21u32.to_le_bytes());
        assert!(decode_signature(&old).unwrap_err().contains("版本不匹配"));
        let mut old = bytes;
        old[8..12].copy_from_slice(&21u32.to_le_bytes());
        assert!(decode_compiled(&old).unwrap_err().contains("版本不匹配"));
    }
}

#[test]
fn plugin_response_preserves_nested_sret_and_narrow_big_endian_layouts() {
    for pointer in [1, 2, 3, 4, 8] {
        for endian in [Endianness::Little, Endianness::Big] {
            let function = function(pointer, endian, true);
            let expected = local(&function);
            let request = encode_function_request(
                &function,
                None,
                &CompileOptions::off(),
                &forge_abi::builtin::registry().unwrap(),
            )
            .unwrap();
            let response = compile(
                x86::TargetMachine::new(),
                &request,
                CancellationToken::new(),
            )
            .unwrap();
            let decoded = decode_compiled(response.bytes()).unwrap();
            assert_eq!(decoded.signature, expected.signature);
            assert_eq!(decoded.function.code, expected.function.code);
            assert_eq!(decoded.signature.target.pointer_bits(), pointer * 8);
            assert_eq!(decoded.signature.target.endian(), endian);
            decoded.signature.validate_source(&function).unwrap();
            assert_eq!(encode_compiled(&decoded).unwrap(), response.bytes());
            // 目标和 ptr->void 投影相同，删除 sret 仍必须被精确属性检查拒绝。
            let mut changed = function;
            changed.param_attrs.clear();
            assert!(decoded.signature.validate_source(&changed).is_err());
        }
    }
}

#[test]
fn exact_contract_survives_even_when_type_projection_is_identical() {
    let plain = local(&function(8, Endianness::Little, false));
    let sret = local(&function(8, Endianness::Little, true));
    assert_eq!(plain.signature.source, sret.signature.source);
    assert_eq!(plain.signature.abi, sret.signature.abi);
    let plain = decode_compiled(&encode_compiled(&plain).unwrap()).unwrap();
    let sret = decode_compiled(&encode_compiled(&sret).unwrap()).unwrap();
    assert!(!plain.signature.contract.matches(&sret.signature.contract));
    assert!(plain.signature.original_entry_plan.hidden.sret.is_none());
    assert!(sret.signature.original_entry_plan.hidden.sret.is_some());
}

#[test]
fn signature_frames_reject_truncation_old_versions_and_disagreement() {
    let mut artifact = local(&function(4, Endianness::Big, true));
    let frame = encode_compiled(&artifact).unwrap();
    for end in 0..frame.len() {
        assert!(decode_compiled(&frame[..end]).is_err(), "end={end}");
    }
    let mut old = frame.clone();
    old[8..12].copy_from_slice(&15u32.to_le_bytes());
    assert!(decode_compiled(&old).is_err());
    let mut trailing = frame;
    trailing.push(0);
    assert!(decode_compiled(&trailing).is_err());
    assert!(decode_compiled(&encode_code(&artifact.function).unwrap()).is_err());
    artifact.signature.original_entry_plan.revision = None;
    assert!(encode_compiled(&artifact).unwrap_err().contains("disagree"));
}

#[test]
fn projection_reason_is_owned_and_encoder_bounds_nesting() {
    let mut signature = local(&function(8, Endianness::Little, false)).signature;
    signature.abi.as_mut().unwrap().params =
        vec![JitType::UnsupportedAbi("external reason".into())];
    let bytes = encode_signature(&signature).unwrap();
    let decoded = decode_signature(&bytes).unwrap();
    drop(bytes);
    assert_eq!(decoded, signature);
    let mut nested = JitType::Void;
    for _ in 0..256 {
        nested = JitType::Array {
            elem: Box::new(nested),
            len: 1,
        };
    }
    signature.abi.as_mut().unwrap().params = vec![nested];
    assert!(
        encode_signature(&signature)
            .unwrap_err()
            .contains("nesting")
    );
}

#[test]
fn received_type_depth_is_checked_without_trusting_the_encoder() {
    let mut signature = local(&function(4, Endianness::Big, false)).signature;
    let reason = "depth-probe";
    signature.abi.as_mut().unwrap().params = vec![JitType::UnsupportedAbi(reason.into())];
    let frame = encode_signature(&signature).unwrap();
    let mut marker = 11u32.to_le_bytes().to_vec();
    marker.extend_from_slice(&(reason.len() as u32).to_le_bytes());
    marker.extend_from_slice(reason.as_bytes());
    let positions: Vec<_> = frame
        .windows(marker.len())
        .enumerate()
        .filter_map(|(index, bytes)| (bytes == marker).then_some(index))
        .collect();
    assert_eq!(positions.len(), 1);
    let start = positions[0];
    for depth in [255, 256] {
        // 独立写入 array 标签及后序长度，绕过生产编码器的深度检查。
        // 小帧也能携带恶意深度，接收方必须自行限制递归，不能只检查帧字节数。
        let mut nested = Vec::new();
        for _ in 0..depth {
            nested.extend_from_slice(&9u32.to_le_bytes());
        }
        nested.extend_from_slice(&0u32.to_le_bytes());
        for _ in 0..depth {
            nested.extend_from_slice(&1u64.to_le_bytes());
        }
        let mut received = frame[..start].to_vec();
        received.extend_from_slice(&nested);
        received.extend_from_slice(&frame[start + marker.len()..]);
        if depth == 255 {
            let decoded = decode_signature(&received).unwrap();
            assert_eq!(encode_signature(&decoded).unwrap(), received);
        } else {
            assert!(decode_signature(&received).unwrap_err().contains("nesting"));
        }
    }
}
