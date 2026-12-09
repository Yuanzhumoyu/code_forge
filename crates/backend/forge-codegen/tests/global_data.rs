//! 目标全局布局不能依赖编译进程的地址、usize 或初值 Vec 的偶然长度。
use forge_codegen::{CompileOptions, CompileSession, DataAccess, DataInitializer, TargetMachine};
use forge_ir::{Endianness, GlobalVariable, Module, TypeId};
use std::sync::Arc;

#[cfg(feature = "jit")]
#[path = "common/compile_context.rs"]
mod compile_context;

include!("common/machine_contracts.rs");

#[cfg(feature = "jit")]
fn loader<M: TargetMachine>(machine: Arc<M>) -> forge_codegen::jit::JitLoader<M> {
    forge_codegen::jit::JitLoader::from_context(Arc::new(forge_codegen::CompileContext::new(
        machine,
        CompileOptions::off(),
    )))
}

fn check_scalable_global_storage_is_a_capability_gap<M: TargetMachine>(machine: M) -> bool {
    let mut module = Module::new();
    let ty = module.types.borrow_mut().scalable_vector_ty(TypeId::I16, 4);
    module
        .add_global(GlobalVariable::mutable("scalable", ty))
        .unwrap();
    let error = CompileSession::new(machine)
        .compile_module(&module)
        .err()
        .expect("可伸缩全局对象必须拒绝固定分配");
    assert_eq!(error.gap_id().as_deref(), Some("GLOBAL_SCALABLE_STORAGE"));
    false
}

fn check_globals_are_target_descriptions_and_declarations_are_not_zero_definitions<
    M: TargetMachine,
>(
    machine: M,
) -> bool {
    let machine = Arc::new(machine);
    for bytes in [1, 2, 4, 8, 16] {
        for endian in [Endianness::Little, Endianness::Big] {
            let mut module = Module::new();
            {
                let mut types = module.types.borrow_mut();
                types.data_layout.pointer_layout.insert(0, (bytes, bytes));
                types.data_layout.endianness = endian;
                types.data_layout.integer_alignments.insert(24, 4);
            }
            let ty = module.types.int_ty(24);
            module
                .add_global(GlobalVariable::mutable("imported", ty))
                .unwrap();
            module
                .add_global(GlobalVariable::mutable("zero", ty).with_init(vec![0; 3]))
                .unwrap();
            let mut value = GlobalVariable::constant("value", ty).with_init(vec![1, 2, 3]);
            value.alignment = 64;
            module.add_global(value).unwrap();
            let compiled = CompileSession::from_arc(machine.clone())
                .compile_module(&module)
                .unwrap();
            drop(module);
            assert_eq!(compiled.data_layout().pointer_size(0), bytes);
            assert_eq!(compiled.data_layout().endianness, endian);
            let globals = compiled.globals();
            assert_eq!(globals[0].initializer, DataInitializer::Declaration);
            assert_eq!(globals[1].initializer, DataInitializer::Zero);
            assert_eq!(
                globals[2].initializer,
                DataInitializer::Bytes(vec![1, 2, 3])
            );
            assert_eq!(globals[2].access, DataAccess::ReadOnly);
            assert_eq!(globals[2].alignment, 64);
            assert!(
                globals
                    .iter()
                    .all(|g| g.size == 3 && g.allocation_size == 4)
            );
        }
    }
    false
}

fn check_malformed_initializers_alignment_and_target_extent_fail_before_allocation<
    M: TargetMachine,
>(
    machine: M,
) -> bool {
    let machine = Arc::new(machine);
    for options in [
        CompileOptions::off(),
        CompileOptions::speed(forge_opt::OptimizationLevel::O2),
    ] {
        for (length, align) in [(1, 4096), (9, 8), (8, 3)] {
            let mut module = Module::new();
            let mut global = GlobalVariable::mutable("bad", TypeId::I64).with_init(vec![0; length]);
            global.alignment = align;
            module.add_global(global).unwrap();
            let result = CompileSession::from_arc(machine.clone())
                .with_options(options.clone())
                .compile_module(&module);
            let error = result.err().expect("无效初值或对齐必须拒绝");
            assert!(
                matches!(error.ir_error(), forge_ir::IrError::Semantic(_)),
                "len={length}, align={align}: {error}"
            );
            assert_eq!(error.gap_id(), None);
        }
    }
    let mut module = Module::new();
    module
        .types
        .borrow_mut()
        .data_layout
        .pointer_layout
        .insert(0, (1, 1));
    let ty = module.types.borrow_mut().array_ty(TypeId::I8, 256);
    module
        .add_global(GlobalVariable::mutable("too_large", ty).with_init(vec![0; 256]))
        .unwrap();
    assert!(
        CompileSession::from_arc(machine)
            .compile_module(&module)
            .is_err()
    );
    false
}

#[cfg(feature = "jit")]
fn check_data_install_resolves_imports_and_publishes_only_after_complete_validation<
    M: TargetMachine,
