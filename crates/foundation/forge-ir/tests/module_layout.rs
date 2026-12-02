//! 模块签名冻结完整布局；类型编号独立不等于允许目标布局混用。
use forge_ir::{
    DataLayout, Endianness, FuncSigEntry, Function, FunctionBuilder, FunctionSignature, Module,
    ModuleSigs, TypeContext, TypeId, TypeStore,
};

fn function(layout: &DataLayout, name: &str, declaration: bool) -> Function {
    let types = TypeContext::from_store(TypeStore::with_data_layout(layout.clone()));
    let mut builder = FunctionBuilder::new(
        name,
        types,
        FunctionSignature::new(&[(TypeId::PTR, "value")], &[TypeId::PTR]),
    );
    if !declaration {
        let (_, args) = builder.create_entry_block();
        builder.ret(&[args[0]]);
    }
    builder.finish().unwrap()
}

#[test]
fn independent_type_stores_share_one_explicit_layout_and_snapshot() {
    for bytes in [1, 2, 4, 8, 16] {
        for endian in [Endianness::Little, Endianness::Big] {
            let mut layout = DataLayout::default();
            layout.pointer_layout.insert(0, (bytes, bytes));
            layout.endianness = endian;
            let mut module = Module::new();
            module.set_target_triple("tiny-vendor-system-abi-revision");
            module.set_data_layout(layout.clone());
            module.add_function(function(&layout, "defined", false));
            module.add_function(function(&layout, "imported", true));
            let signatures = module.signature_table().unwrap();
            assert_eq!(signatures.len(), 2);
            assert_eq!(signatures.data_layout(), &layout);
            assert_eq!(
                signatures.target_triple().unwrap().to_string(),
                "tiny-vendor-system-abi-revision"
            );
            for f in module.iter_functions() {
                signatures.validate_function_layout(f).unwrap();
            }
            // 快照不借用原始类型库；修改源模块后，既有请求仍保持原布局。
            module.set_data_layout(DataLayout::default());
            module.set_target_triple("another-vendor-system");
            assert_eq!(
                signatures.target_triple().unwrap().to_string(),
                "tiny-vendor-system-abi-revision"
            );
            let first = module.get_function_mut(forge_ir::FuncRef::new(0));
            first.types.borrow_mut().data_layout.aggregate_align = 32;
            assert_eq!(signatures.data_layout(), &layout);
            assert_eq!(signatures.get(0).unwrap().types.data_layout, layout);
            assert!(signatures.validate_function_layout(first).is_err());
        }
    }
}

#[test]
fn every_layout_component_is_checked_including_unused_address_spaces() {
    let layout = DataLayout::default();
    let mut variants = vec![layout.clone(); 10];
    variants[0].endianness = Endianness::Big;
    variants[1].pointer_layout.insert(0, (4, 4));
    variants[2].pointer_layout.insert(91, (2, 1));
    variants[3].integer_alignments.insert(24, 8);
    variants[4].float_alignments.insert(32, 8);
    variants[5].vector_alignments.insert(128, 32);
    variants[6].aggregate_align = 32;
    variants[7].stack_align = 64;
    variants[8].mangling = forge_ir::Mangling::WindowsCoff;
    variants[9].native_integer_widths = vec![8, 16];
    for changed in variants {
        for declaration in [false, true] {
            let mut module = Module::new();
            module.set_data_layout(layout.clone());
            module.add_function(function(&changed, "foreign", declaration));
            let error = module.signature_table().unwrap_err();
            assert!(error.to_string().contains("foreign"));
            assert!(error.to_string().contains("data layout differs"));
        }
    }
}

#[test]
fn empty_context_validates_layout_and_failed_append_preserves_indices() {
    let mut layout = DataLayout::default();
    layout.pointer_layout.insert(0, (2, 2));
    let mut signatures = ModuleSigs::new(layout.clone(), None, vec![]).unwrap();
    assert!(signatures.is_empty());
    let good = FuncSigEntry::from_function(&function(&layout, "valid", true)).unwrap();
    signatures.push(good.clone()).unwrap();
    let bad = FuncSigEntry::from_function(&function(&DataLayout::default(), "bad", true)).unwrap();
    assert!(signatures.push(bad).is_err());
    assert_eq!(signatures.len(), 1);
    signatures.push(good).unwrap();
    assert_eq!(signatures.get(1).unwrap().name.as_str(), "valid");
    layout.pointer_layout.insert(0, (0, 1));
    assert!(ModuleSigs::new(layout, None, vec![]).is_err());
}
