//! 组规则属于源语义，文本及二进制回放必须保留规则和成员编号。
use forge_ir::ir::symbol::{ComdatId, ComdatKind};

#[test]
fn all_comdat_selection_kinds_survive_text_and_binary_roundtrip() {
    for (name, kind) in [
        ("any", ComdatKind::Any),
        ("exactmatch", ComdatKind::ExactMatch),
        ("largest", ComdatKind::Largest),
        ("nodeduplicate", ComdatKind::NoDeduplicate),
        ("samesize", ComdatKind::SameSize),
    ] {
        let source = format!(
            "$key = comdat {name}\n@key = global i32 17, comdat($key)\ndefine i32 @member() comdat $key {{ entry: ret i32 29 }}"
        );
        let module = forge_ir_llvm::parse_module(&source).unwrap();
        assert_eq!(module.get_comdat(ComdatId(0)).kind, kind);
        assert_eq!(
            module
                .get_global(forge_ir::GlobalId::new(0))
                .unwrap()
                .symbol
                .comdat,
            Some(ComdatId(0))
        );
        let text = forge_ir::text::TextExt::to_text(&module, &forge_ir_llvm_text::LlvmPrint)
            .expect("print");
        let roundtrip = forge_ir_llvm::parse_module(&text).unwrap();
        assert_eq!(roundtrip.get_comdat(ComdatId(0)).kind, kind);
        let bytes = module.to_binary();
        let decoded = forge_ir::Module::from_binary(&bytes).unwrap();
        assert_eq!(decoded.get_comdat(ComdatId(0)).kind, kind);
        assert_eq!(
            decoded
                .get_function(forge_ir::FuncRef::new(0))
                .symbol
                .comdat,
            Some(ComdatId(0))
        );
    }
}

#[test]
fn unknown_comdat_kind_is_rejected_instead_of_becoming_any() {
    for name in ["newest", "noduplicates", "wrong_kind"] {
        assert!(
            forge_ir_llvm::parse_module(&format!("$key = comdat {name}"))
                .err()
                .unwrap()
                .to_string()
                .contains("unknown comdat selection kind")
        );
    }
}

#[test]
fn text_prefix_does_not_create_a_second_programmatic_group_identity() {
    let mut module = forge_ir::Module::new();
    let id = module.add_comdat("$key", ComdatKind::Any).unwrap();
    assert_eq!(module.get_comdat(id).name.as_str(), "key");
    assert_eq!(module.find_comdat("key"), Some(id));
    assert_eq!(module.find_comdat("$key"), Some(id));
    assert!(module.add_comdat("key", ComdatKind::Largest).is_err());
    assert!(module.add_comdat("$", ComdatKind::Any).is_err());
}
