//! 链接事务完整遍历发行目标机；目标契约检查与宿主实际执行分别报告。
#![cfg(feature = "jit")]
#[path = "common/compile_context.rs"]
mod compile_context;
use compile_context::{compiled_in, context};
use forge_codegen::{SymbolRef, TargetMachine, jit::JitLoader};
use forge_ir::{FuncRef, GlobalId};

include!("common/machine_contracts.rs");

fn expect_value<M: TargetMachine>(jit: &JitLoader<M>, name: &str, expected: i64) -> bool {
    let function = jit.bind::<extern "C" fn() -> i64>(name).unwrap();
    let native = function.is_host_compatible();
    if native {
        // SAFETY: 独立宿主 ABI 确认兼容；已发布的整数夹具和所属映射在调用期间存活。
        assert_eq!(unsafe { function.call() }, expected);
    }
    native
}

fn check_private_zero_ids_are_isolated_and_duplicate_exports_do_not_replace<M: TargetMachine>(
    machine: M,
) -> bool {
    let context = context(machine);
    let compiled = |source: &str| compiled_in(source, context.clone());
    let mut jit = JitLoader::from_context(context.clone());
    let source = |entry: &str, value: i64| {
        format!(
            r#"
@state = private global i64 {value}
define internal i64 @helper() {{
entry:
    %v = load i64, ptr @state
    ret i64 %v
}}
define i64 @{entry}() {{
entry:
    %v = call i64 @helper()
    ret i64 %v
}}
"#
        )
    };
    let first = jit.install(compiled(&source("first", 17))).unwrap();
    let old_ptr = jit.get_ptr("first").unwrap();
    let old_code = jit.function("first").unwrap().code.clone();
    // SAFETY: 成功发布的入口属于 loader，读取范围是该函数真实代码长度。
    assert_eq!(
        unsafe { std::slice::from_raw_parts(old_ptr, old_code.len()) },
        old_code
    );
    let second = jit.install(compiled(&source("second", 39))).unwrap();
    assert_ne!(first, second);
    for local in [
        SymbolRef::Function(FuncRef::new(0)),
        SymbolRef::Global(GlobalId::new(0)),
    ] {
        assert_ne!(
            jit.module(first).unwrap().lookup(&local),
            jit.module(second).unwrap().lookup(&local)
        );
    }
    assert!(jit.lookup_symbol("helper").is_none());
    assert!(jit.lookup_symbol("state").is_none());
    let native = expect_value(&jit, "first", 17);
    assert_eq!(expect_value(&jit, "second", 39), native);
    let helper = jit.module(first).unwrap().symbol("helper").unwrap();
    let bound = jit.bind_symbol::<extern "C" fn() -> i64>(helper).unwrap();
    assert_eq!(bound.is_host_compatible(), native);
    if native {
        // SAFETY: 独立宿主检查已通过，私有无参数入口及所属 loader 仍存活。
        assert_eq!(unsafe { bound.call() }, 17);
    }
    let other = JitLoader::from_context(context.clone());
    assert!(other.bind_symbol::<extern "C" fn() -> i64>(helper).is_err());
    assert!(jit.install(compiled(&source("first", 99))).is_err());
    assert!(jit.register_external("first", 1).is_err());
    assert_eq!(jit.get_ptr("first"), Some(old_ptr));
    assert_eq!(jit.function("first").unwrap().code, old_code);
    // 同时检查实际映射，避免只证明用于检查的 Vec 没有被改写。
    assert_eq!(
        unsafe { std::slice::from_raw_parts(old_ptr, old_code.len()) },
        old_code
    );
    assert_eq!(expect_value(&jit, "first", 17), native);
    native
}

fn check_one_session_links_forward_imports_before_publishing_any_module<M: TargetMachine>(
    machine: M,
) -> bool {
    let context = context(machine);
    let compiled = |source: &str| compiled_in(source, context.clone());
    let caller = compiled(
        r#"
@shared = external global i64
declare i64 @later()
define i64 @entry() {
entry:
    %a = call i64 @later()
    %b = load i64, ptr @shared
    %sum = add i64 %a, %b
    ret i64 %sum
}
"#,
    );
    assert_eq!(caller.function_count(), 1);
    assert_eq!(caller.imports()[0].id, FuncRef::new(0));
    assert_eq!(caller.unit("entry").unwrap().id, FuncRef::new(1));
    let mut jit = JitLoader::from_context(context.clone());
    let mut link = jit.link_session();
    let id = link.add(caller).unwrap();
    link.add(compiled(
        r#"
@shared = global i64 19
define i64 @later() {
entry:
    ret i64 23
}
"#,
    ))
    .unwrap();
    link.finish().unwrap();
    assert!(jit.module(id).is_some());
    let native = expect_value(&jit, "entry", 42);
    let before = jit.function("entry").unwrap().code.clone();
    jit.register_external("unrelated", 1).unwrap();
    jit.set_symbol_resolver(|_| Some(2));
    assert_eq!(jit.function("entry").unwrap().code, before);
    assert_eq!(expect_value(&jit, "entry", 42), native);
    native
}

