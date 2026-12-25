//! 单函数真实执行必须保留实例能力、源签名及资源；汇编参照另走裸代码入口。
use code_forge::backend::{
    CompileOptions, CompileSession, CompiledArtifact, RelocationCapability, RuntimeCapability,
    RuntimeResolver, TargetMachine, arm64, riscv64,
};
// 原生 x86 执行只在 Windows x86_64 宿主可用；其它宿主先不导入（避免未使用告警）。
#[cfg(all(windows, target_arch = "x86_64"))]
use code_forge::backend::x86;
use code_forge::ir::Endianness;
use code_forge::prelude::*;
use code_forge::{RelocKind, Relocation, SymbolRef};
#[cfg(all(windows, target_arch = "x86_64"))]
use forge_tests::exec::executor::NativeExecutor;
use forge_tests::exec::executor::{Executor, QemuAarch64Executor, QemuRiscv64Executor};
use forge_tests::exec::image::ImageInput;
use std::sync::{
    Arc,
    atomic::{AtomicUsize, Ordering},
};
#[path = "common/artifact_observer.rs"]
mod artifact_observer;
use artifact_observer::observe;

fn compile<M: TargetMachine>(machine: M, source: &str) -> CompiledArtifact {
    let module = forge_ir_llvm::parse_module(source).unwrap();
    CompileSession::new(machine)
        .with_options(CompileOptions::off())
        .compile_module(&module)
        .unwrap()
        .into_parts()
        .functions
        .pop()
        .unwrap()
        .artifact
}

fn embedded_data<M: TargetMachine>(machine: M, executor: &dyn Executor) {
    let mut artifact = compile(
        machine,
        "@data = external global i64 define i64 @main() { entry: %v = load i64, ptr @data ret i64 %v }",
    );
    // 为单函数测试提供同一地址空间内的字面量，不虚构签名；原编译重定位字段保持不变。
    let offset = artifact.function.code.len().next_multiple_of(8);
    // 字面量的对齐相对于最终入口地址；仅补齐 Vec 偏移不保证实际客体地址对齐。
    artifact.function.alignment = artifact.function.alignment.checked_mul(8).unwrap();
    artifact.function.code.resize(offset, 0);
    artifact
        .function
        .code
        .extend_from_slice(&53u64.to_le_bytes());
    artifact.function.code_size = artifact.function.code.len();
    let mut relocated = 0;
    for r in &mut artifact.function.relocations {
        if matches!(r.symbol, SymbolRef::Global(_)) {
            r.symbol = SymbolRef::CodeOffset(offset as u64);
            relocated += 1;
        }
    }
    assert!(
        relocated > 0,
        "test must execute actual compiler relocation fields"
    );
    let calls = observe(&mut artifact);
    let owner = Arc::new(AtomicUsize::new(1));
    let weak = Arc::downgrade(&owner);
    artifact.execution.retain(owner);
    let before = artifact.function.code.clone();
    assert_eq!(executor.exec(&artifact, &[]).unwrap(), 53);
    assert_eq!(
        calls.load(Ordering::SeqCst),
        artifact.function.relocations.len()
    );
    assert_eq!(artifact.function.code, before);
    assert!(weak.upgrade().is_some());
    drop(artifact);
    assert!(weak.upgrade().is_none());
}

#[test]
fn aarch64_single_artifact_executes_its_relocations() {
    embedded_data(arm64::TargetMachine::new(), &QemuAarch64Executor);
    guest_extensions(
        arm64::TargetMachine::new(),
        &QemuAarch64Executor,
        "mov {0}, x0",
    );
}

#[test]
fn riscv64_single_artifact_executes_its_relocations() {
    embedded_data(riscv64::TargetMachine::new(), &QemuRiscv64Executor);
    guest_extensions(
        riscv64::TargetMachine::new(),
        &QemuRiscv64Executor,
        "addi {0}, a0, 0",
    );
}

fn guest_extensions<M: TargetMachine>(machine: M, executor: &dyn Executor, copy: &str) {
    let session = CompileSession::new(machine).with_options(CompileOptions::off());
    for (signed, expected) in [(true, u64::MAX), (false, 255)] {
        let mut b = FunctionBuilder::new(
            "extension",
            TypeContext::new(),
            FunctionSignature::new(&[(TypeId::I8, "small")], &[TypeId::I64]),
        );
        b.set_param_attrs(vec![code_forge::ir::ir::function::ParamAttributes {
            signext: signed,
            zeroext: !signed,
            ..Default::default()
        }]);
        b.create_entry_block();
        // 直接观测 ABI 入参寄存器的完整高位，不用 IR 的 sext/zext 掩盖启动壳错误。
        let raw = b.inline_asm_with("o,g", copy, &[], &[TypeId::I64])[0];
        b.ret(&[raw]);
        let artifact = session.compile(&b.finish().unwrap()).unwrap();
        assert_eq!(executor.exec(&artifact, &[0x1234_00ff]).unwrap(), expected);
    }
}

#[test]
#[cfg(all(windows, target_arch = "x86_64"))]
fn native_single_artifact_executes_its_relocations() {
    embedded_data(x86::TargetMachine::new(), &NativeExecutor);
}

