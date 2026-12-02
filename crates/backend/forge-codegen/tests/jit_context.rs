//! JIT 两个编译入口必须保留请求配置；通过产物与取消后的可见状态验证。
#![cfg(feature = "jit")]

use std::sync::Arc;

use forge_codegen::{
    CancellationToken, CompileContext, CompileExecutor, CompileOptions, CompileSession,
    ExecutionLimits, Parallelism, TargetMachine, jit::JitLoader,
};
use forge_ir::{FunctionBuilder, FunctionSignature, Module, TypeId};
use forge_opt::OptimizationLevel;

#[path = "common/compile_context.rs"]
pub mod fixture;

include!("common/machine_contracts.rs");

fn sum(builder: &mut FunctionBuilder) {
    builder.create_entry_block();
    let mut value = builder.constant(0i64);
    for n in 1..=8 {
        let term = builder.constant(n as i64);
        value = builder.iadd(value, term);
    }
    builder.ret(&[value]);
}

fn module<M: TargetMachine>(machine: &M) -> Module {
    let mut module = Module::new();
    module.set_data_layout(fixture::target_layout(machine));
    for index in 0..12 {
        let mut builder = FunctionBuilder::new(
            format!("sum_{index}"),
            module.types.clone(),
            FunctionSignature::new(&[], &[TypeId::I64]),
        );
        sum(&mut builder);
        module.add_function(builder.finish().unwrap());
    }
    module
}

fn check_jit_entrypoints_share_options_budget_and_cancellation<M: TargetMachine>(
    machine: M,
) -> bool {
    let machine = Arc::new(machine);
    let module = module(machine.as_ref());
    let baseline = CompileSession::from_arc(machine.clone())
        .compile_module(&module)
        .unwrap();
    let executor = Arc::new(CompileExecutor::new(
        ExecutionLimits::new(2, 2048, 1024).unwrap(),
    ));
    let cancel = CancellationToken::new();
    let context = Arc::new(
        fixture::with_layout(CompileContext::new(
            machine,
            CompileOptions::speed(OptimizationLevel::O2).with_parallel(Parallelism::Threads(3)),
        ))
        .with_executor(executor.clone())
        .with_cancellation(cancel.clone()),
    );
    let mut jit = JitLoader::from_context(context);
    jit.compile_module(&module).unwrap();
    let signature = FunctionSignature::new(&[], &[TypeId::I64]);
    jit.add_function("single", &signature, sum).unwrap();
    for function in module.iter_functions() {
        let name = function.name.as_str();
        assert!(
            jit.function(name).unwrap().code.len() < baseline.function(name).unwrap().code.len()
        );
        assert_eq!(
            jit.function(name).unwrap().code,
            jit.function("single").unwrap().code
        );
    }
    assert_eq!(
        executor.stats().admitted,
        13,
        "模块 12 个函数与单函数必须经过注入的预算域"
    );
    assert_eq!(executor.stats().active, 0);
    assert!(executor.stats().peak_active <= 2);
    let function = jit.bind::<extern "C" fn() -> i64>("single").unwrap();
    let native = function.is_host_compatible();
    if native {
        // SAFETY: 生成代码只计算整数常量，无外部符号和数据访问；装载器在调用期存活。
        assert_eq!(unsafe { function.call() }, 36);
    }
    let saved = jit.function("single").unwrap().code.clone();
    cancel.cancel();
    let err = jit.add_function("cancelled", &signature, sum).unwrap_err();
    assert!(err.to_string().contains("取消"), "{err}");
    let err = jit.compile_module(&module).unwrap_err();
    assert!(err.to_string().contains("取消"), "{err}");
    // 取消拒绝新编译，不能撤销之前发布的代码，也不能留下失败入口。
    assert!(jit.function("cancelled").is_none());
    assert_eq!(jit.function("single").unwrap().code, saved);
    assert_eq!(executor.stats().admitted, 13);
    assert_eq!(executor.stats().active, 0);
    native
}

fn check_default_loader_captures_the_abi_directory_at_construction<M: TargetMachine>(
    machine: M,
) -> bool {
    use forge_codegen::pipeline::conv_registry;
    // 只注册本测试独有的名字，不修改其他请求使用的默认约定；旧装载器必须保持
    // 创建时的“不存在”，新装载器才能看见注册结果。无需修改进程环境。
    let machine = Arc::new(machine);
    let context = Arc::new(fixture::with_layout(CompileContext::new(
        machine.clone(),
        CompileOptions::off(),
    )));
    let isa = context.machine().isa_info().name();
    let convention = context.abi_registry().resolve_conv(isa, "c").unwrap();
    let name = format!("jit_late_snapshot_{isa}");
    let mut old = JitLoader::from_context(context.clone());
    {
        let mut registry = conv_registry::registry().write().unwrap();
        registry
            .insert_rules_toml(&format!("name = {name:?}\nparent = {convention:?}\n"))
            .unwrap();
        // 继承全部寄存器池；新名字不声明默认 C 映射，否则并行创建的请求会遇到歧义。
        let mut binding = registry.binding(isa, &convention).unwrap().clone();
        binding.conv = name.clone();
        binding.frontend.clear();
        registry.insert_binding(binding).unwrap();
    }
    let signature = FunctionSignature::new(&[], &[TypeId::I64])
        .with_calling_convention(forge_ir::CallConvId::named(&name));
    assert!(
        old.add_function("late", &signature, sum)
            .unwrap_err()
            .to_string()
            .contains(&name)
    );
    assert!(old.function("late").is_none());
    // 重新构造入口捕获新目录；旧入口继续保留原快照，不能被全局注册反向修改。
    let mut new = JitLoader::from_context(Arc::new(fixture::with_layout(CompileContext::new(
        machine,
        CompileOptions::off(),
    ))));
    new.add_function("late", &signature, sum).unwrap();
    assert_eq!(
        new.signature("late").unwrap().entry_plan.conv,
        name.as_str()
    );
    assert!(old.add_function("late", &signature, sum).is_err());
    false
}

contract_test!(
    "jit-context",
    jit_entrypoints_share_options_budget_and_cancellation,
    check_jit_entrypoints_share_options_budget_and_cancellation
);
contract_test!(
    "jit-context",
    default_loader_captures_the_abi_directory_at_construction,
    check_default_loader_captures_the_abi_directory_at_construction
);
