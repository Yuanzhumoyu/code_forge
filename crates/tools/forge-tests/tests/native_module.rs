//! 原生完整模块按实际定义契约执行；私有名字、声明、实例能力和源码通道均保留。
#![cfg(all(windows, target_arch = "x86_64"))]

use code_forge::SymbolRef;
use code_forge::backend::{
    CompileContext, CompileOptions, CompileSession, CompiledModule, RelocationCapability,
    RuntimeCapability, RuntimeResolver, arm64, riscv64, x86,
};
use code_forge::prelude::*;
use forge_tests::exec::executor::{Executor, NativeExecutor};
use forge_tests::exec::{NativeArguments, NativeResult, PreparedNativeModule};
use std::sync::{
    Arc,
    atomic::{AtomicUsize, Ordering},
};
#[path = "common/artifact_observer.rs"]
mod artifact_observer;

fn context(options: CompileOptions) -> Arc<CompileContext<x86::TargetMachine>> {
    Arc::new(CompileContext::new(
        Arc::new(x86::TargetMachine::new()),
        options,
    ))
}

fn compile(source: &str, options: CompileOptions) -> CompiledModule {
    CompileSession::from_context(context(options))
        .compile_module(&forge_ir_llvm_parser::parse_module(source).unwrap())
        .unwrap()
}

fn execute(
    modules: &[&CompiledModule],
    module: usize,
    name: &str,
    args: &[u64],
) -> Result<u64, String> {
    NativeExecutor::execute_modules(context(CompileOptions::off()), modules, module, name, args)
}

fn call(
    prepared: &PreparedNativeModule<x86::TargetMachine>,
    module: usize,
    name: &str,
    args: &[u64],
) -> Result<u64, String> {
    let call = prepared.prepare(
        module,
        name,
        NativeArguments::Integer,
        NativeResult::Integer,
    )?;
    // SAFETY: 夹具中的函数仅访问完整模块保有的数据，指针形参只用于位模式运算。
    unsafe { call.call(args) }
}

#[test]
fn native_modules_execute_private_and_import_entries_with_mixed_types() {
    for options in [
        CompileOptions::off(),
        CompileOptions::speed(OptimizationLevel::O2),
    ] {
        let caller = compile(
            r#"
declare i64 @mixed(ptr, i8 signext, i32)
define private i64 @entry(ptr %p, i8 signext %small, i32 %word) {
    %r = call i64 @mixed(ptr %p, i8 signext %small, i32 %word)
    ret i64 %r
}"#,
            options.clone(),
        );
        let provider = compile(
            r#"
@bias = private global i64 7
define i64 @mixed(ptr %p, i8 signext %small, i32 %word) {
    %p64 = ptrtoint ptr %p to i64
    %s64 = sext i8 %small to i64
    %w64 = zext i32 %word to i64
    %bias = load i64, ptr @bias
    %first = add i64 %p64, %s64
    %second = add i64 %first, %w64
    %r = add i64 %second, %bias
    ret i64 %r
}"#,
            options.clone(),
        );
        let distractor = compile(
            r#"
define private double @entry(double %x) { ret double %x }
define private double @mixed(double %x) { ret double %x }
define i64 @__forge_test_entry() { ret i64 91 }
define i64 @__forge_test_callee() { ret i64 92 }
"#,
            options,
        );
        assert_eq!(caller.imports()[0].id.index(), 0);
        assert_eq!(caller.unit("entry").unwrap().id.index(), 1);
        let before = provider.function("mixed").unwrap().code.clone();
        for (modules, selected) in [
            ([&caller, &provider, &distractor], 0),
            ([&distractor, &provider, &caller], 2),
        ] {
            let prepared =
                NativeExecutor::prepare_modules(context(CompileOptions::off()), &modules).unwrap();
            // 私有入口、导入入口、提供者入口均按同一实际定义调用；参数高位故意带噪声。
            for (module, name) in [(selected, "entry"), (selected, "mixed"), (1, "mixed")] {
                assert_eq!(
                    call(
                        &prepared,
                        module,
                        name,
                        &[0x1_0000_0100, u64::MAX - 1, 0xabcd_0000_002a]
                    )
                    .unwrap(),
                    0x1_0000_012f
                );
            }
        }
        assert_eq!(provider.function("mixed").unwrap().code, before);
    }
}

#[test]
fn native_module_returns_preserve_narrow_integer_and_pointer_bits() {
    for options in [
        CompileOptions::off(),
        CompileOptions::speed(OptimizationLevel::O2),
    ] {
        for (ty, input, expected) in [
            ("i1", 0xff, 1),
            ("i3", 0xfe, 6),
            ("i8", 0x0012_34ff, 255),
            ("i32", u64::MAX, u32::MAX as u64),
            ("ptr", 0x1234_5678_90ab_cdef, 0x1234_5678_90ab_cdef),
        ] {
            let provider = compile(
                &format!("define {ty} @identity({ty} %x) {{ ret {ty} %x }}"),
                options.clone(),
            );
            let importer = compile(&format!("declare {ty} @identity({ty})"), options.clone());
            for (modules, imported) in [([&importer, &provider], 0), ([&provider, &importer], 1)] {
                let prepared =
                    NativeExecutor::prepare_modules(context(CompileOptions::off()), &modules)
                        .unwrap();
                for selected in [imported, 1 - imported] {
                    assert_eq!(
                        call(&prepared, selected, "identity", &[input]).unwrap(),
                        expected
                    );
                }
            }
        }
    }
}

