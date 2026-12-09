//! 实际代码、全局数据和实例资源跨准备缓存保活；编译事件证明重复调用没有重编。
#![cfg(all(windows, target_arch = "x86_64"))]
use code_forge::backend::{
    CompileContext, CompileOptions, CompileSession, CompiledModule, DiagnosticOptions,
    RelocationCapability, RuntimeCapability, RuntimeResolver, x86,
};
use code_forge::prelude::*;
use forge_test_model::{Outcome, report_test};
use forge_tests::exec::executor::NativeExecutor;
use forge_tests::exec::{NativeArguments, NativeResult};
use std::path::PathBuf;
use std::sync::{
    Arc,
    atomic::{AtomicUsize, Ordering},
};
#[path = "common/artifact_observer.rs"]
mod artifact_observer;

fn make_context(options: CompileOptions) -> Arc<CompileContext<x86::TargetMachine>> {
    Arc::new(CompileContext::new(
        Arc::new(x86::TargetMachine::new()),
        options,
    ))
}
fn compile(source: &str, options: CompileOptions) -> CompiledModule {
    CompileSession::from_context(make_context(options))
        .compile_module(&forge_ir_llvm_parser::parse_module(source).unwrap())
        .unwrap()
}
fn diagnostic_context(
    options: CompileOptions,
) -> (Arc<CompileContext<x86::TargetMachine>>, PathBuf) {
    static NEXT: AtomicUsize = AtomicUsize::new(0);
    let path = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../../../target/tmp/native-preparation-audit")
        .join(format!(
            "{}-{}.jsonl",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        ));
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    let _ = std::fs::remove_file(&path);
    let context = make_context(options.with_diagnostics(
        DiagnosticOptions::new().with_event_path(Some(path.to_str().unwrap().into())),
    ));
    (context, path)
}
fn compiled_count(path: &PathBuf) -> usize {
    match std::fs::read_to_string(path) {
        Ok(text) => text
            .lines()
            .filter(|line| line.contains("\"event\":\"COMPILE-DONE\""))
            .count(),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => 0,
        Err(error) => panic!("read compile events: {error}"),
    }
}

