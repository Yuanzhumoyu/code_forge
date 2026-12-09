//! 只编译数据描述，不分配或执行目标内存，因此可在任意宿主验证非本机布局。
use forge_codegen::{CompileSession, DataContract, x86};
use forge_ir::{Endianness, Module};

fn contract(module: &Module) -> DataContract {
    CompileSession::new(x86::TargetMachine::new())
        .compile_module(module)
        .unwrap()
        .globals()[0]
        .contract
        .clone()
}

fn parsed(source: &str) -> DataContract {
    contract(&forge_ir_llvm_parser::parse_module(source).unwrap())
}

#[test]
fn storage_contract_is_structural_and_preserves_exact_types() {
    let a = parsed("%A = type { i32, ptr } @a = external global %A");
    let b = parsed(
        "%Unused = type { i8 } %B = type { i32, ptr } @b = global %B zeroinitializer, align 64",
    );
    assert!(a.same_storage(&b));
    assert_eq!(b.alignment(), 64);
    for (a, b) in [
        ("i32", "float"),
        ("half", "bfloat"),
        ("i65536", "i65537"),
        ("[4 x i8]", "<4 x i8>"),
        ("{ i8, i32 }", "{ i32, i8 }"),
        ("{ i8, i32 }", "<{ i8, i32 }>"),
        ("ptr", "ptr addrspace(7)"),
    ] {
        assert!(
            !parsed(&format!("@a = external global {a}"))
                .same_storage(&parsed(&format!("@b = external global {b}"))),
            "{a} / {b}"
        );
    }
}

#[test]
fn pointer_models_and_endian_are_target_data_not_host_properties() {
    for bytes in [1, 2, 4, 8, 16] {
        for endian in [Endianness::Little, Endianness::Big] {
            let make = |pointer_bytes, target_endian| {
                let module =
                    forge_ir_llvm_parser::parse_module("@a = external global { i8, ptr }").unwrap();
                {
                    let mut types = module.types.borrow_mut();
                    types
                        .data_layout
                        .pointer_layout
                        .insert(0, (pointer_bytes, pointer_bytes));
                    types.data_layout.endianness = target_endian;
                }
                contract(&module)
            };
            let a = make(bytes, endian);
            assert!(a.same_storage(&make(bytes, endian)));
            assert!(!a.same_storage(&make(if bytes == 1 { 2 } else { 1 }, endian)));
            let opposite = match endian {
                Endianness::Little => Endianness::Big,
                Endianness::Big => Endianness::Little,
            };
            assert!(!a.same_storage(&make(bytes, opposite)));
        }
    }
}

#[test]
fn address_space_representation_and_storage_access_are_contracts() {
    let a = parsed("@a = external global i32");
    for source in [
        "@a = external constant i32",
        "@a = external addrspace(7) global i32",
        "@a = external thread_local global i32",
    ] {
        assert!(!a.same_storage(&parsed(source)), "{source}");
    }
    let module =
        forge_ir_llvm_parser::parse_module("@a = external addrspace(7) global i32").unwrap();
    let original = contract(&module);
    // 即使对象不含指针，自身地址空间的表示也不能丢失；未使用的空间则无需一致。
    module
        .types
        .borrow_mut()
        .data_layout
        .pointer_layout
        .insert(9, (2, 1));
    assert!(original.same_storage(&contract(&module)));
    module
        .types
        .borrow_mut()
        .data_layout
        .pointer_layout
        .insert(7, (4, 2));
    assert!(!original.same_storage(&contract(&module)));
}

#[test]
fn layout_changes_cannot_hide_behind_equal_type_names_or_access_size() {
    let make = |alignment| {
        let module = forge_ir_llvm_parser::parse_module("@a = external global i24").unwrap();
        module
            .types
            .borrow_mut()
            .data_layout
            .integer_alignments
            .insert(24, alignment);
        contract(&module)
    };
    // 两者访问大小均为三字节，但数组步长与分配跨度分别为四／八字节。
    assert!(!make(4).same_storage(&make(8)));
}
