//! 对象目标随请求、模块和插件交付；架构名单及宿主指针不参与解释。
use forge_codegen::{
    CompileContext, CompileInput, CompileOptions, CompileResources, CompileSession, ErasedCompiler,
    FunctionRequest, MachineCompiler, Parallelism, object::*, plugin_abi, x86,
};
use forge_ir::{Endianness as DataEndian, FuncRef};
use std::sync::Arc;

fn source(big: bool) -> forge_ir::Module {
    let mut module = forge_ir_llvm_parser::parse_module(
        "define win64 void @empty() { entry: ret void }
         define win64 void @second() { entry: ret void }",
    )
    .unwrap();
    let mut layout = module.data_layout();
    layout.pointer_layout.insert(0, (3, 1));
    layout.endianness = if big {
        DataEndian::Big
    } else {
        DataEndian::Little
    };
    module.set_data_layout(layout);
    module
}

#[test]
fn request_and_response_keep_object_facts_independent_of_pointer_layout() {
    let compiler = MachineCompiler::new(Arc::new(x86::TargetMachine::new()));
    let abi = forge_abi::builtin::registry().unwrap();
    let link = abi.link_tables(compiler.isa()).unwrap();
    let resources = CompileResources::default();
    for (arch, endian) in [
        (Architecture::Msp430, Endianness::Little),
        (Architecture::I386, Endianness::Little),
        (Architecture::X86_64_X32, Endianness::Little),
        (Architecture::Aarch64_Ilp32, Endianness::Little),
        (Architecture::PowerPc, Endianness::Big),
    ] {
        // 这些是格式/契约测试，空函数字节不作为相应 ISA 原生执行证据。
        let target = Arc::new(TargetConfig::new(BinaryFormat::Elf, arch, endian).unwrap());
        let module = source(endian == Endianness::Big);
        let options = CompileOptions::off().with_object_target(Some(target.clone()));
        let request = FunctionRequest {
            input: CompileInput::Module {
                module: &module,
                entry: FuncRef::new(0),
            },
            options: &options,
            abi: &abi,
            resources: &resources,
        };
        let artifact = compiler.compile(&request).unwrap();
        assert!(Arc::ptr_eq(
            artifact.function.target.object_target().unwrap(),
            &target
        ));
        assert_eq!(artifact.function.target.pointer_bits(), 24);
        let frame = plugin_abi::encode_request(&module, FuncRef::new(0), &options, &abi).unwrap();
        let decoded = plugin_abi::decode_request(&frame).unwrap();
        assert_eq!(decoded.options.object_target(), Some(&target));
        let output = plugin_abi::compile(
            x86::TargetMachine::new(),
            &frame,
            forge_codegen::CancellationToken::new(),
        )
        .unwrap();
        let received = plugin_abi::decode_compiled(output.bytes()).unwrap();
        request
            .validate_artifact(compiler.isa(), &link, &received)
            .unwrap();
        assert_eq!(received.function.target.object_target(), Some(&target));
        let absent = CompileOptions::off();
        assert!(
            FunctionRequest {
                options: &absent,
                ..request
            }
            .validate_artifact(compiler.isa(), &link, &received)
            .is_err()
        );
    }
}

