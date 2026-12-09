//! 客体入口按最终解析的产物核对源码通道和独立 ABI；混排汇编不丢编译能力。
use code_forge::backend::{
    CompileContext, CompileOptions, CompileSession, CompiledModule, RelocationCapability,
    TargetMachine, arm64, riscv64,
};
use code_forge::prelude::*;
use code_forge::{CompiledFunction, RelocKind, RelocPatcher, Relocation, SymbolRef};
use forge_tests::exec::image::{ImageFunction, ImageInput};
use forge_tests::exec::qemu::exec_riscv64_modules;
use forge_tests::exec::qemu_aarch64::exec_aarch64_modules;
use std::sync::{
    Arc,
    atomic::{AtomicUsize, Ordering},
};
#[path = "common/artifact_observer.rs"]
mod artifact_observer;

type ModuleExecutor = fn(&[&CompiledModule], usize, &str, &[u64]) -> Result<u64, String>;
type MixedExecutor = fn(&[ImageFunction<'_>], u32, &[u64]) -> Result<u64, String>;

fn compile<M: TargetMachine>(machine: M, source: &str, options: CompileOptions) -> CompiledModule {
    CompileSession::new(machine)
        .with_options(options)
        .compile_module(&forge_ir_llvm_parser::parse_module(source).unwrap())
        .unwrap()
}

fn rejected_channels<M: TargetMachine>(machine: fn() -> M, exec: ModuleExecutor) {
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
            "define i64 @entry(i64 %fixed, ...) { ret i64 %fixed }",
            vec![7],
            "exact nonvariadic",
        ),
    ] {
        let module = compile(machine(), source, CompileOptions::off());
        let error = exec(&[&module], 0, "entry", &args).unwrap_err();
        assert!(error.contains(message), "{source}: {error}");
    }
    let module = compile(
        machine(),
        "define i64 @entry() { ret i64 7 }",
        CompileOptions::off(),
    );
    assert!(
        exec(&[&module], 1, "entry", &[])
            .unwrap_err()
            .contains("unknown guest module")
    );
    assert!(
        exec(&[&module], 0, "missing", &[])
            .unwrap_err()
            .contains("no function entry")
    );
}

#[test]
fn module_entries_reject_wrong_scalar_channels_before_guest_execution() {
    rejected_channels(arm64::TargetMachine::new, exec_aarch64_modules);
    rejected_channels(riscv64::TargetMachine::new, exec_riscv64_modules);
}

fn foreign_binding<M: TargetMachine>(machine: M, convention: &str, exec: ModuleExecutor) {
    let mut registry = forge_abi::builtin::registry().unwrap();
    let mut binding = registry
        .binding(machine.isa_info().name(), convention)
        .unwrap()
        .clone();
    binding.pools.get_mut("int").unwrap().swap(0, 1);
    registry.insert_binding(binding).unwrap();
    let context = Arc::new(CompileContext::new_with_abi(
        Arc::new(machine),
        CompileOptions::off(),
        Arc::new(registry),
    ));
    let provider = CompileSession::from_context(context.clone())
        .compile_module(
            &forge_ir_llvm_parser::parse_module("define i64 @entry(i64 %x) { ret i64 %x }")
                .unwrap(),
        )
        .unwrap();
    let importer = CompileSession::from_context(context)
        .compile_module(&forge_ir_llvm_parser::parse_module("declare i64 @entry(i64)").unwrap())
        .unwrap();
    for (modules, module) in [([&importer, &provider], 0), ([&provider, &importer], 1)] {
        assert!(
            exec(&modules, module, "entry", &[7])
                .unwrap_err()
                .contains("guest startup call contract")
        );
    }
}

#[test]
fn resolved_module_entries_reject_same_named_foreign_abi_bindings() {
    foreign_binding(arm64::TargetMachine::new(), "aapcs64", exec_aarch64_modules);
    foreign_binding(riscv64::TargetMachine::new(), "lp64d", exec_riscv64_modules);
}

fn extensions<M: TargetMachine>(
    machine: fn() -> M,
    exec: ModuleExecutor,
    copy: &str,
    callers: &[(&str, &str)],
) {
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
            // 直接观察入参寄存器高位；源码形参未被使用，O2 也不能取消入口扩展义务。
            let raw = b.inline_asm_with("o,g", copy, &[], &[TypeId::I64])[0];
            b.ret(&[raw]);
            let mut source = Module::new();
            source.add_function(b.finish().unwrap());
            let provider = CompileSession::new(machine())
                .with_options(options.clone())
                .compile_module(&source)
                .unwrap();
            let attr = if signed { "signext" } else { "zeroext" };
            let wrappers = callers
                .iter()
                .map(|(name, body)| {
                    let body = body.replace("ATTR", attr);
                    format!(
                        r#"
define private i64 @{name}(i64 %input) {{
    %small = trunc i64 %input to i8
    {body}
    ret i64 %r
}}
"#
                    )
                })
                .collect::<String>();
            let importer = compile(
                machine(),
                &format!(
                    r#"
@fp = private constant ptr @entry
declare i64 @entry(i8 {attr})
{wrappers}
"#
                ),
                options.clone(),
            );
            // 同名私有函数采用另一种源码通道，不能按名称误选它的签名。
            let distractor = compile(
                machine(),
                "define private double @entry(double %x) { ret double %x }",
                options.clone(),
            );
            for (modules, selected) in [
                ([&importer, &provider, &distractor], 0),
                ([&distractor, &provider, &importer], 2),
            ] {
                for entry_module in [selected, 1] {
                    assert_eq!(
                        exec(&modules, entry_module, "entry", &[0x1234_00ff]).unwrap(),
                        expected
                    );
                }
                // 启动壳只提供普通 i64 原值；实际编译的直接／间接调用负责窄实参扩展。
                for (name, _) in callers {
                    assert_eq!(
                        exec(&modules, selected, name, &[0x1234_00ff]).unwrap(),
                        expected
                    );
                }
            }
        }
    }
}

