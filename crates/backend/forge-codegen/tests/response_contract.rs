//! 响应是否属于请求由公共边界判断，不能依赖插件传输或 64 位宿主假设。
use forge_codegen::{
    CompileInput, CompileOptions, CompileResources, CompiledArtifact, ErasedCompiler,
    FunctionRequest, MachineCompiler, TargetFeatures, TargetSpec, x86,
};
use forge_ir::{
    CallConvId, Endianness, FuncRef, FunctionBuilder, FunctionSignature, Module, TargetTriple,
    TypeId,
};
use std::sync::Arc;

fn source(pointer: u32, endian: Endianness) -> Module {
    let mut module = Module::new();
    module.set_target_triple("external-vendor-system-abi-revision");
    {
        let mut store = module.types.borrow_mut();
        store.data_layout.pointer_layout.insert(0, (pointer, 1));
        store.data_layout.endianness = endian;
    }
    let mut builder = FunctionBuilder::new(
        "entry",
        module.types.clone(),
        FunctionSignature::new(&[(TypeId::PTR, "value")], &[])
            .with_calling_convention(CallConvId::named("win64")),
    );
    builder.create_entry_block();
    builder.ret(&[]);
    module.add_function(builder.finish().unwrap());
    module
}

fn replace_target(artifact: &mut CompiledArtifact, target: TargetSpec) {
    // 故意同时篡改两份公开目标；源契约保留原始快照，不能以相同调用域掩盖它。
    let target = Arc::new(target);
    artifact.function.target = target.clone();
    artifact.signature.target = target;
}

#[test]
fn explicit_narrow_and_big_endian_requests_use_the_same_response_boundary() {
    let compiler =
        MachineCompiler::new(Arc::new(x86::TargetMachine::new())).with_name("external_compiler");
    let abi = forge_abi::builtin::registry().unwrap();
    let link = abi.link_tables(compiler.isa()).unwrap();
    let options = CompileOptions::off();
    let resources = CompileResources::default();
    for pointer in [1, 2, 3, 4, 8] {
        for endian in [Endianness::Little, Endianness::Big] {
            let module = source(pointer, endian);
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
            request
                .validate_artifact(compiler.isa(), &link, &artifact)
                .unwrap();
            assert_eq!(artifact.function.target.pointer_bits(), pointer * 8);
            assert_eq!(artifact.function.target.endian(), endian);
            let standalone = FunctionRequest {
                input: CompileInput::Function {
                    function: module.get_function(FuncRef::new(0)),
                    target: module.target_triple.as_ref(),
                },
                ..request
            };
            standalone
                .validate_artifact(compiler.isa(), &link, &artifact)
                .unwrap();
            // 缺少环境是另一个请求，不能解释成通配符。
            let unspecified = FunctionRequest {
                input: CompileInput::Function {
                    function: standalone.function().unwrap(),
                    target: None,
                },
                ..standalone
            };
            assert!(
                unspecified
                    .validate_artifact(compiler.isa(), &link, &artifact)
                    .is_err()
            );
        }
    }
}

#[test]
fn target_source_and_internal_signature_disagreements_are_rejected() {
    let module = source(3, Endianness::Big);
    let compiler = MachineCompiler::new(Arc::new(x86::TargetMachine::new()));
    let abi = forge_abi::builtin::registry().unwrap();
    let link = abi.link_tables(compiler.isa()).unwrap();
    let options = CompileOptions::off();
    let resources = CompileResources::default();
    let request = FunctionRequest {
        input: CompileInput::Module {
            module: &module,
            entry: FuncRef::new(0),
        },
        options: &options,
        abi: &abi,
        resources: &resources,
    };
    let original = compiler.compile(&request).unwrap();
    for change in 0..12 {
        let mut artifact = original.clone();
        let target = &original.function.target;
        let mut layout = target.data_layout().clone();
        let mut triple = target.triple().cloned();
        let mut features = target.features().clone();
        let mut isa = target.isa().to_owned();
        match change {
            0 => isa = "another_isa".into(),
            1 => triple = Some(TargetTriple::parse("external-vendor-other-abi")),
            2 => {
                layout.pointer_layout.insert(0, (2, 1));
            }
            // 未使用标量的对齐也是请求事实，不能只看入口中实际用到的类型。
            3 => {
                layout.integer_alignments.insert(64, 16);
            }
            4 => features = TargetFeatures::from_names(["external-extension"]).unwrap(),
            5 => {
                artifact.object_link = Arc::new(Default::default());
            }
            6 => artifact.signature.source.params.clear(),
            7 => artifact.signature.conv = CallConvId::named("other-c"),
            8 => artifact.signature.entry_plan.variadic = true,
            9 => artifact.signature.original_entry_plan.variadic = true,
            10 => artifact.signature.abi.as_mut().unwrap().variadic = true,
            11 => {
                // 同一调用域和布局，内部契约却属于另一个特性请求。
                let other_options = CompileOptions::off().with_target_features(
                    TargetFeatures::from_names(["external-extension"]).unwrap(),
                );
                let other = compiler
                    .compile(&FunctionRequest {
                        options: &other_options,
                        ..request
                    })
                    .unwrap();
                artifact.signature.contract = other.signature.contract;
            }
            _ => unreachable!(),
        }
        if change < 5 {
            replace_target(
                &mut artifact,
                TargetSpec::new(isa, triple, layout, target.int_widths().to_vec(), features)
                    .unwrap(),
            );
        }
        let error = request
            .validate_artifact(compiler.isa(), &link, &artifact)
            .unwrap_err();
        let expected = match change {
            0..=4 => "compiled target differs from requested target",
            5 => "compiled object link contract differs from requested contract",
            6 | 7 => "compiled signature differs from requested source contract",
            8 | 10 => "signature variadic flags disagree",
            9 | 11 => "signature and exact contract disagree",
            _ => unreachable!(),
        };
        assert!(
            error.to_string().contains(expected),
            "change={change}: {error}"
        );
        // 核对只读，不纠正或污染请求／原始响应；后续有效响应仍可使用。
        request
            .validate_artifact(compiler.isa(), &link, &original)
            .unwrap();
    }
    let mut split = original.clone();
    split.function.target = Arc::new(
        TargetSpec::new(
            "another_isa".into(),
            None,
            original.function.target.data_layout().clone(),
            vec![8],
            Default::default(),
        )
        .unwrap(),
    );
    assert!(
        request
            .validate_artifact(compiler.isa(), &link, &split)
            .unwrap_err()
            .to_string()
            .contains("code and signature targets disagree")
    );
    let invalid = FunctionRequest {
        input: CompileInput::Module {
            module: &module,
            entry: FuncRef::new(9),
        },
        ..request
    };
    assert!(
        invalid
            .validate_artifact(compiler.isa(), &link, &original)
            .is_err()
    );
}