#[test]
fn derived_contexts_replace_object_contract_and_empty_modules_keep_it() {
    let source = source(false);
    let a = Arc::new(
        TargetConfig::new(BinaryFormat::Elf, Architecture::I386, Endianness::Little).unwrap(),
    );
    let b = Arc::new(
        TargetConfig::new(BinaryFormat::Coff, Architecture::I386, Endianness::Little).unwrap(),
    );
    let context = CompileContext::new(
        Arc::new(x86::TargetMachine::new()),
        CompileOptions::off().with_object_target(Some(a.clone())),
    );
    for parallel in [Parallelism::Serial, Parallelism::Threads(2)] {
        for target in [Some(a.clone()), Some(b.clone()), None] {
            let derived = context.clone().with_options(
                CompileOptions::off()
                    .with_parallel(parallel)
                    .with_object_target(target.clone()),
            );
            let compiled = CompileSession::from_context(Arc::new(derived))
                .compile_module(&source)
                .unwrap();
            assert_eq!(compiled.target().object_target(), target.as_ref());
            for unit in compiled.iter_units() {
                assert!(Arc::ptr_eq(
                    &unit.artifact.function.target,
                    compiled.target()
                ));
                assert_eq!(
                    unit.artifact.signature.target.object_target(),
                    target.as_ref()
                );
            }
        }
    }
    let empty = CompileSession::from_context(Arc::new(context))
        .compile_module(&forge_ir::Module::new())
        .unwrap();
    assert!(Arc::ptr_eq(empty.target().object_target().unwrap(), &a));
    let opposite = Arc::new(
        TargetConfig::new(BinaryFormat::Elf, Architecture::PowerPc, Endianness::Big).unwrap(),
    );
    let error = CompileSession::new(x86::TargetMachine::new())
        .with_options(CompileOptions::off().with_object_target(Some(opposite)))
        .compile_module(&source)
        .err()
        .expect("opposite endian must fail");
    assert!(error.to_string().contains("endianness differ"));
}

#[test]
fn macho_platform_record_is_exact_and_malformed_object_frames_are_rejected() {
    // 手写头与 LC_BUILD_VERSION，不用同一编码器生成预期平台号和版本。
    let mut bytes = Vec::new();
    for word in [
        0xfeed_faceu32,
        7,
        3,
        1,
        1,
        24,
        0,
        0x32,
        24,
        0x1234,
        0x000d_0207,
        0x0011_0309,
        0,
    ] {
        bytes.extend_from_slice(&word.to_le_bytes());
    }
    let target = Arc::new(TargetConfig::from_object(&bytes).unwrap());
    let module = source(false);
    let options = CompileOptions::off().with_object_target(Some(target.clone()));
    let frame = plugin_abi::encode_request(
        &module,
        FuncRef::new(0),
        &options,
        &forge_abi::builtin::registry().unwrap(),
    )
    .unwrap();
    let decoded = plugin_abi::decode_request(&frame).unwrap();
    let build = decoded
        .options
        .object_target()
        .unwrap()
        .macho_attributes()
        .unwrap()
        .build_version
        .unwrap();
    assert_eq!(
        (build.platform.0, build.minos.0, build.sdk.0),
        (0x1234, 0x000d_0207, 0x0011_0309)
    );
    let normalized = target.to_object().unwrap();
    let offset = frame
        .windows(normalized.len())
        .position(|bytes| bytes == normalized)
        .unwrap();
    for end in offset..offset + normalized.len() {
        assert!(plugin_abi::decode_request(&frame[..end]).is_err());
    }
    let mut bad_presence = frame.clone();
    bad_presence[offset - 8..offset - 4].copy_from_slice(&2u32.to_le_bytes());
    assert!(plugin_abi::decode_request(&bad_presence).is_err());
    let mut trailing = frame.clone();
    trailing.insert(offset + normalized.len(), 0);
    trailing[offset - 4..offset].copy_from_slice(&(normalized.len() as u32 + 1).to_le_bytes());
    assert!(
        plugin_abi::decode_request(&trailing)
            .err()
            .expect("trailing object bytes must fail")
            .contains("noncanonical")
    );
    let mut oversized = frame[..offset].to_vec();
    oversized[offset - 4..offset].copy_from_slice(&65_537u32.to_le_bytes());
    oversized.resize(offset + 65_537, 0);
    assert!(
        plugin_abi::decode_request(&oversized)
            .err()
            .expect("oversized target must fail before parsing")
            .contains("resource limit")
    );
    let mut old = frame;
    old[8..12].copy_from_slice(&20u32.to_le_bytes());
    assert!(plugin_abi::decode_request(&old).is_err());
}
