use super::*;
use forge_ir::{Endianness, FuncRef};

fn declaration(source: &str) -> FunctionContract {
    let module = forge_ir_llvm_parser::parse_module(source).unwrap();
    FunctionContract::for_declaration(
        module.get_function(FuncRef::new(0)),
        &CompileContext::new_with_abi(
            Arc::new(crate::x86::TargetMachine::new()),
            crate::CompileOptions::off(),
            Arc::new(forge_abi::builtin::registry().unwrap()),
        ),
    )
    .unwrap()
}

#[test]
fn restored_declaration_preserves_exact_types_attributes_and_layouts() {
    let source = "%A = type <{ i8, i24, ptr }> declare signext i8 @f(ptr byval(%A) align 16, i8 zeroext, ptr addrspace(3), ...)";
    let original = declaration(source);
    let context = CompileContext::new_with_abi(
        Arc::new(crate::x86::TargetMachine::new()),
        crate::CompileOptions::off(),
        Arc::new(forge_abi::builtin::registry().unwrap()),
    );
    let types = forge_ir::TypeContext::from_store(TypeStore::with_data_layout(
        original.target.data_layout().clone(),
    ));
    // 污染编号后恢复，跨模块的类型身份仍只由结构及布局决定。
    types.borrow_mut().int_ty(97);
    let function = original.declaration("restored", types).unwrap();
    assert!(function.entry_block.is_none());
    assert!(function.param_attrs[0].byval.is_some());
    assert_eq!(function.param_attrs[0].align, 16);
    assert!(function.param_attrs[1].zeroext);
    assert!(function.ret_attrs[0].signext);
    assert!(original.matches(&FunctionContract::for_declaration(&function, &context).unwrap()));
    let mut wrong = TypeStore::with_data_layout(original.target.data_layout().clone());
    wrong.data_layout.pointer_layout.insert(0, (4, 4));
    assert!(
        original
            .declaration("wrong", forge_ir::TypeContext::from_store(wrong))
            .is_err()
    );
}

#[test]
fn source_types_are_structural_and_lossless_across_stores() {
    let a = declaration("%A = type { i32, ptr } declare void @a(ptr byval(%A) %x)");
    let b = declaration(
        "%Unused = type { i8 } %B = type { i32, ptr } declare void @b(ptr byval(%B) %y)",
    );
    assert!(a.matches(&b));
    assert!(
        declaration("declare void @f(ptr byval(i32))")
            .matches(&declaration("declare void @f(ptr byval(i32) align 4)"))
    );
    for (a, b) in [
        ("declare void @f(i32)", "declare void @f(float)"),
        ("declare void @f(half)", "declare void @f(bfloat)"),
        ("declare i32 @f()", "declare float @f()"),
        ("declare zeroext i8 @f()", "declare signext i8 @f()"),
        ("declare void @f(ptr)", "declare void @f(ptr addrspace(1))"),
        ("declare void @f(i32)", "declare void @f(i32, ...)"),
        ("declare void @f(i8 zeroext)", "declare void @f(i8 signext)"),
        (
            "declare void @f(ptr byval(i32))",
            "declare void @f(ptr byval(i64))",
        ),
        (
            "declare void @f(ptr sret(i32))",
            "declare void @f(ptr sret(float))",
        ),
        (
            "declare void @f(ptr byval(i32) align 4)",
            "declare void @f(ptr byval(i32) align 8)",
        ),
    ] {
        assert!(!declaration(a).matches(&declaration(b)), "{a} / {b}");
    }
    let mut store = TypeStore::new();
    let a = store.int_ty(65536);
    let b = store.int_ty(65537);
    assert_ne!(
        TypeContract::read(&store, a, 0).unwrap(),
        TypeContract::read(&store, b, 0).unwrap()
    );
}

#[test]
fn layouts_follow_target_pointer_width_and_endian_without_host_assumptions() {
    for bytes in [1, 2, 4, 8, 16] {
        for endian in [Endianness::Little, Endianness::Big] {
            let module = forge_ir_llvm_parser::parse_module("declare ptr @f(ptr)").unwrap();
            let f = module.get_function(FuncRef::new(0));
            let mut store = (*f.types.borrow()).clone();
            store.data_layout.pointer_layout.insert(0, (bytes, bytes));
            store.data_layout.endianness = endian;
            // 此测试只校验自包含契约；没有在宿主执行非宿主指令的含义。
            let base = declaration("declare ptr @f(ptr)");
            let target = Arc::new(
                TargetSpec::new(
                    "external-contract-target".into(),
                    None,
                    store.data_layout.clone(),
                    vec![8, 16],
                    crate::TargetFeatures::new(),
                )
                .unwrap(),
            );
            let a = FunctionContract::from_plan(f, &store, target.clone(), &base.plan).unwrap();
            assert_eq!(a.params[0].ty.layout.as_ref().unwrap().size, bytes);
            assert!(
                a.matches(&FunctionContract::from_plan(f, &store, target, &base.plan).unwrap())
            );
            let mut changed = a.clone();
            let mut changed_layout = store.data_layout.clone();
            changed_layout.endianness = if endian == Endianness::Little {
                Endianness::Big
            } else {
                Endianness::Little
            };
            changed.target = Arc::new(
                TargetSpec::new(
                    "external-contract-target".into(),
                    None,
                    changed_layout,
                    vec![8, 16],
                    crate::TargetFeatures::new(),
                )
                .unwrap(),
            );
            assert!(!a.matches(&changed));
            store
                .data_layout
                .pointer_layout
                .insert(0, (bytes * 2, bytes * 2));
            assert!(!a.matches(
                &FunctionContract::from_plan(f, &store, a.target.clone(), &base.plan).unwrap()
            ));
        }
    }
}

#[test]
fn physical_abi_is_checked_but_diagnostic_names_are_ignored() {
    let a = declaration("declare i64 @f(i64)");
    let mut b = a.clone();
    b.plan.note = Some("different backend diagnostic".into());
    b.plan.args[0].what = "renamed".into();
    if let forge_abi::Placement::Reg { reg, .. } = &mut b.plan.args[0].place {
        reg.name = "alias".into();
    }
    assert!(a.matches(&b));
    b.plan.stack.shadow_bytes += 1;
    assert!(!a.matches(&b));
}
