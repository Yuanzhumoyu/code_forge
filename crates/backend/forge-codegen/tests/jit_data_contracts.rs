//! 数据契约在 resolver 与分配前检查；完整遍历发行清单，按目标端序读取数据。
#![cfg(feature = "jit")]
#[path = "common/compile_context.rs"]
mod compile_context;
use compile_context::{compiled_in, context};
use forge_codegen::{TargetMachine, jit::JitLoader};
use std::sync::{
    Arc,
    atomic::{AtomicUsize, Ordering},
};

include!("common/machine_contracts.rs");

fn check_incompatible_data_reject_before_resolver_and_preserve_published_objects<
    M: TargetMachine,
>(
    machine: M,
) -> bool {
    let context = context(machine);
    let compiled = |source: &str| compiled_in(source, context.clone());
    let definition = compiled("@data = global i32 42, align 4");
    let mut layout = definition.data_layout().clone();
    layout.endianness = match layout.endianness {
        forge_ir::Endianness::Little => forge_ir::Endianness::Big,
        forge_ir::Endianness::Big => forge_ir::Endianness::Little,
    };
    // 只反转端序，完整保留目标的指针大小、对齐及全部布局表，不重建简化布局。
    let opposite = format!("target datalayout = \"{layout}\"\n@data = external global i32");
    for declaration in [
        "@data = external global i64",
        "@data = external global float",
        "@data = external constant i32",
        "@data = external global [4 x i8]",
        "@data = external global i32, align 64",
        opposite.as_str(),
    ] {
        for published in [false, true] {
            let mut jit = JitLoader::from_context(context.clone());
            if published {
                jit.install(compiled("@data = global i32 42, align 4"))
                    .unwrap();
            }
            let address = jit.lookup_symbol("data");
            let label = declaration.to_owned();
            jit.set_symbol_resolver(move |name| {
                panic!("inconsistent data contract reached resolver: {label}, published={published}, name={name}")
            });
            let mut link = jit.link_session();
            // 声明先加入，验证前向定义仍会检查契约。
            let artifact = compiled(declaration);
            assert_eq!(artifact.globals().len(), 1, "{declaration}");
            let id = link.add(artifact).unwrap();
            link.add(compiled("@unresolved = external global i32"))
                .unwrap();
            if !published {
                link.add(compiled("@data = global i32 42, align 4"))
                    .unwrap();
            }
            let err = link.finish().unwrap_err();
            assert!(
                err.to_string().contains("contract mismatch for data"),
                "{declaration}: {err}"
            );
            assert!(jit.module(id).is_none());
            // lookup_symbol 对未发布名字也会调用 resolver；发布断言前撤下哨兵回调。
            jit.set_symbol_resolver(|_| None);
            assert_eq!(jit.lookup_symbol("data"), address);
        }
    }
    false
}

fn check_stronger_definition_alignment_satisfies_all_declarations_in_either_order<
    M: TargetMachine,
>(
    machine: M,
) -> bool {
    let context = context(machine);
    let compiled = |source: &str| compiled_in(source, context.clone());
    let data = compiled("@data = global i32 42, align 64");
    let expected = match data.data_layout().endianness {
        forge_ir::Endianness::Little => 42i32.to_le_bytes(),
        forge_ir::Endianness::Big => 42i32.to_be_bytes(),
    };
    for definition_first in [false, true] {
        for published in [false, true] {
            let mut jit = JitLoader::from_context(context.clone());
            if published {
                jit.install(compiled("@data = global i32 42, align 64"))
                    .unwrap();
            }
            let mut link = jit.link_session();
            if !published && definition_first {
                link.add(compiled("@data = global i32 42, align 64"))
                    .unwrap();
            }
            let a = link
                .add(compiled("@data = external global i32, align 4"))
                .unwrap();
            let b = link
                .add(compiled("@data = external global i32, align 32"))
                .unwrap();
            if !published && !definition_first {
                link.add(compiled("@data = global i32 42, align 64"))
                    .unwrap();
            }
            link.finish().unwrap();
            let address = jit.lookup_symbol("data").unwrap();
            assert_eq!(address % 64, 0);
            for id in [a, b] {
                assert_eq!(
                    jit.module(id)
                        .unwrap()
                        .lookup(&forge_codegen::SymbolRef::Named("data".into())),
                    Some(address)
                );
            }
            let pointer = jit.get_data_ptr("data").unwrap();
            // SAFETY: loader 保活完整i32数据；逐字节读取，不用宿主端序解释交叉目标。
            assert_eq!(
                unsafe { std::slice::from_raw_parts(pointer, expected.len()) },
                expected
            );
        }
    }
    false
}

