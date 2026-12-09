//! 目标布局准入不依赖优化、调用指令或验证器开关。
use forge_codegen::{CompileOptions, CompileSession, Parallelism, VerifyLevel, x86};
use forge_ir::{
    DataLayout, Endianness, FuncRef, FunctionBuilder, FunctionSignature, Module, TypeContext,
};

fn module() -> Module {
    forge_ir_llvm_parser::parse_module("define void @entry() { entry: ret void }").unwrap()
}

#[test]
fn all_compilation_entries_reject_a_foreign_module_member_before_optimization() {
    for parallel in [Parallelism::Serial, Parallelism::Threads(2)] {
        let mut module = module();
        let signatures = module.signature_table().unwrap();
        let session = CompileSession::new(x86::TargetMachine::new())
            .with_module_sigs(signatures)
            .with_options(
                CompileOptions::off()
                    .with_verify(VerifyLevel::Off)
                    .with_parallel(parallel),
            );
        let mut layout = module.data_layout();
        layout.pointer_layout.insert(0, (2, 2));
        // 同名、无参无返回且无调用的函数仍可能在函数体依赖模块数据布局。
        let types = TypeContext::new();
        types.borrow_mut().set_data_layout(layout.clone());
        let mut builder = FunctionBuilder::new("entry", types, FunctionSignature::new(&[], &[]));
        builder.create_entry_block();
        builder.ret(&[]);
        let foreign = builder.finish().unwrap();
        let error = session.compile(&foreign).unwrap_err();
        assert!(error.to_string().contains("data layout differs"), "{error}");
        module.replace_function(FuncRef::new(0), foreign);
        assert!(CompileSession::for_module(x86::TargetMachine::new(), &module).is_err());
        let error = match session.compile_module(&module) {
            Ok(_) => panic!("mixed layout module compiled"),
            Err(error) => error,
        };
        assert!(error.to_string().contains("data layout differs"), "{error}");
    }
}

#[test]
fn plugin_request_rejects_layout_loss_and_preserves_valid_narrow_layouts() {
    use forge_codegen::plugin_abi::{decode_request, encode_function_request, encode_request};
    let abi = forge_abi::AbiRegistry::new();
    for bytes in [1, 2, 4, 8, 16] {
        for endian in [Endianness::Little, Endianness::Big] {
            let mut module = module();
            module.set_target_triple("tiny-vendor-system-abi-revision");
            let mut layout = DataLayout::default();
            layout.pointer_layout.insert(0, (bytes, bytes));
            layout.endianness = endian;
            module.set_data_layout(layout.clone());
            let options = CompileOptions::off();
            let frame = encode_request(&module, FuncRef::new(0), &options, &abi).unwrap();
            let decoded = decode_request(&frame).unwrap();
            assert_eq!(
                decoded.module.signature_table().unwrap().data_layout(),
                &layout
            );
            assert_eq!(decoded.module.target_triple, module.target_triple);
            assert_eq!(
                decoded.module.target_triple.as_ref().unwrap().to_string(),
                "tiny-vendor-system-abi-revision"
            );
            let source = module.get_function(FuncRef::new(0));
            let frame =
                encode_function_request(source, module.target_triple.as_ref(), &options, &abi)
                    .unwrap();
            let decoded = decode_request(&frame).unwrap();
            assert!(!decoded.module_signatures);
            assert_eq!(decoded.module.data_layout(), layout);
            assert_eq!(decoded.module.target_triple, module.target_triple);
            // 只改变模块类型上下文，不改变原函数；编码器必须在序列化前诊断。
            module.types = TypeContext::new();
            module.types.borrow_mut().data_layout.aggregate_align = 32;
            let error = encode_request(&module, FuncRef::new(0), &options, &abi).unwrap_err();
            assert!(error.contains("data layout differs"), "{error}");
        }
    }
}

#[test]
fn builder_entry_preserves_the_explicit_module_layout() {
    // 无参数 void 函数不借助指针执行；检查的是请求到产物的布局传递。
    for bytes in [2, 4, 8] {
        let mut module = Module::new();
        let mut layout = module.data_layout();
        layout.pointer_layout.insert(0, (bytes, bytes));
        module.set_data_layout(layout.clone());
        let session = CompileSession::for_module(x86::TargetMachine::new(), &module)
            .unwrap()
            .with_options(CompileOptions::off());
        let signature = session
            .add_function("empty", &FunctionSignature::new(&[], &[]), |b| {
                b.create_entry_block();
                b.ret(&[]);
            })
            .unwrap()
            .signature;
        assert_eq!(signature.target.data_layout(), &layout);
        assert_eq!(signature.target.pointer_bits(), bytes * 8);
    }
}

#[test]
#[cfg(feature = "jit")]
fn jit_builder_cannot_override_its_context_layout_or_consume_a_failed_index() {
    use forge_codegen::jit::JitLoader;
    let mut module = Module::new();
    let mut layout = module.data_layout();
    layout.pointer_layout.insert(0, (4, 4));
    module.set_data_layout(layout.clone());
    let session = CompileSession::for_module(x86::TargetMachine::new(), &module)
        .unwrap()
        .with_options(CompileOptions::off());
    let mut jit = JitLoader::from_context(session.context().clone());
    let signature = FunctionSignature::new(&[], &[]);
    let error = jit
        .add_function("empty", &signature, |b| {
            b.set_data_layout(DataLayout::default());
            b.create_entry_block();
            b.ret(&[]);
        })
        .unwrap_err();
    assert!(error.to_string().contains("data layout differs"));
    assert!(jit.get_ptr("empty").is_none());
    jit.add_function("empty", &signature, |b| {
        b.create_entry_block();
        b.ret(&[]);
    })
    .unwrap();
    assert_eq!(
        jit.signature("empty").unwrap().target.data_layout(),
        &layout
    );
    // 前一次失败不能占用编号 0；随后函数以 0 引用已发布的 empty。只链接，不执行。
    jit.add_function("caller", &signature, |b| {
        b.create_entry_block();
        b.call(FuncRef::new(0), &[], &[]);
        b.ret(&[]);
    })
    .unwrap();
    assert_eq!(
        jit.signature("caller").unwrap().target.data_layout(),
        &layout
    );
}
