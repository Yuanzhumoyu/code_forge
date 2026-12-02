//! 跨模块契约必须在 resolver、分配与发布之前一致；完整遍历发行目标机。
#![cfg(feature = "jit")]
#[path = "common/compile_context.rs"]
mod compile_context;
#[path = "common/renamed_machine.rs"]
mod renamed_machine;
use compile_context::{compiled_in, context, module_in};
use forge_codegen::{
    CompileContext, CompileOptions, CompileSession, CompiledModule, TargetMachine, jit::JitLoader,
};
use forge_ir::CallConvId;
use std::sync::{
    Arc,
    atomic::{AtomicUsize, Ordering},
};

include!("common/machine_contracts.rs");

fn external_context<M: TargetMachine>(
    machine: M,
) -> Arc<CompileContext<renamed_machine::RenamedMachine<M>>> {
    let machine = Arc::new(machine);
    let original = CompileContext::new(machine.clone(), CompileOptions::off());
    let registry = renamed_machine::registry(&original);
    Arc::new(CompileContext::new_with_abi(
        Arc::new(renamed_machine::RenamedMachine::new(machine)),
        CompileOptions::off(),
        Arc::new(registry),
    ))
}

fn compiled_external<M: TargetMachine>(
    source: &str,
    context: Arc<CompileContext<M>>,
) -> CompiledModule {
    let mut module = module_in(source, &context);
    for function in module.iter_functions_mut() {
        function.calling_convention = CallConvId::named(renamed_machine::CONVENTION);
    }
    CompileSession::from_context(context)
        .compile_module(&module)
        .unwrap()
}

fn check_incompatible_imports_reject_before_resolving_and_preserve_published_code<
    M: TargetMachine,
>(
    machine: M,
) -> bool {
    // inreg 先成为有效的声明策略，才检查跨模块属性是否一致。尺寸来自目标布局。
    let context = context(machine);
    let prototype = compiled_in(
        "define i64 @f(i64 %x) { entry: ret i64 %x }",
        context.clone(),
    );
    let types = forge_ir::TypeStore::with_data_layout(prototype.target().data_layout().clone());
    let layout = types.layout(forge_ir::TypeId::I64).unwrap();
    let integer = forge_abi::TyView::int(layout.size, layout.align);
    let mut registry = (**context.abi_registry()).clone();
    let base = registry
        .resolve_conv(context.machine().isa_info().name(), "c")
        .unwrap();
    let mut rules = registry.rules(&base).unwrap().clone();
    let mut marked = rules
        .classify
        .iter()
        .find(|rule| {
            rule.when.matches(&integer)
                && matches!(
                    &rule.do_,
                    // 宽整数可能占多个目标载体；inreg 契约不能以“一条 GPR”作为先决条件。
                    forge_abi::rules::ClassAction::Direct { pool, .. }
                        if pool == &rules.int_pool
                )
        })
        .expect("host convention must declare the tested integer input")
        .clone();
    marked.inreg = true;
    rules.classify.push(marked);
    registry.insert_rules(rules).unwrap();
    let context = Arc::new((*context).clone().with_abi_registry(Arc::new(registry)));
    for declaration in [
        "declare i64 @f()",
        "declare i64 @f(double)",
        "declare double @f(i64)",
        "declare i64 @f(i64, ...)",
        "declare i64 @f(i64 inreg)",
    ] {
        for already_published in [false, true] {
            let mut jit = JitLoader::from_context(context.clone());
            let definition = compiled_in(
                "define i64 @f(i64 %x) { entry: ret i64 %x }",
                context.clone(),
            );
            let old = if already_published {
                jit.install(definition).unwrap();
                Some(jit.get_ptr("f").unwrap())
            } else {
                None
            };
            jit.set_symbol_resolver(|_| panic!("inconsistent contract reached resolver"));
            let mut link = jit.link_session();
            if !already_published {
                link.add(compiled_in(
                    "define i64 @f(i64 %x) { entry: ret i64 %x }",
                    context.clone(),
                ))
                .unwrap();
            }
            let id = link
                .add(compiled_in(
                    &format!("declare i64 @unresolved() {declaration}"),
                    context.clone(),
                ))
                .unwrap();
            let err = link.finish().unwrap_err();
            assert!(
                err.to_string().contains("contract mismatch for f"),
                "{declaration}: {err}"
            );
            assert!(jit.module(id).is_none());
            assert_eq!(jit.get_ptr("f"), old);
        }
    }
    false
}