#[test]
fn native_module_call_observes_original_extension_attributes() {
    for options in [
        CompileOptions::off(),
        CompileOptions::speed(OptimizationLevel::O2),
    ] {
        for (signed, expected) in [(true, u64::MAX), (false, 255)] {
            let mut b = FunctionBuilder::new(
                "entry",
                TypeContext::new(),
                FunctionSignature::new(&[(TypeId::I8, "unused")], &[TypeId::I64]),
            );
            b.set_param_attrs(vec![code_forge::ir::ir::function::ParamAttributes {
                signext: signed,
                zeroext: !signed,
                ..Default::default()
            }]);
            b.create_entry_block();
            // 源形参未使用，直接观察 Windows x64 入参寄存器，避免 IR 扩展掩盖调用错误。
            let raw = b.inline_asm_with("o,g", "mov {0}, rcx", &[], &[TypeId::I64])[0];
            b.ret(&[raw]);
            let mut source = Module::new();
            source.add_function(b.finish().unwrap());
            let provider = CompileSession::from_context(context(options.clone()))
                .compile_module(&source)
                .unwrap();
            let attr = if signed { "signext" } else { "zeroext" };
            let importer = compile(
                &format!(
                    "declare i64 @entry(i8 {attr}) define private i64 @direct(i64 %input) {{ %x = trunc i64 %input to i8 %v = call i64 @entry(i8 {attr} %x) ret i64 %v }}"
                ),
                options.clone(),
            );
            for modules in [[&importer, &provider], [&provider, &importer]] {
                let prepared =
                    NativeExecutor::prepare_modules(context(CompileOptions::off()), &modules)
                        .unwrap();
                for selected in [0, 1] {
                    assert_eq!(
                        call(&prepared, selected, "entry", &[0x1234_00ff]).unwrap(),
                        expected
                    );
                }
                let imported = usize::from(std::ptr::eq(modules[1], &importer));
                assert_eq!(
                    call(&prepared, imported, "direct", &[0x1234_00ff]).unwrap(),
                    expected
                );
            }
        }
    }
}

struct Resolver {
    value: Arc<i64>,
    queries: Arc<AtomicUsize>,
}

impl RuntimeResolver for Resolver {
    fn resolve(&self, name: &str) -> Result<usize, IrError> {
        assert_eq!(name, "instance_data");
        self.queries.fetch_add(1, Ordering::SeqCst);
        Ok(Arc::as_ptr(&self.value) as usize)
    }
}

#[test]
fn native_module_clones_keep_instance_patchers_resolvers_and_resources() {
    let module = compile(
        "@data = external global i64 define i64 @entry() { %v = load i64, ptr @data ret i64 %v }",
        CompileOptions::off(),
    );
    let mut unit = module.unit("entry").unwrap().clone();
    // 局部编号不连续；运行时对象由实例显式提供，不借用原模块的外部全局声明。
    unit.id = FuncRef::new(19);
    let value = Arc::new(71);
    let weak = Arc::downgrade(&value);
    unit.artifact.execution.retain(value.clone());
    let queries = Arc::new(AtomicUsize::new(0));
    unit.artifact.runtime = RuntimeCapability::new(Arc::new(Resolver {
        value,
        queries: queries.clone(),
    }));
    assert!(!unit.artifact.function.relocations.is_empty());
    for relocation in &mut unit.artifact.function.relocations {
        assert!(matches!(relocation.symbol, SymbolRef::Global(_)));
        relocation.symbol = SymbolRef::Runtime("instance_data".into());
    }
    let calls = artifact_observer::observe(&mut unit.artifact);
    let before = unit.artifact.function.code.clone();
    let relocation_count = unit.artifact.function.relocations.len();
    let original = CompiledModule::single(unit);
    let cloned = original.clone();
    drop(original);
    let importer = compile("declare i64 @entry()", CompileOptions::off());
    assert_eq!(execute(&[&importer, &cloned], 0, "entry", &[]).unwrap(), 71);
    assert_eq!(queries.load(Ordering::SeqCst), 1);
    assert_eq!(calls.load(Ordering::SeqCst), relocation_count);
    assert_eq!(cloned.function("entry").unwrap().code, before);
    assert!(weak.upgrade().is_some());
    let mut unavailable = cloned.unit("entry").unwrap().clone();
    unavailable.artifact.relocations = RelocationCapability::Unavailable;
    let unavailable = CompiledModule::single(unavailable);
    assert!(
        execute(&[&unavailable], 0, "entry", &[])
            .unwrap_err()
            .contains("capability was not delivered")
    );
    assert_eq!(
        queries.load(Ordering::SeqCst),
        1,
        "缺失能力在运行时解析前拒绝"
    );
    assert_eq!(unavailable.function("entry").unwrap().code, before);
    drop(unavailable);
    drop(cloned);
    assert!(weak.upgrade().is_none());
}