>(
    machine: M,
) -> bool {
    let machine = Arc::new(machine);
    let mut module = Module::new();
    let mut good = GlobalVariable::mutable("good", TypeId::I64).with_init(vec![0; 8]);
    good.alignment = 4096;
    module.add_global(good).unwrap();
    module
        .add_global(GlobalVariable::mutable("imported", TypeId::I64))
        .unwrap();
    let compile = || {
        CompileSession::from_arc(machine.clone())
            .compile_module(&module)
            .unwrap()
    };
    let mut jit = loader(machine.clone());
    assert!(jit.install(compile()).is_err());
    assert!(jit.lookup_symbol("good").is_none());
    // 导入地址只验证解析身份，不读取。按产物对齐选择低地址，避免窄目标依赖宿主分配。
    let description = compile();
    let address = u64::from(description.globals()[1].alignment);
    let expected = vec![0; usize::try_from(description.globals()[0].size).unwrap()];
    jit.set_symbol_resolver(move |name| (name == "imported").then_some(address));
    jit.install(compile()).unwrap();
    assert_eq!(jit.lookup_symbol("imported"), Some(address));
    // 局部 GlobalId 不占用名字空间；不存在隐式 G1 别名。
    assert_eq!(jit.lookup_symbol("G1"), None);
    let good = jit.lookup_symbol("good").unwrap();
    assert_eq!(good % 4096, 0);
    let pointer = jit.get_data_ptr("good").unwrap();
    // SAFETY: loader保活完整对象；只读取目标描述中的大小，没有同时执行的代码。
    assert_eq!(
        unsafe { std::slice::from_raw_parts(pointer, expected.len()) },
        expected
    );
    assert!(jit.install(compile()).is_err());
    assert_eq!(jit.lookup_symbol("good"), Some(good));
    // 两个不同指针域允许数值地址相同；工作存储仍按发布身份隔离。
    // 私有同名对象不能被误当成另一模块的导出对象，也不把外部声明视为本模块存储。
    let mut domains = loader(machine.clone());
    let image = |bits, declaration: &str| {
        let source = format!("target datalayout = \"e-p:{bits}:{bits}\"\n{declaration}");
        let module = forge_ir_llvm_parser::parse_module(&source).unwrap();
        CompileSession::from_arc(machine.clone())
            .compile_module(&module)
            .unwrap()
    };
    let private = domains
        .install(image(8, "@shared = private global i8 11"))
        .unwrap();
    domains
        .install(image(16, "@shared = global i8 23"))
        .unwrap();
    let private_module = domains.module(private).unwrap();
    assert_eq!(
        private_module.lookup(&forge_codegen::SymbolRef::named("shared")),
        domains.lookup_symbol("shared")
    );
    // SAFETY: 各指针只读取所属装载器保活的一个 i8 字节，没有生成代码并发写入。
    unsafe {
        assert_eq!(
            private_module
                .working_ptr(&forge_codegen::SymbolRef::named("shared"))
                .unwrap()
                .read(),
            11
        );
        assert_eq!(domains.get_data_ptr("shared").unwrap().read(), 23);
    }
    let address = domains.lookup_symbol("shared").unwrap();
    domains.set_symbol_resolver(move |name| (name == "alias").then_some(address));
    let imported = domains
        .install(image(16, "@alias = external global i8"))
        .unwrap();
    assert!(
        domains
            .module(imported)
            .unwrap()
            .working_ptr(&forge_codegen::SymbolRef::named("alias"))
            .is_none()
    );
    assert!(domains.get_data_ptr("alias").is_none());
    false
}

#[cfg(feature = "jit")]
fn check_unsupported_global_semantics_cannot_be_published_as_ordinary_bytes<M: TargetMachine>(
    machine: M,
) -> bool {
    let machine = Arc::new(machine);
    let declarations = [
        "@bad = thread_local global i64 0",
        "@bad = addrspace(7) global i64 0",
        "@bad = weak global i64 0",
        "@bad = global ptr addrspacecast (ptr addrspace(7) @good to ptr)",
    ];
    for declaration in declarations {
        let source = format!("@good = global i64 0\n{declaration}");
        let module = forge_ir_llvm_parser::parse_module(&source).unwrap();
        // 序列化不能清掉阻止占位字节执行的语义状态。
        let module = Module::from_binary(&module.to_binary()).unwrap();
        let compiled = CompileSession::from_arc(machine.clone())
            .compile_module(&module)
            .unwrap();
        let mut jit = loader(machine.clone());
        let error = jit.install(compiled).unwrap_err();
        assert_eq!(
            error.gap_id().as_deref(),
            Some(if declaration.contains("addrspacecast") {
                "ABI_DATA_EXPRESSION_PROVIDER"
            } else if declaration.contains("weak") || declaration.contains("thread_local") {
                "ABI_LINK_SYMBOL_SELECTION"
            } else {
                "ABI_JIT_DATA_PROVIDER"
            }),
            "{declaration}: {error}"
        );
        assert!(jit.lookup_symbol("good").is_none(), "{declaration}");
        assert!(jit.lookup_symbol("bad").is_none(), "{declaration}");
    }
    false
}