fn check_function_and_data_names_cannot_be_interchanged<M: TargetMachine>(machine: M) -> bool {
    let context = context(machine);
    for (definition, declaration) in [
        ("@f = global i64 3", "declare i64 @f()"),
        (
            "define i64 @f() { entry: ret i64 3 }",
            "@f = external global i64",
        ),
    ] {
        for published in [false, true] {
            let mut jit = JitLoader::from_context(context.clone());
            if published {
                jit.install(compiled_in(definition, context.clone()))
                    .unwrap();
            }
            let mut link = jit.link_session();
            if !published {
                link.add(compiled_in(definition, context.clone())).unwrap();
            }
            link.add(compiled_in(declaration, context.clone())).unwrap();
            let err = link.finish().unwrap_err();
            assert!(err.to_string().contains("symbol kind mismatch"), "{err}");
        }
    }
    false
}

fn check_external_declarations_are_consistent_across_transactions_and_rollback<M: TargetMachine>(
    machine: M,
) -> bool {
    let context = context(machine);
    let mut jit = JitLoader::from_context(context.clone());
    let hits = Arc::new(AtomicUsize::new(0));
    let observed = hits.clone();
    // 假地址只用于未被调用的声明，绝不执行。
    jit.set_symbol_resolver(move |name| {
        observed.fetch_add(1, Ordering::SeqCst);
        (name == "external").then_some(0x1000)
    });
    let mut link = jit.link_session();
    link.add(compiled_in("declare i32 @external()", context.clone()))
        .unwrap();
    link.add(compiled_in("declare i64 @external()", context.clone()))
        .unwrap();
    assert!(link.finish().is_err());
    assert_eq!(hits.load(Ordering::SeqCst), 0);
    // 失败事务的 i32 声明不能留下来。成功后即使修改 resolver，也不能改变已接受的契约。
    jit.install(compiled_in("declare i64 @external()", context.clone()))
        .unwrap();
    assert_eq!(hits.load(Ordering::SeqCst), 1);
    assert!(
        jit.install(compiled_in("declare float @external()", context.clone()))
            .is_err()
    );
    assert_eq!(hits.load(Ordering::SeqCst), 1);
    jit.install(compiled_in("declare i64 @external()", context.clone()))
        .unwrap();
    false
}

fn check_resolver_failure_does_not_commit_a_declaration_contract<M: TargetMachine>(
    machine: M,
) -> bool {
    let context = context(machine);
    let mut jit = JitLoader::from_context(context.clone());
    assert!(
        jit.install(compiled_in(
            "declare i32 @contract_missing_symbol()",
            context.clone()
        ))
        .is_err()
    );
    // 首次解析失败后，可按真实的新签名重试；假地址不被执行。
    jit.register_external("contract_missing_symbol", 0x1000)
        .unwrap();
    jit.install(compiled_in(
        "declare i64 @contract_missing_symbol()",
        context.clone(),
    ))
    .unwrap();
    false
}