#[test]
fn prepared_native_aliases_share_cache_and_mutable_data() {
    report_test(
        "prepared_native_aliases_share_cache_and_mutable_data",
        || {
            for options in [
                CompileOptions::off(),
                CompileOptions::speed(OptimizationLevel::O2),
            ] {
                let provider = compile(
                    "@counter = private global i64 4 define i64 @entry(i64 %delta) { %v = load i64, ptr @counter %r = add i64 %v, %delta store i64 %r, ptr @counter ret i64 %r }",
                    options.clone(),
                );
                let importer = compile("declare i64 @entry(i64)", options.clone());
                let private = compile(
                    "define private i64 @entry(i64 %x) { %r = add i64 %x, 900 ret i64 %r }",
                    options.clone(),
                );
                let before = provider.function("entry").unwrap().code.clone();
                let (context, events) = diagnostic_context(options);
                let prepared =
                    NativeExecutor::prepare_modules(context, &[&importer, &provider, &private])
                        .unwrap();
                assert_eq!(compiled_count(&events), 0, "链接不重新编译输入");
                let imported = prepared
                    .prepare(0, "entry", NativeArguments::Integer, NativeResult::Integer)
                    .unwrap();
                assert_eq!(compiled_count(&events), 1);
                let direct = prepared
                    .clone()
                    .prepare(1, "entry", NativeArguments::Integer, NativeResult::Integer)
                    .unwrap();
                assert_eq!(
                    compiled_count(&events),
                    1,
                    "同一提供者的定义与声明共享适配器"
                );
                let separate = prepared
                    .prepare(2, "entry", NativeArguments::Integer, NativeResult::Integer)
                    .unwrap();
                assert_eq!(compiled_count(&events), 2, "同名私有函数有独立缓存身份");
                assert_eq!(provider.function("entry").unwrap().code, before);
                let fresh = NativeExecutor::prepare_modules(
                    make_context(CompileOptions::off()),
                    &[&provider],
                )
                .unwrap();
                let fresh_call = fresh
                    .prepare(0, "entry", NativeArguments::Integer, NativeResult::Integer)
                    .unwrap();
                assert_eq!(unsafe { fresh_call.call(&[1]) }.unwrap(), 5);
                drop(fresh);
                drop(fresh_call);
                drop(provider);
                drop(importer);
                drop(private);
                drop(prepared);
                for index in 0..32 {
                    let call = if index % 2 == 0 { &imported } else { &direct };
                    // SAFETY: 已交付完整可执行模块，函数只读取／更新其所属 i64 数据对象。
                    assert_eq!(unsafe { call.call(&[1]) }.unwrap(), index + 5);
                }
                assert_eq!(unsafe { separate.call(&[42]) }.unwrap(), 942);
                assert_eq!(
                    compiled_count(&events),
                    2,
                    "重复调用不编译、不重新初始化数据"
                );
                assert!(
                    unsafe { imported.call(&[]) }
                        .unwrap_err()
                        .contains("exact nonvariadic")
                );
                assert!(unsafe { direct.call(&[1, 2]) }.is_err());
                assert!(unsafe { separate.call_f64(&[1]) }.is_err());
            }
            Outcome::Executed
        },
    );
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
fn prepared_native_resources_live_until_the_last_call() {
    report_test("prepared_native_resources_live_until_the_last_call", || {
        let module = compile(
            "@data = external global i64 define i64 @entry() { %v = load i64, ptr @data ret i64 %v }",
            CompileOptions::off(),
        );
        let mut unit = module.unit("entry").unwrap().clone();
        unit.id = FuncRef::new(19);
        let value = Arc::new(71);
        let weak = Arc::downgrade(&value);
        unit.artifact.execution.retain(value.clone());
        let queries = Arc::new(AtomicUsize::new(0));
        unit.artifact.runtime = RuntimeCapability::new(Arc::new(Resolver {
            value,
            queries: queries.clone(),
        }));
        for relocation in &mut unit.artifact.function.relocations {
            relocation.symbol = code_forge::SymbolRef::Runtime("instance_data".into());
        }
        let patches = artifact_observer::observe(&mut unit.artifact);
        let relocation_count = unit.artifact.function.relocations.len();
        let provider = CompiledModule::single(unit);
        drop(module);
        let importer = compile("declare i64 @entry()", CompileOptions::off());
        let (context, events) = diagnostic_context(CompileOptions::off());
        let prepared = NativeExecutor::prepare_modules(context, &[&importer, &provider]).unwrap();
        let first = prepared
            .prepare(0, "entry", NativeArguments::Integer, NativeResult::Integer)
            .unwrap();
        let last = first.clone();
        assert_eq!(compiled_count(&events), 1);
        assert_eq!(queries.load(Ordering::SeqCst), 1);
        assert_eq!(patches.load(Ordering::SeqCst), relocation_count);
        drop(importer);
        drop(provider);
        drop(prepared);
        assert!(weak.upgrade().is_some());
        for _ in 0..16 {
            assert_eq!(unsafe { first.call(&[]) }.unwrap(), 71);
        }
        drop(first);
        assert!(weak.upgrade().is_some());
        assert_eq!(unsafe { last.call(&[]) }.unwrap(), 71);
        assert_eq!(
            queries.load(Ordering::SeqCst),
            1,
            "已准备调用不重新解析运行时"
        );
        assert_eq!(patches.load(Ordering::SeqCst), relocation_count);
        assert_eq!(compiled_count(&events), 1);
        drop(last);
        assert!(weak.upgrade().is_none());
        Outcome::Executed
    });
}

#[test]
fn prepared_native_channels_preserve_bits_and_reject_wrong_requests() {
    report_test(
        "prepared_native_channels_preserve_bits_and_reject_wrong_requests",
        || {
            let (context, events) = diagnostic_context(CompileOptions::off());
            let module = compile(
                "define double @f64(double %x) { ret double %x } define float @f32(float %x) { ret float %x } define i8 @narrow(i8 %x) { ret i8 %x }",
                CompileOptions::off(),
            );
            let prepared = NativeExecutor::prepare_modules(context, &[&module]).unwrap();
            for (name, args, result) in [
                ("f64", NativeArguments::F64, NativeResult::F64),
                ("f32", NativeArguments::F32, NativeResult::F32),
            ] {
                let call = prepared.prepare(0, name, args, result).unwrap();
                let alias = prepared.prepare(0, name, args, result).unwrap();
                if name == "f64" {
                    for bits in [0u64, 1u64 << 63, 0x7ff8_1234_5678_9abc, 42.5f64.to_bits()] {
                        assert_eq!(unsafe { call.call(&[bits]) }.unwrap(), bits);
                        assert_eq!(unsafe { alias.call_f64(&[bits]) }.unwrap().to_bits(), bits);
                    }
                } else {
                    for bits in [0u32, 1u32 << 31, 0x7fc1_2345, 7.25f32.to_bits()] {
                        assert_eq!(
                            unsafe { call.call(&[u64::from(bits)]) }.unwrap(),
                            u64::from(bits)
                        );
                        assert_eq!(
                            unsafe { alias.call_f32(&[u64::from(bits)]) }
                                .unwrap()
                                .to_bits(),
                            bits
                        );
                    }
                }
                assert!(
                    prepared
                        .prepare(0, name, NativeArguments::Integer, result)
                        .is_err()
                );
                assert!(
                    prepared
                        .prepare(0, name, args, NativeResult::Integer)
                        .is_err()
                );
                assert!(unsafe { call.call(&[]) }.is_err());
            }
            let narrow = prepared
                .prepare(0, "narrow", NativeArguments::Integer, NativeResult::Integer)
                .unwrap();
            for bits in [0u64, 0xff, 0x1234_00fe, u64::MAX] {
                assert_eq!(unsafe { narrow.call(&[bits]) }.unwrap(), bits & 0xff);
            }
            assert!(
                prepared
                    .prepare(1, "narrow", NativeArguments::Integer, NativeResult::Integer)
                    .is_err()
            );
            assert!(
                prepared
                    .prepare(
                        0,
                        "missing",
                        NativeArguments::Integer,
                        NativeResult::Integer
                    )
                    .is_err()
            );
            assert_eq!(
                compiled_count(&events),
                3,
                "失败请求不缓存，不影响已有三个适配器"
            );
            for options in [
                CompileOptions::off(),
                CompileOptions::speed(OptimizationLevel::O2),
            ] {
                for signed in [true, false] {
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
                    // 直接读实际入口寄存器；源码形参不使用，避免函数内部扩展掩盖错误。
                    let raw = b.inline_asm_with("o,g", "mov {0}, rcx", &[], &[TypeId::I64])[0];
                    b.ret(&[raw]);
                    let artifact = CompileSession::from_context(make_context(options.clone()))
                        .compile(&b.finish().unwrap())
                        .unwrap();
                    let (context, events) = diagnostic_context(options.clone());
                    let first = NativeExecutor::prepare(context, &artifact).unwrap();
                    let last = first.clone();
                    drop(artifact);
                    for (index, bits) in [0x1234_00ffu64, 0x9876_0080, u64::MAX, 0x5555_007f]
                        .into_iter()
                        .enumerate()
                    {
                        let expected = if signed {
                            (bits as i8 as i64) as u64
                        } else {
                            bits & 0xff
                        };
                        let call = if index % 2 == 0 { &first } else { &last };
                        assert_eq!(unsafe { call.call(&[bits]) }.unwrap(), expected);
                    }
                    assert_eq!(compiled_count(&events), 1, "持久单函数只编译一次适配器");
                }
            }
            Outcome::Executed
        },
    );
}

#[test]
fn prepared_native_failures_do_not_publish_or_poison_calls() {
    report_test(
        "prepared_native_failures_do_not_publish_or_poison_calls",
        || {
            let module = compile(
                "define i64 @entry(i64 %x) { ret i64 %x } define i64 @variadic(i64 %x, ...) { ret i64 %x } define i64 @hidden(ptr byval(i64) %p) { ret i64 7 }",
                CompileOptions::off(),
            );
            let (ctx, events) = diagnostic_context(CompileOptions::off());
            let prepared = NativeExecutor::prepare_modules(ctx, &[&module]).unwrap();
            for _ in 0..2 {
                for name in ["variadic", "hidden"] {
                    assert!(
                        prepared
                            .prepare(0, name, NativeArguments::Integer, NativeResult::Integer)
                            .is_err()
                    );
                }
            }
            assert_eq!(compiled_count(&events), 0);
            let valid = prepared
                .prepare(0, "entry", NativeArguments::Integer, NativeResult::Integer)
                .unwrap();
            let again = prepared
                .prepare(0, "entry", NativeArguments::Integer, NativeResult::Integer)
                .unwrap();
            assert_eq!(unsafe { valid.call(&[42]) }.unwrap(), 42);
            assert_eq!(unsafe { again.call(&[71]) }.unwrap(), 71);
            assert_eq!(compiled_count(&events), 1);
            let with_relocation = compile(
                "@data = external global i64 define i64 @entry() { %v = load i64, ptr @data ret i64 %v }",
                CompileOptions::off(),
            );
            let mut bad = with_relocation.unit("entry").unwrap().clone();
            assert!(!bad.artifact.function.relocations.is_empty());
            bad.artifact.relocations = RelocationCapability::Unavailable;
            // 原产物能力缺失在链接准备阶段拒绝，不影响已经持有的有效句柄。
            assert!(
                NativeExecutor::prepare_modules(
                    make_context(CompileOptions::off()),
                    &[&CompiledModule::single(bad)]
                )
                .is_err()
            );
            assert_eq!(unsafe { valid.call(&[99]) }.unwrap(), 99);
            let mut registry = forge_abi::builtin::registry().unwrap();
            let mut binding = registry.binding("x86_64", "win64").unwrap().clone();
            binding.pools.get_mut("int").unwrap().swap(0, 1);
            registry.insert_binding(binding).unwrap();
            let changed = Arc::new(CompileContext::new_with_abi(
                Arc::new(x86::TargetMachine::new()),
                CompileOptions::off(),
                Arc::new(registry),
            ));
            let mismatched = NativeExecutor::prepare_modules(changed, &[&module]).unwrap();
            for _ in 0..2 {
                assert!(
                    mismatched
                        .prepare(0, "entry", NativeArguments::Integer, NativeResult::Integer)
                        .err()
                        .unwrap()
                        .contains("contract mismatch")
                );
            }
            assert_eq!(unsafe { valid.call(&[101]) }.unwrap(), 101);
            Outcome::Executed
        },
    );
}