fn check_failed_or_abandoned_session_publishes_neither_code_nor_data<M: TargetMachine>(
    machine: M,
) -> bool {
    let context = context(machine);
    let compiled = |source: &str| compiled_in(source, context.clone());
    let source = r#"
@new_data = global i64 41
declare i64 @absent()
define i64 @new_code() {
entry:
    %v = call i64 @absent()
    ret i64 %v
}
"#;
    let mut jit = JitLoader::from_context(context.clone());
    let good = || compiled("define i64 @good() { entry: ret i64 7 }");
    let mut link = jit.link_session();
    let good_id = link.add(good()).unwrap();
    let bad_id = link.add(compiled(source)).unwrap();
    assert!(link.finish().is_err());
    for id in [good_id, bad_id] {
        assert!(jit.module(id).is_none());
    }
    for name in ["good", "new_code", "new_data"] {
        assert!(jit.lookup_symbol(name).is_none());
    }
    assert!(jit.bind::<extern "C" fn() -> i64>("new_code").is_err());
    let abandoned = {
        let mut link = jit.link_session();
        link.add(good()).unwrap()
    };
    assert!(jit.module(abandoned).is_none());
    jit.install(good()).unwrap();
    expect_value(&jit, "good", 7)
}

fn check_resolver_is_used_for_function_imports_and_displacement_failure_rolls_back<
    M: TargetMachine,
>(
    machine: M,
) -> bool {
    let context = context(machine);
    let compiled = |source: &str| compiled_in(source, context.clone());
    let source = r#"
@new_data = global i64 1
declare i64 @outside()
define i64 @caller() {
entry:
    %v = call i64 @outside()
    ret i64 %v
}
"#;
    let mut jit = JitLoader::from_context(context.clone());
    let module = compiled(source);
    let alignment = u64::from(module.unit("caller").unwrap().artifact.function.alignment);
    // 越界地址仍满足目标声明的入口对齐，确保检查的是位移范围而非先触发对齐错误。
    let outside = u64::MAX - u64::MAX % alignment;
    let hits = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let observed = hits.clone();
    jit.set_symbol_resolver(move |name| {
        if name == "outside" {
            observed.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            Some(outside) // 只参与链接范围校验，永不执行。
        } else {
            None
        }
    });
    let err = jit.install(module).unwrap_err();
    assert!(err.to_string().contains("does not fit"), "{err}");
    assert!(hits.load(std::sync::atomic::Ordering::SeqCst) > 0);
    assert!(jit.lookup_symbol("new_data").is_none());
    assert!(jit.get_ptr("caller").is_none());
    false
}

fn check_install_resolves_recursion_before_returning<M: TargetMachine>(machine: M) -> bool {
    let context = context(machine);
    let compiled = |source: &str| compiled_in(source, context.clone());
    let mut jit = JitLoader::from_context(context.clone());
    jit.install(compiled(
        r#"
define i64 @count(i64 %n) {
entry:
    %zero = icmp eq i64 %n, 0
    br i1 %zero, label %done, label %again
done:
    ret i64 0
again:
    %next = sub i64 %n, 1
    %v = call i64 @count(i64 %next)
    %sum = add i64 %v, 1
    ret i64 %sum
}
"#,
    ))
    .unwrap();
    let f = jit.bind::<extern "C" fn(i64) -> i64>("count").unwrap();
    let native = f.is_host_compatible();
    if native {
        // SAFETY: 独立宿主检查已通过；夹具执行有界整数递归，无外部内存引用。
        assert_eq!(unsafe { f.call(9) }, 9);
    }
    native
}