fn check_separate_type_stores_and_byval_scalar_share_definition_contract<M: TargetMachine>(
    machine: M,
) -> bool {
    let context = context(machine);
    for (declaration, definition) in [
        (
            "declare i32 @f(ptr byval(i32))",
            "define i32 @f(ptr byval(i32) %p) { entry: %v = load i32, ptr %p ret i32 %v }",
        ),
        (
            "declare void @f(ptr byval(double))",
            "define void @f(ptr byval(double) %p) { entry: ret void }",
        ),
        (
            "declare void @f(ptr byval(<16 x i8>))",
            "define void @f(ptr byval(<16 x i8>) %p) { entry: ret void }",
        ),
        (
            "%A = type { i32, i32 } declare void @f(ptr byval(%A))",
            "%Unused = type { i8 } %B = type { i32, i32 } define void @f(ptr byval(%B) %renamed) { entry: ret void }",
        ),
    ] {
        let mut jit = JitLoader::from_context(context.clone());
        let mut link = jit.link_session();
        link.add(compiled_in(declaration, context.clone())).unwrap();
        link.add(compiled_in(definition, context.clone())).unwrap();
        link.finish().unwrap();
    }
    false
}

fn check_external_backend_same_names_with_different_abi_data_are_not_equivalent<
    M: TargetMachine,
>(
    machine: M,
) -> bool {
    use renamed_machine::{CONVENTION, NAME};
    let context = external_context(machine);
    let mut modified = (**context.abi_registry()).clone();
    let pool = modified.rules(CONVENTION).unwrap().int_pool.clone();
    let mut binding = modified.binding(NAME, CONVENTION).unwrap().clone();
    let registers = binding.pools.get_mut(&pool).unwrap();
    assert!(registers.len() >= 2, "本夹具需要两个不同的整数参数寄存器");
    registers.swap(0, 1);
    modified.insert_binding(binding).unwrap();
    let modified = Arc::new((*context).clone().with_abi_registry(Arc::new(modified)));
    let definition = compiled_external(
        "define i64 @f(i64 %x) { entry: ret i64 %x }",
        context.clone(),
    );
    let declaration = compiled_external("declare i64 @f(i64)", modified);
    let mut jit = JitLoader::from_context(context);
    let mut link = jit.link_session();
    link.add(definition).unwrap();
    link.add(declaration).unwrap();
    assert!(
        link.finish()
            .unwrap_err()
            .to_string()
            .contains("contract mismatch")
    );
    false
}

fn check_matching_forward_contract_executes_register_and_stack_arguments<M: TargetMachine>(
    machine: M,
) -> bool {
    let context = context(machine);
    let isa = context.machine().isa_info().name();
    let registry = context.abi_registry();
    let convention = registry.resolve_conv(isa, "c").unwrap();
    let rules = registry.rules(&convention).unwrap();
    let capacity = registry.binding(isa, &convention).unwrap().pools[&rules.int_pool].len();
    // 多于全部整数参数寄存器，确保夹具真正到达栈参数；不固定系统 ABI 的数量。
    let count = capacity.checked_add(1).unwrap();
    let parameters = (0..count)
        .map(|i| format!("i64 %p{i}"))
        .collect::<Vec<_>>()
        .join(", ");
    let declarations = vec!["i64"; count].join(", ");
    let arguments = (0..count)
        .map(|i| {
            format!(
                "i64 {}",
                if i == 0 {
                    19
                } else if i == count - 1 {
                    23
                } else {
                    0
                }
            )
        })
        .collect::<Vec<_>>()
        .join(", ");
    let caller = format!(
        "declare i64 @sum({declarations}) define i64 @entry() {{ entry: %v = call i64 @sum({arguments}) ret i64 %v }}"
    );
    let callee = format!(
        "define i64 @sum({parameters}) {{ entry: %v = add i64 %p0, %p{} ret i64 %v }}",
        count - 1
    );
    let callee = compiled_in(&callee, context.clone());
    let plan = &callee.signature("sum").unwrap().original_entry_plan;
    assert!(
        plan.args
            .iter()
            .any(|arg| arg.place.reg_refs().next().is_some()),
        "{isa}: 没有寄存器参数"
    );
    assert!(
        plan.args
            .iter()
            .any(|arg| arg.place.stack_offset().is_some()
                || matches!(arg.place, forge_abi::Placement::RegStack { .. })),
        "{isa}: 没有栈参数"
    );
    let mut jit = JitLoader::from_context(context.clone());
    // 同一链接事务共享映射，不假定短分支可以跨任意独立映射。
    let mut link = jit.link_session();
    link.add(compiled_in(&caller, context)).unwrap();
    link.add(callee).unwrap();
    link.finish().unwrap();
    let function = jit.bind::<extern "C" fn() -> i64>("entry").unwrap();
    let native = function.is_host_compatible();
    if native {
        // SAFETY: 独立宿主 ABI 确认入口兼容，整数夹具及 loader 在调用期存活。
        assert_eq!(unsafe { function.call() }, 42);
    }
    native
}

