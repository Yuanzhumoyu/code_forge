//! 同名外部后端的编译能力随产物传递；只比较字节，绝不执行测试重定位的地址。
#![cfg(all(feature = "jit", target_arch = "x86_64"))]
#[path = "common/host_machine.rs"]
mod host_machine;

use forge_codegen::{
    CompileContext, CompileOptions, CompileSession, CompiledModule, RelocKind, RelocPatcher,
    jit::JitLoader,
};
use forge_ir::{Endianness, IrError};
use std::sync::{
    Arc, Weak,
    atomic::{AtomicUsize, Ordering},
};

struct ObservedPatcher {
    calls: Arc<AtomicUsize>,
    fail: bool,
}

impl RelocPatcher for ObservedPatcher {
    fn encode(
        &self,
        field: &mut [u8],
        kind: RelocKind,
        _: &str,
        value: i128,
        endian: Endianness,
    ) -> Result<(), IrError> {
        self.calls.fetch_add(1, Ordering::SeqCst);
        if self.fail && kind.is_absolute() {
            field.fill(0xff);
            return Err(IrError::Emit("artifact patcher rejected relocation".into()));
        }
        forge_isa_runtime::relocation::write_integer(field, value, kind.is_relative(), endian)
    }
}

fn context(
    machine: host_machine::ExternalMachine,
) -> Arc<CompileContext<host_machine::ExternalMachine>> {
    Arc::new(
        CompileContext::new(Arc::new(machine.without_host()), CompileOptions::off())
            .with_abi_registry(Arc::new(host_machine::abi_registry())),
    )
}

fn compile(
    context: Arc<CompileContext<host_machine::ExternalMachine>>,
    name: &str,
) -> CompiledModule {
    // 分支产生局部标签；全局地址的绝对重定位留给链接器，数值很小也不会解引用。
    let mut source = forge_ir_llvm_parser::parse_module(&format!(
        "@opaque = external global i8
         define ptr @{name}(i64 %x) {{
         entry: %c = icmp eq i64 %x, 0 br i1 %c, label %yes, label %no
         yes: ret ptr @opaque
         no: ret ptr null }}"
    ))
    .unwrap();
    for f in source.iter_functions_mut() {
        f.calling_convention = forge_ir::CallConvId::named(host_machine::CONVENTION);
    }
    CompileSession::from_context(context)
        .compile_module(&source)
        .unwrap()
}

