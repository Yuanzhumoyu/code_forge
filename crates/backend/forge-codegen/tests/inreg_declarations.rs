//! 自定义声明动作贯穿入口、直接／间接调用和返回；共享管线不判断 ISA 名称。
use forge_abi::{
    AbiRegistry, RetLoc,
    binding::RegSelector,
    rules::{ClassAction, ClassRule, SlotsSpec},
};
use forge_codegen::{CompileContext, CompileOptions, CompileSession, TargetMachine};
use forge_ir::{
    CallConvId, CallSite, FuncRef, FunctionBuilder, FunctionSignature, Module, TypeId,
    ir::function::ParamAttributes,
};
use std::sync::Arc;

const CONVENTION: &str = "explicit_inreg";

fn marked_rule(pool: &str) -> ClassRule {
    ClassRule {
        when: Default::default(),
        inreg: true,
        requires_registers: false,
        do_: ClassAction::Direct {
            pool: pool.into(),
            slots: SlotsSpec::Fixed(1),
            mapping: Default::default(),
            on_exhaustion: Default::default(),
            start_align: Default::default(),
        },
    }
}

fn registry(isa: &str, base: &str, input: &str, output: &str) -> AbiRegistry {
    let mut registry = forge_abi::builtin::registry().unwrap();
    let mut rules = registry.rules(base).unwrap().clone();
    rules.name = CONVENTION.into();
    rules.aliases.clear();
    rules.classify.insert(0, marked_rule("marked_input"));
    rules.ret_classify.insert(0, marked_rule("marked_output"));
    registry.insert_rules(rules).unwrap();
    let mut binding = registry.binding(isa, base).unwrap().clone();
    binding.conv = CONVENTION.into();
    binding.frontend.clear();
    binding
        .pools
        .insert("marked_input".into(), vec![RegSelector::Name(input.into())]);
    binding.pools.insert(
        "marked_output".into(),
        vec![RegSelector::Name(output.into())],
    );
    registry.insert_binding(binding).unwrap();
    registry
}

fn module(base: &str) -> Module {
    let marked = ParamAttributes {
        inreg: true,
        ..Default::default()
    };
    let mut module = Module::new();
    let mut b = FunctionBuilder::new(
        "marked_double",
        module.types.clone(),
        FunctionSignature::new(&[(TypeId::F64, "value")], &[TypeId::F64])
            .with_calling_convention(CallConvId::named(CONVENTION)),
    );
    let (_, args) = b.create_entry_block();
    let doubled = b.fadd(args[0], args[0]);
    b.ret(&[doubled]);
    let mut function = b.finish().unwrap();
    function.param_attrs = vec![marked.clone()];
    function.ret_attrs = vec![marked.clone()];
    let callee = module.add_function(function);
    for indirect in [false, true] {
        let params = if indirect {
            vec![(TypeId::PTR, "callee"), (TypeId::F64, "value")]
        } else {
            vec![(TypeId::F64, "value")]
        };
        let mut b = FunctionBuilder::new(
            if indirect { "indirect" } else { "direct" },
            module.types.clone(),
            FunctionSignature::new(&params, &[TypeId::F64])
                .with_calling_convention(CallConvId::named(base)),
        );
        let (_, args) = b.create_entry_block();
        let site = CallSite {
            convention: Some(CallConvId::named(CONVENTION)),
            ret_attrs: vec![marked.clone()],
            ..Default::default()
        };
        let result = if indirect {
            b.call_indirect_with_site(
                args[0],
                &[args[1]],
                &[TypeId::F64],
                std::slice::from_ref(&marked),
                site,
            )
        } else {
            b.call_with_site(
                callee,
                &[args[0]],
                &[TypeId::F64],
                std::slice::from_ref(&marked),
                site,
            )
        };
        b.ret(&result);
        module.add_function(b.finish().unwrap());
    }
    module
}