#[cfg(feature = "jit")]
fn check_evaluated_expression_bytes_are_loadable_and_narrow_import_addresses_are_checked<
    M: TargetMachine,
>(
    machine: M,
) -> bool {
    let machine = Arc::new(machine);
    let module =
        forge_ir_llvm_parser::parse_module("@literal = global ptr inttoptr (i64 42 to ptr)")
            .unwrap();
    let compiled = CompileSession::from_arc(machine.clone())
        .compile_module(&module)
        .unwrap();
    assert!(compiled.globals()[0].relocations.is_empty());
    let expected = module
        .get_global(module.find_global("literal").unwrap())
        .unwrap()
        .init
        .clone()
        .unwrap();
    let mut jit = loader(machine.clone());
    jit.install(compiled).unwrap();
    let address = jit.get_data_ptr("literal").unwrap();
    // SAFETY: 此映射由 loader 保活，只读取已声明的初值范围；不会解引用初值中的 42。
    assert_eq!(
        unsafe { std::slice::from_raw_parts(address, expected.len()) },
        expected
    );

    let module = forge_ir_llvm_parser::parse_module(
        "target datalayout = \"e-p:8:8\"\n@imported = external global i8",
    )
    .unwrap();
    let compiled = CompileSession::from_arc(machine.clone())
        .compile_module(&module)
        .unwrap();
    let mut jit = loader(machine);
    // 超出 8 位目标的地址只参加范围检查，不读取这个测试地址。
    jit.set_symbol_resolver(|name| (name == "imported").then_some(256));
    let error = jit.install(compiled).unwrap_err();
    assert!(matches!(error, forge_ir::IrError::Semantic(_)), "{error}");
    assert_eq!(error.gap_id(), None);
    assert!(
        error.to_string().contains("address does not fit"),
        "{error}"
    );
    assert!(jit.lookup_symbol("G0").is_none());
    false
}

#[cfg(feature = "jit")]
fn check_compiled_globals_execute_after_source_and_compiler_are_dropped<M: TargetMachine>(
    machine: M,
) -> bool {
    let machine = Arc::new(machine);
    let source = r#"
@value = global i64 41, align 4096
@G0 = constant i64 7, align 64
define i64 @update() {
entry:
    %a = load i64, ptr @value
    %b = load i64, ptr @G0
    %sum = add i64 %a, %b
    store i64 %sum, ptr @value
    ret i64 %sum
}
"#;
    let compiled = {
        let context = Arc::new(compile_context::with_layout(
            forge_codegen::CompileContext::new(machine.clone(), CompileOptions::off()),
        ));
        let module = compile_context::module_in(source, &context);
        // 默认C约定由请求的目标ABI目录解析，删除宿主平台与约定名称的分派。
        CompileSession::from_context(context)
            .compile_module(&module)
            .unwrap()
    };
    let mut jit = loader(machine.clone());
    jit.install(compiled).unwrap();
    let function = jit.bind::<extern "C" fn() -> i64>("update").unwrap();
    let native = function.is_host_compatible();
    if native {
        // SAFETY: 独立ABI确认本机代码，只读写loader保活的正确对齐i64对象。
        assert_eq!(unsafe { function.call() }, 48);
        assert_eq!(unsafe { function.call() }, 55);
    }
    println!(
        "GLOBAL-DATA-EXECUTION isa={} calls={}",
        machine.isa_info().name(),
        if native { 2 } else { 0 }
    );
    native
}

contract_test!(
    "global-data",
    scalable_global_storage_is_a_capability_gap,
    check_scalable_global_storage_is_a_capability_gap
);
contract_test!(
    "global-data",
    globals_are_target_descriptions_and_declarations_are_not_zero_definitions,
    check_globals_are_target_descriptions_and_declarations_are_not_zero_definitions
);
contract_test!(
    "global-data",
    malformed_initializers_alignment_and_target_extent_fail_before_allocation,
    check_malformed_initializers_alignment_and_target_extent_fail_before_allocation
);
#[cfg(feature = "jit")]
contract_test!(
    "global-data",
    data_install_resolves_imports_and_publishes_only_after_complete_validation,
    check_data_install_resolves_imports_and_publishes_only_after_complete_validation
);
#[cfg(feature = "jit")]
contract_test!(
    "global-data",
    unsupported_global_semantics_cannot_be_published_as_ordinary_bytes,
    check_unsupported_global_semantics_cannot_be_published_as_ordinary_bytes
);
#[cfg(feature = "jit")]
contract_test!(
    "global-data",
    evaluated_expression_bytes_are_loadable_and_narrow_import_addresses_are_checked,
    check_evaluated_expression_bytes_are_loadable_and_narrow_import_addresses_are_checked
);
#[cfg(feature = "jit")]
contract_test!(
    "global-data",
    compiled_globals_execute_after_source_and_compiler_are_dropped,
    check_compiled_globals_execute_after_source_and_compiler_are_dropped
);