struct Resolver {
    value: Arc<i64>,
    queries: Arc<AtomicUsize>,
}
impl RuntimeResolver for Resolver {
    fn resolve(&self, name: &str) -> Result<usize, IrError> {
        assert_eq!(name, "data");
        self.queries.fetch_add(1, Ordering::SeqCst);
        Ok(Arc::as_ptr(&self.value) as usize)
    }
}

fn runtime<M: TargetMachine>(
    machine: M,
) -> (CompiledArtifact, Arc<AtomicUsize>, std::sync::Weak<i64>) {
    let mut artifact = compile(
        machine,
        "@data = external global i64 define i64 @main() { entry: %v = load i64, ptr @data ret i64 %v }",
    );
    assert!(!artifact.function.relocations.is_empty());
    // 模拟编译实例插入运行时对象引用；该名字不能转到普通导出/宿主查询。
    for r in &mut artifact.function.relocations {
        if matches!(r.symbol, SymbolRef::Global(_)) {
            r.symbol = SymbolRef::Runtime("data".into());
        }
    }
    let value = Arc::new(71);
    let weak = Arc::downgrade(&value);
    let queries = Arc::new(AtomicUsize::new(0));
    artifact.execution.retain(value.clone());
    artifact.runtime = RuntimeCapability::new(Arc::new(Resolver {
        value,
        queries: queries.clone(),
    }));
    (artifact, queries, weak)
}

#[test]
fn guests_reject_runtime_without_querying_host_addresses() {
    for (artifact, executor) in [
        (
            runtime(arm64::TargetMachine::new()),
            &QemuAarch64Executor as &dyn Executor,
        ),
        (
            runtime(riscv64::TargetMachine::new()),
            &QemuRiscv64Executor as &dyn Executor,
        ),
    ] {
        let (artifact, queries, weak) = artifact;
        assert!(
            executor
                .exec(&artifact, &[])
                .unwrap_err()
                .contains("host addresses cannot enter")
        );
        assert_eq!(queries.load(Ordering::SeqCst), 0);
        assert!(weak.upgrade().is_some());
        drop(artifact);
        assert!(weak.upgrade().is_none());
    }
}

#[test]
#[cfg(all(windows, target_arch = "x86_64"))]
fn native_runtime_uses_the_artifact_resolver_and_keeps_resources() {
    let (mut artifact, queries, weak) = runtime(x86::TargetMachine::new());
    let calls = observe(&mut artifact);
    assert_eq!(NativeExecutor.exec(&artifact, &[]).unwrap(), 71);
    assert_eq!(queries.load(Ordering::SeqCst), 1);
    assert_eq!(
        calls.load(Ordering::SeqCst),
        artifact.function.relocations.len()
    );
    artifact.runtime = Default::default();
    assert!(
        NativeExecutor
            .exec(&artifact, &[])
            .unwrap_err()
            .contains("runtime capability")
    );
    assert!(weak.upgrade().is_some());
    drop(artifact);
    assert!(weak.upgrade().is_none());
}

#[test]
#[cfg(all(windows, target_arch = "x86_64"))]
fn native_adapter_converts_real_scalar_types_and_three_arguments() {
    let artifact = compile(
        x86::TargetMachine::new(),
        r#"
define i64 @mixed(ptr %p, i8 signext %small, i32 %word) {
entry:
    %p64 = ptrtoint ptr %p to i64
    %s64 = sext i8 %small to i64
    %w64 = zext i32 %word to i64
    %first = add i64 %p64, %s64
    %result = add i64 %first, %w64
    ret i64 %result
}"#,
    );
    assert_eq!(
        NativeExecutor
            .exec(&artifact, &[0x1_0000_0100, u64::MAX - 1, 0xabcd_0000_002a])
            .unwrap(),
        0x1_0000_0128
    );
    for (ty, bits, expected) in [
        ("i3", 0xfe, 6),
        ("i8", 0x0012_34ff, 255),
        ("i32", u64::MAX, u32::MAX as u64),
    ] {
        let artifact = compile(
            x86::TargetMachine::new(),
            &format!("define {ty} @identity({ty} %x) {{ entry: ret {ty} %x }}"),
        );
        assert_eq!(NativeExecutor.exec(&artifact, &[bits]).unwrap(), expected);
    }
    let artifact = compile(
        x86::TargetMachine::new(),
        "define ptr @identity(ptr %x) { entry: ret ptr %x }",
    );
    assert_eq!(
        NativeExecutor
            .exec(&artifact, &[0x1234_5678_90ab_cdef])
            .unwrap(),
        0x1234_5678_90ab_cdef
    );
    let mut registry = forge_abi::builtin::registry().unwrap();
    let mut binding = registry.binding("x86_64", "win64").unwrap().clone();
    binding.pools.get_mut("int").unwrap().swap(0, 1);
    registry.insert_binding(binding).unwrap();
    let context = Arc::new(code_forge::backend::CompileContext::new_with_abi(
        Arc::new(x86::TargetMachine::new()),
        CompileOptions::off(),
        Arc::new(registry),
    ));
    assert!(
        NativeExecutor::execute(context, &artifact, &[42])
            .unwrap_err()
            .contains("contract mismatch")
    );
}