fn check<M: TargetMachine + 'static>(machine: M, base: &str, input: &str, output: &str) {
    let registry = registry(machine.isa_info().name(), base, input, output);
    let context = Arc::new(CompileContext::new_with_abi(
        Arc::new(machine),
        CompileOptions::off(),
        Arc::new(registry),
    ));
    let compiled = CompileSession::from_context(context)
        .compile_module(&module(base))
        .unwrap();
    let plan = &compiled
        .signature("marked_double")
        .unwrap()
        .original_entry_plan;
    assert_eq!(plan.args[0].place.as_reg().unwrap().name, input);
    assert!(matches!(plan.ret, RetLoc::Reg { ref reg } if reg.name == output));
    for name in ["marked_double", "direct", "indirect"] {
        assert!(!compiled.function(name).unwrap().code.is_empty());
    }
}

#[test]
fn inreg_declarations_compile_entry_direct_indirect_and_return_on_independent_backends() {
    check(
        forge_codegen::x86::TargetMachine::new(),
        "win64",
        "XMM3",
        "XMM2",
    );
    check(
        forge_codegen::arm64::TargetMachine::new(),
        "aapcs64",
        "Q3",
        "Q2",
    );
    check(
        forge_codegen::riscv64::TargetMachine::new(),
        "lp64d",
        "F13",
        "F12",
    );
}

#[cfg(all(feature = "jit", target_arch = "x86_64"))]
#[test]
fn inreg_custom_floating_pools_execute_direct_and_indirect_boundaries() {
    let base = if cfg!(target_os = "windows") {
        "win64"
    } else {
        "sysv64"
    };
    for options in [
        CompileOptions::off(),
        CompileOptions::speed(forge_opt::OptimizationLevel::O2),
    ] {
        let abi = registry("x86_64", base, "XMM3", "XMM2");
        let context = Arc::new(CompileContext::new_with_abi(
            Arc::new(forge_codegen::x86::TargetMachine::new()),
            options,
            Arc::new(abi),
        ));
        let mut jit = forge_codegen::jit::JitLoader::from_context(context);
        jit.compile_module(&module(base)).unwrap();
        let address = jit.lookup_symbol("marked_double").unwrap() as *const ();
        let direct = jit.bind::<extern "C" fn(f64) -> f64>("direct").unwrap();
        let indirect = jit
            .bind::<extern "C" fn(*const (), f64) -> f64>("indirect")
            .unwrap();
        for value in [0.0, -0.0, 1.25, -7.5, 1024.0, f64::INFINITY] {
            // SAFETY: 外层使用独立宿主 ABI；内部指针指向仍由 jit 持有的声明匹配函数。
            assert_eq!(
                unsafe { direct.call(value) }.to_bits(),
                (value + value).to_bits()
            );
            assert_eq!(
                unsafe { indirect.call(address, value) }.to_bits(),
                (value + value).to_bits()
            );
        }
    }
}

#[test]
fn plugin_request_preserves_inreg_rules_and_actual_plan() {
    let source = module("win64");
    let abi = registry("x86_64", "win64", "XMM3", "XMM2");
    let options = CompileOptions::off();
    let bytes = forge_codegen::plugin_abi::encode_request(&source, FuncRef::new(0), &options, &abi)
        .unwrap();
    let received = forge_codegen::plugin_abi::decode_request(&bytes).unwrap();
    let expected = AbiRegistry::decode_snapshot(&abi.encode_snapshot().unwrap()).unwrap();
    assert_eq!(received.abi.rules(CONVENTION), expected.rules(CONVENTION));
    let remote = forge_codegen::plugin_abi::decode_compiled(
        forge_codegen::plugin_abi::compile(
            forge_codegen::x86::TargetMachine::new(),
            &bytes,
            forge_codegen::CancellationToken::new(),
        )
        .unwrap()
        .bytes(),
    )
    .unwrap();
    let context = Arc::new(CompileContext::new_with_abi(
        Arc::new(forge_codegen::x86::TargetMachine::new()),
        options,
        Arc::new(abi),
    ));
    let local = CompileSession::from_context(context)
        .compile_module(&source)
        .unwrap();
    assert_eq!(&remote.signature, local.signature("marked_double").unwrap());
    assert_eq!(
        remote.function.code,
        local.function("marked_double").unwrap().code
    );
}