fn check_external_resolution_is_a_transaction_snapshot<M: TargetMachine>(machine: M) -> bool {
    let context = context(machine);
    let compiled = |source: &str| compiled_in(source, context.clone());
    use std::sync::{
        Arc,
        atomic::{AtomicUsize, Ordering},
    };
    let mut jit = JitLoader::from_context(context.clone());
    let hits = Arc::new(AtomicUsize::new(0));
    let observed = hits.clone();
    jit.set_symbol_resolver(move |name| {
        (name == "external_fn").then(|| {
            // 声明不被调用；不同的假地址用于检测回调是否被重复查询。
            0x1000 + observed.fetch_add(1, Ordering::SeqCst) as u64
        })
    });
    let mut link = jit.link_session();
    let mut ids = Vec::new();
    for name in ["a", "b"] {
        ids.push(
            link.add(compiled(&format!(
                "declare i64 @external_fn() define i64 @{name}() {{ entry: ret i64 42 }}"
            )))
            .unwrap(),
        );
    }
    link.finish().unwrap();
    assert_eq!(hits.load(Ordering::SeqCst), 1);
    for id in ids {
        assert_eq!(
            jit.module(id)
                .unwrap()
                .lookup(&SymbolRef::Function(FuncRef::new(0))),
            Some(0x1000)
        );
    }
    let native = expect_value(&jit, "a", 42);
    assert_eq!(expect_value(&jit, "b", 42), native);
    native
}

fn check_duplicate_exports_and_unsupported_selection_abort_the_whole_transaction<
    M: TargetMachine,
>(
    machine: M,
) -> bool {
    let context = context(machine);
    let compiled = |source: &str| compiled_in(source, context.clone());
    for tail in [
        "define i64 @collision() { entry: ret i64 2 }",
        "define weak i64 @weak_fn() { entry: ret i64 2 }",
        "$group = comdat any define i64 @selected() comdat $group { entry: ret i64 2 }",
    ] {
        let mut jit = JitLoader::from_context(context.clone());
        let mut link = jit.link_session();
        let id = link
            .add(compiled(
                "@data = global i64 1 define i64 @collision() { entry: ret i64 1 }",
            ))
            .unwrap();
        link.add(compiled(tail)).unwrap();
        assert!(link.finish().is_err(), "{tail}");
        assert!(jit.module(id).is_none());
        assert!(jit.lookup_symbol("data").is_none());
        assert!(jit.get_ptr("collision").is_none());
    }
    false
}

#[cfg(windows)]
fn check_imports_resolve_in_the_target_address_domain_before_publication<M: TargetMachine>(
    machine: M,
) -> bool {
    let context = context(machine);
    let compiled = |source: &str| compiled_in(source, context.clone());
    let mut jit = JitLoader::from_context(context.clone());
    let source = "declare ptr @GetProcAddress(ptr, ptr)";
    let module = compiled(source);
    let native = context.machine().host_abi().is_some_and(|host| {
        host.supports(module.target()) && host.supports_features(module.target().features())
    });
    let expected = if native {
        jit.lookup_symbol("GetProcAddress").unwrap()
    } else {
        // Windows 进程中的真实地址不能成为客体 API。先证明默认目录不会解析它，
        // 再注入目标地址；这里只核对声明身份，不调用这个测试地址。
        let error = jit.install(compiled(source)).unwrap_err();
        assert!(error.to_string().contains("unresolved"), "{error}");
        let address = u64::from(module.target().data_layout().pointer_layout[&0].1);
        jit.set_symbol_resolver(move |name| (name == "GetProcAddress").then_some(address));
        address
    };
    let id = jit.install(module).unwrap();
    assert_eq!(
        jit.module(id)
            .unwrap()
            .lookup(&SymbolRef::Function(FuncRef::new(0))),
        Some(expected)
    );
    assert!(jit.get_ptr("GetProcAddress").is_none());
    false
}

contract_test!(
    "jit-session",
    private_zero_ids_are_isolated_and_duplicate_exports_do_not_replace,
    check_private_zero_ids_are_isolated_and_duplicate_exports_do_not_replace
);

contract_test!(
    "jit-session",
    one_session_links_forward_imports_before_publishing_any_module,
    check_one_session_links_forward_imports_before_publishing_any_module
);

contract_test!(
    "jit-session",
    failed_or_abandoned_session_publishes_neither_code_nor_data,
    check_failed_or_abandoned_session_publishes_neither_code_nor_data
);

contract_test!(
    "jit-session",
    resolver_is_used_for_function_imports_and_displacement_failure_rolls_back,
    check_resolver_is_used_for_function_imports_and_displacement_failure_rolls_back
);

contract_test!(
    "jit-session",
    install_resolves_recursion_before_returning,
    check_install_resolves_recursion_before_returning
);

contract_test!(
    "jit-session",
    external_resolution_is_a_transaction_snapshot,
    check_external_resolution_is_a_transaction_snapshot
);

contract_test!(
    "jit-session",
    duplicate_exports_and_unsupported_selection_abort_the_whole_transaction,
    check_duplicate_exports_and_unsupported_selection_abort_the_whole_transaction
);

#[cfg(windows)]
contract_test!(
    "jit-session",
    imports_resolve_in_the_target_address_domain_before_publication,
    check_imports_resolve_in_the_target_address_domain_before_publication
);