#[test]
fn each_artifact_keeps_its_encoder_after_the_compilation_context_is_dropped() {
    let loader_calls = Arc::new(AtomicUsize::new(0));
    let loader_queries = Arc::new(AtomicUsize::new(0));
    let loader_patcher: Arc<dyn RelocPatcher> = Arc::new(ObservedPatcher {
        calls: loader_calls.clone(),
        fail: true,
    });
    let mut jit = JitLoader::from_context(context(
        host_machine::ExternalMachine::new().with_patcher(&loader_patcher, loader_queries.clone()),
    ));
    jit.register_external("opaque", 0x1234).unwrap();
    let mut observations = Vec::new();
    let mut link = jit.link_session();
    for (name, custom) in [("first", true), ("second", true), ("generic", false)] {
        let calls = Arc::new(AtomicUsize::new(0));
        let queries = Arc::new(AtomicUsize::new(0));
        let patcher: Arc<dyn RelocPatcher> = Arc::new(ObservedPatcher {
            calls: calls.clone(),
            fail: false,
        });
        let weak = Arc::downgrade(&patcher);
        let machine = if custom {
            host_machine::ExternalMachine::new().with_patcher(&patcher, queries.clone())
        } else {
            host_machine::ExternalMachine::new()
        };
        let artifact = compile(context(machine), name);
        let unit = artifact.unit(name).unwrap();
        assert_eq!(
            unit.artifact.relocations.patcher().unwrap().is_some(),
            custom
        );
        let original = unit.artifact.function.clone();
        assert!(!original.relocations.is_empty());
        let before = calls.load(Ordering::SeqCst);
        if custom {
            assert!(before > 0, "local labels must use the captured encoder");
            assert_eq!(
                queries.load(Ordering::SeqCst),
                1,
                "derived module requests must not query again"
            );
        }
        drop(patcher);
        assert_eq!(
            weak.upgrade().is_some(),
            custom,
            "artifact must own the capability"
        );
        let id = link.add(artifact).unwrap();
        observations.push((name, id, original, calls, before, weak, custom));
    }
    link.finish().unwrap();
    for (name, id, original, calls, before, weak, custom) in observations {
        let module = jit.module(id).unwrap();
        let address = jit.get_ptr(name).unwrap() as u64;
        let mut expected = original.code.clone();
        for reloc in &original.relocations {
            let target = reloc
                .symbol
                .code_address(address, expected.len())
                .unwrap()
                .or_else(|| module.lookup(&reloc.symbol))
                .or_else(|| reloc.symbol.name().and_then(|n| jit.lookup_symbol(n)))
                .unwrap();
            forge_isa_runtime::relocation::apply(&mut expected, reloc, target, address, None)
                .unwrap();
        }
        assert_eq!(jit.function(name).unwrap().code, expected);
        assert_eq!(
            calls.load(Ordering::SeqCst) - before,
            if custom {
                original.relocations.len()
            } else {
                0
            }
        );
        assert!(
            weak.upgrade().is_none(),
            "finished linking releases the encoder"
        );
    }
    assert_eq!(loader_queries.load(Ordering::SeqCst), 1);
    assert_eq!(
        loader_calls.load(Ordering::SeqCst),
        0,
        "loader encoder must never interpret artifacts"
    );
}

#[test]
fn artifact_encoder_failure_rolls_back_the_transaction() {
    let mut jit = JitLoader::from_context(context(host_machine::ExternalMachine::new()));
    jit.register_external("opaque", 0x1234).unwrap();
    let old = jit
        .install(compile(
            context(host_machine::ExternalMachine::new()),
            "old",
        ))
        .unwrap();
    let old_code = jit.function("old").unwrap().code.clone();
    // 后端仍可能发射到尾声的局部分支；只让外部绝对地址失败，定位最终链接边界。
    let calls = Arc::new(AtomicUsize::new(0));
    let patcher: Arc<dyn RelocPatcher> = Arc::new(ObservedPatcher {
        calls: calls.clone(),
        fail: true,
    });
    let weak: Weak<dyn RelocPatcher> = Arc::downgrade(&patcher);
    let mut source = forge_ir_llvm_parser::parse_module(
        "@opaque = external global i8 define ptr @bad() { entry: ret ptr @opaque }",
    )
    .unwrap();
    source
        .get_function_mut(forge_ir::FuncRef::new(0))
        .calling_convention = forge_ir::CallConvId::named(host_machine::CONVENTION);
    let artifact = CompileSession::from_context(context(
        host_machine::ExternalMachine::new().with_patcher(&patcher, Arc::default()),
    ))
    .compile_module(&source)
    .unwrap();
    let before = calls.load(Ordering::SeqCst);
    drop(patcher);
    let mut link = jit.link_session();
    let good = link
        .add(compile(
            context(host_machine::ExternalMachine::new()),
            "good",
        ))
        .unwrap();
    let bad = link.add(artifact).unwrap();
    let error = link.finish().unwrap_err();
    assert!(
        error.to_string().contains("artifact patcher rejected"),
        "{error}"
    );
    assert_eq!(calls.load(Ordering::SeqCst), before + 1);
    assert!(weak.upgrade().is_none());
    assert!(jit.module(good).is_none());
    assert!(jit.module(bad).is_none());
    assert!(jit.module(old).is_some());
    assert_eq!(jit.function("old").unwrap().code, old_code);
}