fn check_declaration_requirements_accumulate_and_failed_transactions_do_not_commit<
    M: TargetMachine,
>(
    machine: M,
) -> bool {
    let context = context(machine);
    let compiled = |source: &str| compiled_in(source, context.clone());
    let mut jit = JitLoader::from_context(context.clone());
    let hits = Arc::new(AtomicUsize::new(0));
    let observed = hits.clone();
    // 假地址仅验证契约与地址对齐，不读取它。
    jit.set_symbol_resolver(move |name| {
        observed.fetch_add(1, Ordering::SeqCst);
        (name == "data").then_some(0x1000)
    });
    jit.install(compiled("@data = external global i32, align 4"))
        .unwrap();
    jit.install(compiled("@data = external global i32, align 32"))
        .unwrap();
    let before = hits.load(Ordering::SeqCst);
    assert!(
        jit.install(compiled("@data = global i32 42, align 8"))
            .is_err()
    );
    assert_eq!(hits.load(Ordering::SeqCst), before);
    let mut link = jit.link_session();
    link.add(compiled("@data = external global i32, align 128"))
        .unwrap();
    link.add(compiled("@missing = external global i32"))
        .unwrap();
    assert!(link.finish().is_err());
    // 失败的 128 对齐声明不能污染目录；先前成功的 32 对齐要求仍存在。
    jit.install(compiled("@data = global i32 42, align 32"))
        .unwrap();
    assert!(
        jit.install(compiled("@data = external global i32, align 64"))
            .is_err()
    );
    jit.install(compiled("@data = external global i32, align 4"))
        .unwrap();
    false
}

fn check_declarations_in_one_transaction_keep_the_maximum_alignment<M: TargetMachine>(
    machine: M,
) -> bool {
    let context = context(machine);
    let compiled = |source: &str| compiled_in(source, context.clone());
    for alignments in [[4, 32, 16], [32, 16, 4], [16, 4, 32]] {
        let mut jit = JitLoader::from_context(context.clone());
        jit.set_symbol_resolver(|_| panic!("alignment mismatch reached resolver"));
        let mut link = jit.link_session();
        for alignment in alignments {
            link.add(compiled(&format!(
                "@data = external global i32, align {alignment}"
            )))
            .unwrap();
        }
        link.add(compiled("@data = global i32 42, align 16"))
            .unwrap();
        assert!(
            link.finish()
                .unwrap_err()
                .to_string()
                .contains("alignment contract mismatch")
        );
        // 整个失败事务均未提交，随后可采用另一种存储类型。
        jit.install(compiled("@data = global i64 42")).unwrap();
    }
    false
}

fn check_independent_type_stores_match_and_private_names_stay_module_local<M: TargetMachine>(
    machine: M,
) -> bool {
    let context = context(machine);
    let compiled = |source: &str| compiled_in(source, context.clone());
    let mut jit = JitLoader::from_context(context.clone());
    let mut link = jit.link_session();
    link.add(compiled(
        "%A = type { i32, ptr } @data = external global %A @local = private global i64 0",
    ))
    .unwrap();
    link.add(compiled("%Unused = type { i8 } %B = type { i32, ptr } @data = global %B zeroinitializer @local = private global i32 0")).unwrap();
    link.finish().unwrap();
    assert!(jit.lookup_symbol("data").is_some());
    assert!(jit.lookup_symbol("local").is_none());
    false
}

contract_test!(
    "jit-data-contracts",
    incompatible_data_reject_before_resolver_and_preserve_published_objects,
    check_incompatible_data_reject_before_resolver_and_preserve_published_objects
);
contract_test!(
    "jit-data-contracts",
    stronger_definition_alignment_satisfies_all_declarations_in_either_order,
    check_stronger_definition_alignment_satisfies_all_declarations_in_either_order
);
contract_test!(
    "jit-data-contracts",
    declaration_requirements_accumulate_and_failed_transactions_do_not_commit,
    check_declaration_requirements_accumulate_and_failed_transactions_do_not_commit
);
contract_test!(
    "jit-data-contracts",
    declarations_in_one_transaction_keep_the_maximum_alignment,
    check_declarations_in_one_transaction_keep_the_maximum_alignment
);
contract_test!(
    "jit-data-contracts",
    independent_type_stores_match_and_private_names_stay_module_local,
    check_independent_type_stores_match_and_private_names_stay_module_local
);