#[test]
#[cfg(all(windows, target_arch = "x86_64"))]
fn native_float_channels_preserve_bits_and_pass_four_parameters() {
    let artifact = compile(
        x86::TargetMachine::new(),
        "define i64 @sum(double %a, double %b, double %c, double %d) { entry: %ab = fadd double %a, %b %cd = fadd double %c, %d %sum = fadd double %ab, %cd %r = fptosi double %sum to i64 ret i64 %r }",
    );
    assert_eq!(
        NativeExecutor
            .exec_f64_args(
                &artifact,
                &[
                    1.0f64.to_bits(),
                    2.0f64.to_bits(),
                    3.0f64.to_bits(),
                    36.0f64.to_bits()
                ]
            )
            .unwrap(),
        42
    );
    let artifact = compile(
        x86::TargetMachine::new(),
        "define double @negative_zero() { entry: ret double -0.0 }",
    );
    assert_eq!(
        NativeExecutor.exec_f64(&artifact).unwrap().to_bits(),
        (-0.0f64).to_bits()
    );
    let artifact = compile(
        x86::TargetMachine::new(),
        "define float @single() { entry: ret float 3.5 }",
    );
    assert_eq!(NativeExecutor.exec_f32(&artifact).unwrap(), 3.5);
}

#[test]
fn single_input_rejects_invalid_contracts_capabilities_and_targets() {
    let artifact = compile(
        arm64::TargetMachine::new(),
        "define i64 @identity(i64 %x) { entry: ret i64 %x }",
    );
    let mut bad = artifact.clone();
    bad.function.code_size += 1;
    assert!(ImageInput::artifact(&bad).is_err());
    let mut bad = artifact.clone();
    bad.function.target = compile(
        riscv64::TargetMachine::new(),
        "define i64 @one() { entry: ret i64 1 }",
    )
    .function
    .target;
    assert!(ImageInput::artifact(&bad).is_err());
    let mut bad = artifact.clone();
    bad.function.relocations.push(Relocation {
        offset: 0,
        kind: RelocKind::absolute(8),
        endian: Endianness::Little,
        symbol: SymbolRef::CodeOffset(0),
        addend: 0,
        reloc: "".into(),
    });
    bad.relocations = RelocationCapability::Unavailable;
    assert!(
        QemuAarch64Executor
            .exec(&bad, &[42])
            .unwrap_err()
            .contains("capability was not delivered")
    );
    assert!(
        QemuAarch64Executor
            .exec(&artifact, &[])
            .unwrap_err()
            .contains("exact nonvariadic")
    );
    assert!(
        QemuAarch64Executor
            .exec_f64_args(&artifact, &[42])
            .unwrap_err()
            .contains("parameter type")
    );
    assert!(QemuAarch64Executor.exec_f64(&artifact).is_err());
    let mut bad = artifact;
    bad.signature.source.params[0] = code_forge::backend::pipeline::signature::JitType::Float {
        format: code_forge::ir::ir::types::FloatFmt::F64,
    };
    assert!(
        QemuAarch64Executor
            .exec_f64_args(&bad, &[42])
            .unwrap_err()
            .contains("source contract")
    );
    let mut bad = compile(
        arm64::TargetMachine::new(),
        "define i64 @one() { entry: ret i64 1 }",
    );
    bad.function.relocations.push(Relocation {
        offset: 0,
        kind: RelocKind::relative(4, 0),
        endian: Endianness::Little,
        symbol: SymbolRef::Function(FuncRef::new(0)),
        addend: 0,
        reloc: "".into(),
    });
    assert!(
        ImageInput::artifact(&bad)
            .err()
            .unwrap()
            .contains("complete module")
    );
}

#[test]
fn guest_startup_rejects_foreign_parameter_conventions_before_execution() {
    fn check<M: TargetMachine>(machine: M, convention: &str, executor: &dyn Executor) {
        let mut registry = forge_abi::builtin::registry().unwrap();
        let mut binding = registry
            .binding(machine.isa_info().name(), convention)
            .unwrap()
            .clone();
        binding.pools.get_mut("int").unwrap().swap(0, 1);
        registry.insert_binding(binding).unwrap();
        let module =
            forge_ir_llvm::parse_module("define i64 @identity(i64 %x) { entry: ret i64 %x }")
                .unwrap();
        let context = Arc::new(code_forge::backend::CompileContext::new_with_abi(
            Arc::new(machine),
            CompileOptions::off(),
            Arc::new(registry),
        ));
        let artifact = CompileSession::from_context(context)
            .compile_module(&module)
            .unwrap()
            .into_parts()
            .functions
            .pop()
            .unwrap()
            .artifact;
        assert!(
            executor
                .exec(&artifact, &[42])
                .unwrap_err()
                .contains("guest startup call contract")
        );
    }
    check(arm64::TargetMachine::new(), "aapcs64", &QemuAarch64Executor);
    check(riscv64::TargetMachine::new(), "lp64d", &QemuRiscv64Executor);
}