#[test]
fn native_module_entries_reject_wrong_channels_and_out_of_scope_names() {
    for (source, args, message) in [
        (
            "define i64 @entry(i64 %x) { ret i64 %x }",
            vec![],
            "exact nonvariadic",
        ),
        (
            "define i64 @entry() { ret i64 7 }",
            vec![7],
            "exact nonvariadic",
        ),
        (
            "define i64 @entry(double %x) { ret i64 7 }",
            vec![7],
            "parameter type",
        ),
        (
            "define double @entry() { ret double 1.0 }",
            vec![],
            "return type",
        ),
        (
            "define void @entry() { ret void }",
            vec![],
            "exact nonvariadic",
        ),
        (
            "define i64 @entry(ptr byval(i64) %p) { ret i64 7 }",
            vec![7],
            "hidden object",
        ),
        (
            "define void @entry(ptr sret(i64) %p) { ret void }",
            vec![7],
            "hidden object",
        ),
        (
            "define i64 @entry(i64 %fixed, ...) { ret i64 %fixed }",
            vec![7],
            "exact nonvariadic",
        ),
    ] {
        let module = compile(source, CompileOptions::off());
        let error = NativeExecutor
            .exec_modules(&[&module], 0, "entry", &args)
            .unwrap_err();
        assert!(error.contains(message), "{source}: {error}");
    }
    let data = compile("@entry = global i64 7", CompileOptions::off());
    let function = compile("define i64 @entry() { ret i64 7 }", CompileOptions::off());
    let empty = compile("", CompileOptions::off());
    assert!(
        execute(&[&function], 1, "entry", &[])
            .unwrap_err()
            .contains("unknown native module")
    );
    for (modules, name) in [
        ([&data, &empty], "entry"),
        ([&empty, &function], "entry"),
        ([&function, &empty], "missing"),
    ] {
        assert!(
            execute(&modules, 0, name, &[])
                .unwrap_err()
                .contains("no function entry")
        );
    }
    // 平台可解析的函数地址也缺少交付的编译定义，不能据声明补造调用资格。
    let external = compile("declare i32 @GetCurrentProcessId()", CompileOptions::off());
    assert!(
        execute(&[&external], 0, "GetCurrentProcessId", &[])
            .unwrap_err()
            .contains("owned compiled definition")
    );
}

#[test]
fn native_modules_reject_foreign_targets_and_changed_same_named_abi() {
    let provider = compile(
        "define i64 @entry(i64 %x) { ret i64 %x }",
        CompileOptions::off(),
    );
    for foreign in [
        CompileSession::new(arm64::TargetMachine::new())
            .compile_module(&Module::new())
            .unwrap(),
        CompileSession::new(riscv64::TargetMachine::new())
            .compile_module(&Module::new())
            .unwrap(),
    ] {
        // 空的异构模块同样保留目标，不能只检查所选入口。
        assert!(
            execute(&[&provider, &foreign], 0, "entry", &[42])
                .unwrap_err()
                .contains("host call boundary")
        );
    }
    let mut registry = forge_abi::builtin::registry().unwrap();
    let mut binding = registry.binding("x86_64", "win64").unwrap().clone();
    binding.pools.get_mut("int").unwrap().swap(0, 1);
    registry.insert_binding(binding).unwrap();
    let changed = Arc::new(CompileContext::new_with_abi(
        Arc::new(x86::TargetMachine::new()),
        CompileOptions::off(),
        Arc::new(registry),
    ));
    let importer = compile("declare i64 @entry(i64)", CompileOptions::off());
    for (modules, selected) in [([&importer, &provider], 0), ([&provider, &importer], 1)] {
        assert!(
            NativeExecutor::execute_modules(changed.clone(), &modules, selected, "entry", &[42])
                .unwrap_err()
                .contains("contract mismatch")
        );
    }
    // 反向情形：产物来自改写的约定，标准上下文也不能按同名放行。
    let foreign_provider = CompileSession::from_context(changed.clone())
        .compile_module(
            &forge_ir_llvm_parser::parse_module("define i64 @entry(i64 %x) { ret i64 %x }")
                .unwrap(),
        )
        .unwrap();
    assert!(
        execute(&[&foreign_provider], 0, "entry", &[42])
            .unwrap_err()
            .contains("contract mismatch")
    );
    // 共享改写上下文虽然可生成相同 callee 计划，Rust 适配器仍须满足独立宿主 ABI。
    assert!(
        NativeExecutor::execute_modules(changed, &[&foreign_provider], 0, "entry", &[42]).is_err()
    );
}