fn check_revision_mismatch_rejects_before_resolver_and_matching_revision_links<M: TargetMachine>(
    machine: M,
) -> bool {
    use renamed_machine::CONVENTION;
    let context = external_context(machine);
    let compile = |source: &str, revision: Option<&str>| {
        let mut registry = (**context.abi_registry()).clone();
        let mut rules = registry.rules(CONVENTION).unwrap().clone();
        rules.revision = revision.map(|value| forge_abi::AbiRevision::new(value).unwrap());
        registry.insert_rules(rules).unwrap();
        compiled_external(
            source,
            Arc::new((*context).clone().with_abi_registry(Arc::new(registry))),
        )
    };
    for published in [false, true] {
        for declaration_revision in [None, Some("next"), Some("current")] {
            let mut jit = JitLoader::from_context(context.clone());
            let definition = compile(
                "define i64 @f(i64 %x) { entry: ret i64 %x }",
                Some("current"),
            );
            let mut definition = Some(definition);
            if published {
                jit.install(definition.take().unwrap()).unwrap();
            }
            jit.set_symbol_resolver(|_| panic!("revision mismatch reached resolver"));
            let mut link = jit.link_session();
            if let Some(definition) = definition {
                link.add(definition).unwrap();
            }
            let id = link
                .add(compile("declare i64 @f(i64)", declaration_revision))
                .unwrap();
            let result = link.finish();
            if declaration_revision == Some("current") {
                result.unwrap();
                assert!(jit.module(id).is_some());
            } else {
                assert!(
                    result
                        .unwrap_err()
                        .to_string()
                        .contains("contract mismatch for f")
                );
                assert!(jit.module(id).is_none());
            }
        }
    }
    false
}

contract_test!(
    "jit-link",
    incompatible_imports_reject_before_resolving_and_preserve_published_code,
    check_incompatible_imports_reject_before_resolving_and_preserve_published_code
);
contract_test!(
    "jit-link",
    function_and_data_names_cannot_be_interchanged,
    check_function_and_data_names_cannot_be_interchanged
);
contract_test!(
    "jit-link",
    external_declarations_are_consistent_across_transactions_and_rollback,
    check_external_declarations_are_consistent_across_transactions_and_rollback
);
contract_test!(
    "jit-link",
    resolver_failure_does_not_commit_a_declaration_contract,
    check_resolver_failure_does_not_commit_a_declaration_contract
);
contract_test!(
    "jit-link",
    separate_type_stores_and_byval_scalar_share_definition_contract,
    check_separate_type_stores_and_byval_scalar_share_definition_contract
);
contract_test!(
    "jit-link",
    external_backend_same_names_with_different_abi_data_are_not_equivalent,
    check_external_backend_same_names_with_different_abi_data_are_not_equivalent
);
contract_test!(
    "jit-link",
    matching_forward_contract_executes_register_and_stack_arguments,
    check_matching_forward_contract_executes_register_and_stack_arguments
);
contract_test!(
    "jit-link",
    revision_mismatch_rejects_before_resolver_and_matching_revision_links,
    check_revision_mismatch_rejects_before_resolver_and_matching_revision_links
);