#[test]
fn every_function_entry_owns_the_same_instance_capability_and_contract() {
    use forge_codegen::{CompileInput, ErasedCompiler, FunctionRequest, MachineCompiler};
    let patcher: Arc<dyn RelocPatcher> = Arc::new(ObservedPatcher {
        calls: Arc::default(),
        fail: false,
    });
    let weak = Arc::downgrade(&patcher);
    let machine =
        Arc::new(host_machine::ExternalMachine::new().with_patcher(&patcher, Arc::default()));
    let abi = Arc::new(host_machine::abi_registry());
    let mut source =
        forge_ir_llvm_parser::parse_module("define i64 @answer() { entry: ret i64 7 }").unwrap();
    source
        .get_function_mut(forge_ir::FuncRef::new(0))
        .calling_convention = forge_ir::CallConvId::named(host_machine::CONVENTION);
    let session = CompileSession::from_context(Arc::new(CompileContext::new_with_abi(
        machine.clone(),
        CompileOptions::off(),
        abi.clone(),
    )));
    let function = source.get_function(forge_ir::FuncRef::new(0));
    let direct = session.compile(function).unwrap();
    let (allocated, allocation) = session.compile_with_alloc(function).unwrap();
    assert_eq!(
        allocation.call_layout.as_ref(),
        Some(&allocated.signature.entry_plan)
    );
    let grouped = session
        .compile_module(&source)
        .unwrap()
        .into_parts()
        .functions
        .pop()
        .unwrap()
        .artifact;
    let signature = forge_ir::FunctionSignature::new(&[], &[forge_ir::TypeId::I64])
        .with_calling_convention(function.calling_convention.clone());
    let built = session
        .add_function("answer", &signature, |b| {
            b.create_entry_block();
            let value = b.constant(7i64);
            b.ret(&[value]);
        })
        .unwrap();
    let erased = MachineCompiler::new(machine.clone())
        .compile(&FunctionRequest {
            input: CompileInput::Function {
                function,
                target: None,
            },
            options: &CompileOptions::off(),
            abi: &abi,
            resources: &Default::default(),
        })
        .unwrap();
    let artifacts = [direct, allocated, grouped, built, erased];
    for artifact in &artifacts {
        assert_eq!(artifact.signature, artifacts[0].signature);
        assert_eq!(artifact.function.code, artifacts[0].function.code);
        let forge_codegen::RelocationCapability::Backend(captured) = &artifact.relocations else {
            panic!("every compile entry must retain the backend capability");
        };
        assert!(Arc::ptr_eq(captured, &patcher));
    }
    // 机器只持 Weak；移除请求、适配器和原所有者后，产物本身必须继续保活编码器。
    drop(session);
    drop(machine);
    drop(patcher);
    assert!(weak.upgrade().is_some());
    drop(artifacts);
    assert!(weak.upgrade().is_none());
}

#[test]
fn decoded_capability_never_becomes_a_generic_or_loader_encoder() {
    let local = compile(context(host_machine::ExternalMachine::new()), "serialized");
    let mut unit = local.into_parts().functions.pop().unwrap();
    let bytes = forge_codegen::plugin_abi::encode_compiled(&unit.artifact).unwrap();
    unit.artifact = forge_codegen::plugin_abi::decode_compiled(&bytes).unwrap();
    assert!(matches!(
        unit.artifact.relocations,
        forge_codegen::RelocationCapability::Unavailable
    ));
    assert!(!unit.artifact.function.relocations.is_empty());
    let mut jit = JitLoader::from_context(context(host_machine::ExternalMachine::new()));
    jit.set_symbol_resolver(|_| panic!("missing capability must fail before name resolution"));
    let error = jit.install(CompiledModule::single(unit)).unwrap_err();
    assert!(
        error
            .to_string()
            .contains("relocation capability was not delivered"),
        "{error}"
    );
    assert!(jit.get_ptr("serialized").is_none());
}