#[test]
fn aarch64_module_entries_execute_resolved_extensions() {
    extensions(
        arm64::TargetMachine::new,
        exec_aarch64_modules,
        "mov {0}, x0",
        &[
            ("direct", "%r = call i64 @entry(i8 ATTR %small)"),
            (
                "indirect",
                "%fp = load ptr, ptr @fp\n%r = call i64 %fp(i8 ATTR %small)",
            ),
        ],
    );
}

#[test]
fn riscv64_module_entries_execute_resolved_extensions() {
    // 当前 ISA-DSL 尚未交付 CallIndirect；此夹具实际执行直接调用，缺口另存失败证据。
    extensions(
        riscv64::TargetMachine::new,
        exec_riscv64_modules,
        "addi {0}, a0, 0",
        &[("direct", "%r = call i64 @entry(i8 ATTR %small)")],
    );
}

fn raw(
    target: Arc<code_forge::backend::TargetSpec>,
    words: &[u32],
    relocations: Vec<Relocation>,
) -> CompiledFunction {
    let code: Vec<_> = words.iter().flat_map(|w| w.to_le_bytes()).collect();
    CompiledFunction {
        target,
        alignment: 4,
        code_size: code.len(),
        code,
        relocations,
        line_entries: vec![],
        cfi: None,
        stack_objects: vec![],
    }
}

fn mixed<M: TargetMachine>(
    machine: M,
    exec: MixedExecutor,
    patcher: &dyn RelocPatcher,
    callee: &[u32],
    entry: &[u32],
) {
    let module = compile(
        machine,
        "define i64 @entry() { %v = call i64 @foreign() ret i64 %v } declare i64 @foreign()",
        CompileOptions::off(),
    );
    let mut artifact = module.unit("entry").unwrap().artifact.clone();
    assert!(
        !artifact.function.relocations.is_empty(),
        "compiler must deliver actual call fields"
    );
    assert!(
        artifact
            .function
            .relocations
            .iter()
            .all(|r| r.symbol == SymbolRef::Function(FuncRef::new(1)))
    );
    let calls = artifact_observer::observe(&mut artifact);
    let owner = Arc::new(AtomicUsize::new(0));
    let weak = Arc::downgrade(&owner);
    artifact.execution.retain(owner);
    let target = artifact.function.target.clone();
    let callee = raw(target.clone(), callee, vec![]);
    let entry = raw(
        target,
        entry,
        vec![Relocation {
            offset: 8,
            kind: RelocKind::relative(4, 0),
            endian: Endianness::Little,
            symbol: SymbolRef::Function(FuncRef::new(0)),
            addend: 0,
            reloc: "".into(),
        }],
    );
    let before = artifact.function.code.clone();
    let functions = [
        ImageFunction::Code {
            id: 2,
            code: &entry,
            patcher: Some(patcher),
        },
        ImageFunction::Compiled {
            id: 0,
            artifact: &artifact,
        },
        ImageFunction::Code {
            id: 1,
            code: &callee,
            patcher: Some(patcher),
        },
    ];
    // 先从编译入口调用汇编，再由手写入口调用编译函数；两次均使用实例编码器。
    for main in [0, 2] {
        assert_eq!(exec(&functions, main, &[]).unwrap(), 73);
        assert!(weak.upgrade().is_some());
    }
    assert_eq!(
        calls.load(Ordering::SeqCst),
        2 * artifact.function.relocations.len()
    );
    assert_eq!(artifact.function.code, before);
    let mut missing = artifact.clone();
    missing.relocations = RelocationCapability::Unavailable;
    assert!(
        ImageInput::mixed(&[ImageFunction::Compiled {
            id: 0,
            artifact: &missing
        }])
        .is_err()
    );
    assert!(
        ImageInput::mixed(&[
            ImageFunction::Compiled {
                id: 0,
                artifact: &artifact
            },
            ImageFunction::Code {
                id: 0,
                code: &callee,
                patcher: Some(patcher)
            }
        ])
        .unwrap()
        .link(&[], 0x1000, 1, 4096)
        .is_err()
    );
    drop(missing);
    drop(artifact);
    assert!(weak.upgrade().is_none());
}

#[test]
fn aarch64_mixed_calls_preserve_actual_artifact_capabilities() {
    mixed(
        arm64::TargetMachine::new(),
        forge_tests::exec::qemu_aarch64::exec_aarch64_mixed,
        &arm64::RelocPatcherImpl,
        &[0xD280_0920, 0xD65F_03C0],
        &[
            0xD100_83FF,
            0xF900_0FFE,
            0x9400_0000,
            0xF940_0FFE,
            0x9100_83FF,
            0xD65F_03C0,
        ],
    );
}

#[test]
fn riscv64_mixed_calls_preserve_actual_artifact_capabilities() {
    mixed(
        riscv64::TargetMachine::new(),
        forge_tests::exec::qemu::exec_riscv64_mixed,
        &riscv64::RelocPatcherImpl,
        &[0x0490_0513, 0x0000_8067],
        &[
            0xFF01_0113,
            0x0011_3423,
            0x0000_00EF,
            0x0081_3083,
            0x0101_0113,
            0x0000_8067,
        ],
    );
}
