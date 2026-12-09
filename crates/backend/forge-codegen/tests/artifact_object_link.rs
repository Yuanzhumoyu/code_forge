//! 对象契约属于编译请求和产物；不同请求共用同名机器也不能串用链接规则。
use forge_abi_model::{LinkBitRange, LinkEncoding, LinkFormat, LinkReloc, LinkRelocTable};
use forge_codegen::{
    CompileContext, CompileOptions, CompileSession, CompiledModule, CompiledUnit, x86,
};
use forge_ir::{FuncRef, Module};
use std::sync::Arc;

fn registry(rtype: u32) -> forge_abi::AbiRegistry {
    let mut abi = forge_abi::builtin::registry().unwrap();
    let mut binding = abi.binding("x86_64", "sysv64").unwrap().clone();
    binding.link.entry("elf".into()).or_default().insert(
        "external.field".into(),
        LinkEncoding::Native {
            rtype,
            clear_bits: vec![LinkBitRange {
                start: 253,
                width: 11,
            }],
        },
    );
    abi.insert_binding(binding).unwrap();
    abi
}

#[test]
fn function_module_and_single_adapter_retain_the_request_contract() {
    let source =
        forge_ir_llvm_parser::parse_module("define sysv64 i32 @value() { entry: ret i32 7 }")
            .unwrap();
    let base = CompileContext::new_with_abi(
        Arc::new(x86::TargetMachine::new()),
        CompileOptions::off(),
        Arc::new(registry(17)),
    );
    let first = CompileSession::from_context(Arc::new(base.clone()));
    let one = first.compile(source.get_function(FuncRef::new(0))).unwrap();
    // 替换 ABI 必须撤销派生上下文的缓存；原上下文和已交付结果仍然稳定。
    let context = (**first.context())
        .clone()
        .with_abi_registry(Arc::new(registry(39)));
    let second = CompileSession::from_context(Arc::new(context));
    let two = second
        .compile(source.get_function(FuncRef::new(0)))
        .unwrap();
    assert_eq!(one.function.code, two.function.code);
    for (artifact, expected) in [(&one, 17), (&two, 39)] {
        assert!(
            matches!(artifact.object_link.lookup(LinkFormat::Elf, "external.field").unwrap().encoding, LinkEncoding::Native { rtype, .. } if rtype == expected)
        );
    }
    let module = first.compile_module(&source).unwrap();
    assert_eq!(module.object_link(), &one.object_link);
    for unit in module.iter_units() {
        assert!(Arc::ptr_eq(
            module.object_link(),
            &unit.artifact.object_link
        ));
    }
    let single = CompiledModule::single(CompiledUnit {
        id: FuncRef::new(0),
        name: "value".into(),
        artifact: one.clone(),
        symbol: Default::default(),
    });
    assert!(Arc::ptr_eq(single.object_link(), &one.object_link));
    let empty = first.compile_module(&Module::new()).unwrap();
    assert_eq!(empty.object_link(), &one.object_link);
    drop(first);
    drop(second);
    drop(base);
    assert_eq!(single.object_link(), &one.object_link);
}

#[test]
fn conflicting_tables_fail_before_compilation_and_invalid_wire_tables_are_rejected() {
    let source =
        forge_ir_llvm_parser::parse_module("define sysv64 void @value() { entry: ret void }")
            .unwrap();
    let mut abi = registry(17);
    let mut other = abi.binding("x86_64", "win64").unwrap().clone();
    other
        .link
        .entry("elf".into())
        .or_default()
        .insert("external.field".into(), LinkEncoding::Integer {});
    abi.insert_binding(other).unwrap();
    let session = CompileSession::from_context(Arc::new(CompileContext::new_with_abi(
        Arc::new(x86::TargetMachine::new()),
        CompileOptions::off(),
        Arc::new(abi),
    )));
    assert!(
        session
            .compile(source.get_function(FuncRef::new(0)))
            .unwrap_err()
            .to_string()
            .contains("声明冲突")
    );
    assert!(session.compile_module(&Module::new()).is_err());

    let valid = CompileSession::from_context(Arc::new(CompileContext::new_with_abi(
        Arc::new(x86::TargetMachine::new()),
        CompileOptions::off(),
        Arc::new(registry(17)),
    )))
    .compile(source.get_function(FuncRef::new(0)))
    .unwrap();
    let frame = forge_codegen::plugin_abi::encode_compiled(&valid).unwrap();
    let decoded = forge_codegen::plugin_abi::decode_compiled(&frame).unwrap();
    assert_eq!(decoded.object_link, valid.object_link);
    // 两个 blob 后必须有完整表，不能把截断尾部解释为空表。
    let first_len = u32::from_le_bytes(frame[12..16].try_into().unwrap()) as usize;
    let second_len_offset = 16 + first_len;
    let second_len = u32::from_le_bytes(
        frame[second_len_offset..second_len_offset + 4]
            .try_into()
            .unwrap(),
    ) as usize;
    let table_start = second_len_offset + 4 + second_len;
    for len in table_start..frame.len() {
        assert!(forge_codegen::plugin_abi::decode_compiled(&frame[..len]).is_err());
    }
    let mut prefix = frame[..table_start].to_vec();
    // 独立构造带重名和非法位段的尾部；不复用被测表编码器。
    fn word(out: &mut Vec<u8>, value: u32) {
        out.extend_from_slice(&value.to_le_bytes());
    }
    fn text(out: &mut Vec<u8>, value: &str) {
        word(out, value.len() as u32);
        out.extend_from_slice(value.as_bytes());
    }
    // 同时验证两种编码的精确字节，避免编码器与解码器共享同一个字段顺序错误。
    let mut oracle = valid.clone();
    oracle.object_link = Arc::new(LinkRelocTable::new(vec![
        LinkReloc {
            format: LinkFormat::Elf,
            name: "field".into(),
            encoding: LinkEncoding::Native {
                rtype: 17,
                clear_bits: vec![LinkBitRange {
                    start: 253,
                    width: 11,
                }],
            },
        },
        LinkReloc {
            format: LinkFormat::Coff,
            name: "address".into(),
            encoding: LinkEncoding::Integer {},
        },
    ]));
    word(&mut prefix, 2);
    text(&mut prefix, "elf");
    text(&mut prefix, "field");
    for value in [1, 17, 1, 253, 11] {
        word(&mut prefix, value);
    }
    text(&mut prefix, "coff");
    text(&mut prefix, "address");
    word(&mut prefix, 0);
    assert_eq!(
        forge_codegen::plugin_abi::encode_compiled(&oracle).unwrap(),
        prefix
    );
    assert_eq!(
        forge_codegen::plugin_abi::decode_compiled(&prefix)
            .unwrap()
            .object_link,
        oracle.object_link
    );
    for (format, tag, start, width, copies) in [
        ("elf", 1, 253, 11, 2),
        ("unknown", 0, 0, 0, 1),
        ("elf", 2, 0, 0, 1),
        ("elf", 1, 0, 0, 1),
        ("elf", 1, u32::MAX, 1, 1),
    ] {
        prefix.truncate(table_start);
        word(&mut prefix, copies);
        for _ in 0..copies {
            text(&mut prefix, format);
            text(&mut prefix, "field");
            word(&mut prefix, tag);
            if tag == 1 {
                word(&mut prefix, 17);
                word(&mut prefix, 1);
                word(&mut prefix, start);
                word(&mut prefix, width);
            }
        }
        assert!(forge_codegen::plugin_abi::decode_compiled(&prefix).is_err());
    }
}
